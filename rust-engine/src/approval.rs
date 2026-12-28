// A signed answer to a `human` neuron's question, checked with no run involved
// (decision 0040, SPEC Appendix F): `neuron-engine approval verify <ask>
// <answer> --grants <json>`.
//
// The ask and the answer are JSON files. The answer names the SHA-256 of the
// ask file's bytes and is signed by `ssh-keygen -Y sign`; the signature is
// beside it, `<answer>.sig`. The grants file says whose key it must be. The
// engine has no cryptography of its own beyond that digest: the system's
// `ssh-keygen` checks the signature.
//
// Every file is read once, and what is judged is what was read.
use crate::contract::{hex, sha256};
use crate::desk::{approve_text_of, option_text, random_hex, said, Grants, Kind, Person, Said};
use crate::json::{self, Obj, Value};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// What a signature is for: one made for anything else is refused.
pub const PURPOSE: &str = "agent-neuron-approval";
/// The format of both files.
pub(crate) const VERSION: i64 = 1;
/// The wire's cap on a payload is 1 MiB (SPEC 3.2); an ask holds one, and a little more.
const FILE_CAP: u64 = (1 << 20) + (64 << 10);

/// Why there is no verdict of "valid".
#[derive(Debug, PartialEq, Eq)]
pub enum No {
    /// The answer does not hold.
    Refused(String),
    /// Nothing can be said: a file cannot be read, or there is no `ssh-keygen`.
    Unable(String),
}

fn refused(why: impl Into<String>) -> No {
    No::Refused(why.into())
}

pub fn main(args: &[String]) {
    let [verb, ask, answer, flag, grants] = args else { usage() };
    if verb != "verify" || flag != "--grants" {
        usage();
    }
    match verify_files(Path::new(ask), Path::new(answer), grants) {
        Ok(v) => println!("{}", json::write(&v.line())),
        Err(No::Refused(why)) => {
            eprintln!("refused: {why}");
            std::process::exit(1);
        }
        Err(No::Unable(why)) => {
            eprintln!("cannot verify: {why}");
            std::process::exit(2);
        }
    }
}

fn usage() -> ! {
    eprintln!("usage: neuron-engine approval verify <ask> <answer> --grants <json>");
    std::process::exit(2)
}

fn verify_files(ask: &Path, answer: &Path, grants: &str) -> Result<Verdict, No> {
    let grants = Grants::load(grants).map_err(|e| No::Unable(format!("the grants {e}")))?;
    let mut sig = answer.as_os_str().to_owned();
    sig.push(".sig");
    verify(&read(ask)?, &read(answer)?, &read(Path::new(&sig))?, &grants.people)
}

pub(crate) fn read(path: &Path) -> Result<Vec<u8>, No> {
    let unable = |why: String| No::Unable(format!("{}: {why}", path.display()));
    let file = std::fs::File::open(path).map_err(|e| unable(format!("cannot read ({e})")))?;
    let mut bytes = Vec::new();
    file.take(FILE_CAP + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| unable(format!("cannot read ({e})")))?;
    if bytes.len() as u64 > FILE_CAP {
        return Err(unable(format!("over {FILE_CAP} bytes")));
    }
    Ok(bytes)
}

/// The verdict on one answer: who said what to which question. It does not say
/// that the question is still open or the answer unused: only the run that
/// asked knows that.
pub fn verify(ask_bytes: &[u8], answer_bytes: &[u8], sig: &[u8], people: &[Person]) -> Result<Verdict, No> {
    // The signature first: until it holds, the answer is a stranger's text,
    // and only its `by` is read, to know whose keys to try.
    let answer = object(answer_bytes, "answer", &["v", "ask", "by", "kind", "text", "option", "why", "at"])?;
    let by = text(&answer, "answer", "by")?;
    let person = people
        .iter()
        .find(|p| p.id == by)
        .ok_or_else(|| refused(format!("the grants do not name '{by}'")))?;
    if person.keys.is_empty() {
        return Err(refused(format!("the grants list no key for '{by}'")));
    }
    signed(answer_bytes, sig, &person.id, &person.keys)?;

    let ask = digest(ask_bytes);
    if text(&answer, "answer", "ask")? != ask {
        return Err(refused("the answer is about another question: it names a different digest"));
    }
    let Asked {
        network,
        run,
        neuron,
        nth,
        input,
        expires,
        ..
    } = asked(ask_bytes)?;
    let at = instant(&answer, "answer", "at")?;
    // `at` is the approver's own claim, so this catches a mistake, not a lie.
    if at > expires.as_str() {
        return Err(refused(format!("answered at {at}, after the question expired at {expires}")));
    }
    if !person.may_answer(&neuron, &input) {
        return Err(refused(format!("the grants do not let '{by}' answer this question of '{neuron}'")));
    }

    let Said {
        kind,
        text: words,
        option,
        why,
    } = said(&answer).map_err(refused)?;
    if kind != Kind::Edit && answer.has("text") {
        return Err(refused("only an edit carries a text"));
    }
    let reply = match kind {
        Kind::Approve => approve_text_of(&input),
        Kind::Edit => words,
        Kind::No => String::new(),
        Kind::Choose => {
            let o = option.as_deref().unwrap_or_default();
            option_text(&input, o).ok_or_else(|| refused(format!("the question has no option '{o}'")))?
        }
    };
    Ok(Verdict {
        by: person.id.clone(),
        name: person.name.clone(),
        kind,
        reply,
        option,
        why,
        at: at.to_string(),
        neuron,
        run,
        nth,
        network,
        ask,
    })
}

/// What an ask file says.
pub struct Asked {
    pub network: String,
    pub run: String,
    pub neuron: String,
    pub nth: i64,
    pub input: Value,
    /// Who may answer, for their pages to show it; the grants decide.
    pub to: Option<Vec<String>>,
    /// Why an equal question is asked again after a restart.
    pub again: Option<String>,
    pub expires: String,
}

pub(crate) fn asked(bytes: &[u8]) -> Result<Asked, No> {
    let ask = object(
        bytes,
        "ask",
        &["v", "network", "run", "neuron", "nth", "input", "to", "again", "expires"],
    )?;
    let nth = ask
        .get("nth")
        .and_then(Value::as_i64)
        .filter(|n| *n >= 1)
        .ok_or_else(|| refused("the ask has no nth, a whole number from 1"))?;
    let to = match ask.get("to") {
        None => None,
        Some(v) => Some(
            v.as_arr()
                .and_then(|a| a.iter().map(|p| p.as_str().map(str::to_string)).collect::<Option<Vec<_>>>())
                .ok_or_else(|| refused("the ask's to is not a list of people"))?,
        ),
    };
    Ok(Asked {
        network: text(&ask, "ask", "network")?.to_string(),
        run: text(&ask, "ask", "run")?.to_string(),
        neuron: text(&ask, "ask", "neuron")?.to_string(),
        nth,
        input: ask.get("input").cloned().ok_or_else(|| refused("the ask has no input"))?,
        to,
        again: match ask.has("again") {
            true => Some(text(&ask, "ask", "again")?.to_string()),
            false => None,
        },
        expires: instant(&ask, "ask", "expires")?.to_string(),
    })
}

/// The answer file of `by` to the ask in `ask_bytes`, and its signature by
/// `key`. ssh-keygen asks for a passphrase, or a touch, in this terminal.
pub(crate) fn sign(ask_bytes: &[u8], by: &str, said: &Said, at: &str, key: &Path) -> Result<(Vec<u8>, Vec<u8>), String> {
    let answer = Obj::new()
        .int("v", VERSION)
        .str("ask", digest(ask_bytes))
        .str("by", by)
        .str("kind", said.kind.name())
        .set_if("text", (said.kind == Kind::Edit).then(|| Value::Str(said.text.clone())))
        .set_if("option", said.option.clone().map(Value::Str))
        .set_if("why", said.why.clone().map(Value::Str))
        .str("at", at)
        .build();
    let answer = json::write(&answer).into_bytes();
    let dir = Private::new().map_err(|e| format!("a temporary folder: {e}"))?;
    let file = dir.0.join("answer.json");
    std::fs::write(&file, &answer).map_err(|e| format!("a temporary file: {e}"))?;
    let status = Command::new("ssh-keygen")
        .args(["-q", "-Y", "sign", "-n", PURPOSE, "-f"])
        .arg(key)
        .arg(&file)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .status()
        .map_err(|e| format!("ssh-keygen does not start ({e})"))?;
    if !status.success() {
        return Err("ssh-keygen did not sign it; its terminal says why".into());
    }
    let sig = std::fs::read(dir.0.join("answer.json.sig")).map_err(|e| format!("no signature came out ({e})"))?;
    Ok((answer, sig))
}

/// `sha256:<hex>` of a file's bytes.
pub(crate) fn digest(bytes: &[u8]) -> String {
    format!("sha256:{}", hex(&sha256(bytes)))
}

/// An answer that holds.
#[derive(Debug)]
pub struct Verdict {
    pub by: String,
    pub name: String,
    pub kind: Kind,
    /// What the neuron replies: the text of an edit or a choice, the proposal
    /// of an approval, empty for a no.
    pub reply: String,
    pub option: Option<String>,
    pub why: Option<String>,
    pub at: String,
    pub neuron: String,
    pub run: String,
    pub nth: i64,
    pub network: String,
    pub ask: String,
}

impl Verdict {
    fn line(self) -> Value {
        Obj::new()
            .str("by", self.by)
            .str("name", self.name)
            .str("kind", self.kind.name())
            .str("reply", self.reply)
            .set_if("option", self.option.map(Value::Str))
            .set_if("why", self.why.map(Value::Str))
            .str("at", self.at)
            .str("neuron", self.neuron)
            .str("run", self.run)
            .int("nth", self.nth)
            .str("network", self.network)
            .str("ask", self.ask)
            .build()
    }
}

/// Does this system have the `ssh-keygen` that checks signatures?
pub fn can_check() -> Result<(), String> {
    Command::new("ssh-keygen")
        .arg("-?")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|_| ())
        .map_err(|e| format!("ssh-keygen does not start ({e})"))
}

/// One JSON object of this format, with no field but `known`. The parser refuses
/// a repeated key (SPEC 2), so every reader of the file sees the same thing.
fn object(bytes: &[u8], what: &str, known: &[&str]) -> Result<Value, No> {
    let s = std::str::from_utf8(bytes).map_err(|_| refused(format!("the {what} is not UTF-8")))?;
    let v = json::parse(s).map_err(|e| refused(format!("the {what} is not JSON ({e})")))?;
    if !v.is_obj() {
        return Err(refused(format!("the {what} is not an object")));
    }
    if v.get("v").and_then(Value::as_i64) != Some(VERSION) {
        return Err(refused(format!("the {what} is not \"v\": {VERSION}")));
    }
    if let Some(k) = v.keys().into_iter().find(|k| !known.contains(k)) {
        return Err(refused(format!("the {what} has a field '{k}' this engine does not know")));
    }
    Ok(v)
}

fn text<'a>(v: &'a Value, what: &str, key: &str) -> Result<&'a str, No> {
    v.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| refused(format!("the {what} has no {key}")))
}

/// A UTC instant, `2026-12-24T09:00:00Z` and no other spelling, so that two of
/// them compare as text.
fn instant<'a>(v: &'a Value, what: &str, key: &str) -> Result<&'a str, No> {
    let s = text(v, what, key)?;
    let b = s.as_bytes();
    let shape = b.len() == 20
        && b.iter().zip(b"0000-00-00T00:00:00Z").all(|(c, p)| match p {
            b'0' => c.is_ascii_digit(),
            p => c == p,
        });
    let within = |from: usize, low: u8, high: u8| {
        let n = (b[from] - b'0') * 10 + (b[from + 1] - b'0');
        (low..=high).contains(&n)
    };
    if shape && within(5, 1, 12) && within(8, 1, 31) && within(11, 0, 23) && within(14, 0, 59) && within(17, 0, 59) {
        return Ok(s);
    }
    Err(refused(format!("the {what}'s {key} is not a UTC time like 2026-12-24T09:00:00Z")))
}

/// `<type> <base64>` of one line of an SSH public key file, its comment
/// dropped. Nothing else passes: the line becomes one of `ssh-keygen`'s
/// allowed signers, where a word before the type would be an option.
pub(crate) fn public_key(line: &str) -> Option<String> {
    if line.contains(['\n', '\r']) {
        return None;
    }
    let mut words = line.split_ascii_whitespace();
    let (kind, key) = (words.next()?, words.next()?);
    let kind_ok = ["ssh-", "ecdsa-", "sk-"].iter().any(|p| kind.starts_with(p))
        && !kind.contains("-cert-")
        && kind.bytes().all(|c| c.is_ascii_alphanumeric() || b"-@.".contains(&c));
    let key_ok = key.starts_with("AAAA") && key.bytes().all(|c| c.is_ascii_alphanumeric() || b"+/=".contains(&c));
    (kind_ok && key_ok).then(|| format!("{kind} {key}"))
}

/// A folder only this user can read, gone when dropped.
struct Private(PathBuf);

impl Private {
    fn new() -> std::io::Result<Private> {
        let dir = std::env::temp_dir().join(format!("neuron-approval-{}", random_hex(16)));
        let mut make = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut make, 0o700);
        make.create(&dir)?; // fails on a folder that is there already
        Ok(Private(dir))
    }
}

impl Drop for Private {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Is `sig` a signature over `bytes`, for `PURPOSE`, by one of `keys`?
fn signed(bytes: &[u8], sig: &[u8], id: &str, keys: &[String]) -> Result<(), No> {
    let unable = |e: std::io::Error| No::Unable(format!("a temporary folder: {e}"));
    let dir = Private::new().map_err(unable)?;
    let (signers, sig_file) = (dir.0.join("signers"), dir.0.join("sig"));
    let lines: String = keys.iter().map(|k| format!("{id} namespaces=\"{PURPOSE}\" {k}\n")).collect();
    std::fs::write(&signers, lines).map_err(unable)?;
    std::fs::write(&sig_file, sig).map_err(unable)?;
    let mut child = Command::new("ssh-keygen")
        .args(["-Y", "verify", "-I", id, "-n", PURPOSE, "-f"])
        .arg(&signers)
        .arg("-s")
        .arg(&sig_file)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| No::Unable(format!("ssh-keygen does not start ({e})")))?;
    // An answer is small and ssh-keygen may refuse the signature without
    // reading it, so a write that fails is its exit status's to explain.
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(bytes);
    }
    let out = child.wait_with_output().map_err(|e| No::Unable(format!("ssh-keygen ({e})")))?;
    if out.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&out.stderr);
    let said = said.lines().next().unwrap_or("no reason given").trim();
    Err(refused(format!("the signature is not '{id}'s for this answer ({said})")))
}
