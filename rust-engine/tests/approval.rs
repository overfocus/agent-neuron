// `approval verify` (decision 0040, SPEC Appendix F) through the engine binary,
// with real keys made here and signed by the system's `ssh-keygen`. Each refusal
// starts from a pair that holds and changes one thing, so that it can only come
// from the check it names.
use rust_engine::contract::sha256;
use rust_engine::json;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

static COUNTER: AtomicUsize = AtomicUsize::new(0);
const PURPOSE: &str = "agent-neuron-approval";
const ASK: &str = r#"{"v":1,"network":"sha256:00","run":"release-14","neuron":"maintainer","nth":1,"input":{"title":"Merge refunds","proposal":"merge 49c28cc","options":[{"id":"a","text":"merge now"},{"id":"b"}]},"expires":"2026-12-24T09:00:00Z"}"#;

/// A folder with a key for `ann` and one for `bob`, and the grants that list them.
struct Table {
    dir: PathBuf,
}

impl Table {
    fn new() -> Table {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("neuron-rs-approval-{}-{}", std::process::id(), n));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let t = Table { dir };
        for who in ["ann", "bob"] {
            let made = t.keygen(&["-q", "-t", "ed25519", "-N", "", "-C", "a comment", "-f", who]);
            assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
        }
        t.grants(r#""answers": ["maintainer"]"#);
        t
    }
    fn keygen(&self, args: &[&str]) -> Output {
        Command::new("ssh-keygen")
            .args(args)
            .current_dir(&self.dir)
            .stdin(Stdio::null())
            .output()
            .expect("ssh-keygen runs")
    }
    fn write(&self, name: &str, text: &str) {
        std::fs::write(self.dir.join(name), text).expect("write");
    }
    fn key(&self, who: &str) -> String {
        let text = std::fs::read_to_string(self.dir.join(format!("{who}.pub"))).expect("the public key");
        text.trim().to_string()
    }
    /// The grants: ann with `members` and her key, bob with his.
    fn grants(&self, members: &str) {
        self.write(
            "grants.json",
            &format!(
                r#"{{"version": 0, "people": [{{"id": "ann", "name": "Ann", {members}, "keys": ["{}"]}}, {{"id": "bob", "answers": ["maintainer"], "keys": ["{}"]}}]}}"#,
                self.key("ann"),
                self.key("bob")
            ),
        );
    }
    /// ann's answer to `ask`, its members after `by`, signed with `key` for `purpose`.
    fn answer_as(&self, ask: &str, members: &str, key: &str, purpose: &str) {
        let digest: String = sha256(ask.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
        self.write("ask.json", ask);
        self.write("answer.json", &format!(r#"{{"v":1,"ask":"sha256:{digest}","by":"ann",{members}}}"#));
        let _ = std::fs::remove_file(self.dir.join("answer.json.sig"));
        let signed = self.keygen(&["-q", "-Y", "sign", "-f", key, "-n", purpose, "answer.json"]);
        assert!(signed.status.success(), "{}", String::from_utf8_lossy(&signed.stderr));
    }
    fn answer(&self, ask: &str, members: &str) {
        self.answer_as(ask, members, "ann", PURPOSE);
    }
    fn command(&self) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_neuron-engine"));
        c.args(["approval", "verify", "ask.json", "answer.json", "--grants", "grants.json"])
            .current_dir(&self.dir);
        c
    }
    fn holds(&self) -> json::Value {
        let o = self.command().output().expect("the engine runs");
        assert_eq!(o.status.code(), Some(0), "{}", String::from_utf8_lossy(&o.stderr));
        json::parse(&String::from_utf8_lossy(&o.stdout)).expect("one JSON value")
    }
    /// Exit `code`, nothing on stdout, and `says` on stderr.
    fn fails(&self, code: i32, says: &str) {
        let o = self.command().output().expect("the engine runs");
        let err = String::from_utf8_lossy(&o.stderr);
        assert_eq!(o.status.code(), Some(code), "{err}");
        assert!(o.stdout.is_empty(), "a refusal prints no verdict");
        assert!(err.contains(says), "wanted '{says}', got: {err}");
    }
}

impl Drop for Table {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

const APPROVE: &str = r#""kind":"approve","why":"checked on staging","at":"2026-12-23T16:20:00Z""#;

fn member<'a>(v: &'a json::Value, key: &str) -> &'a str {
    v.get(key).and_then(|x| x.as_str()).unwrap_or("(none)")
}

#[test]
fn a_signed_answer_holds_and_says_who_answered_what() {
    let t = Table::new();
    t.answer(ASK, APPROVE);
    let v = t.holds();
    for (key, is) in [
        ("by", "ann"),
        ("name", "Ann"),
        ("kind", "approve"),
        ("reply", "merge 49c28cc"),
        ("why", "checked on staging"),
        ("neuron", "maintainer"),
        ("run", "release-14"),
        ("network", "sha256:00"),
    ] {
        assert_eq!(member(&v, key), is, "{key}");
    }
}

#[test]
fn each_kind_gives_the_reply_the_page_would() {
    let t = Table::new();
    for (members, reply) in [
        (r#""kind":"edit","text":"merge tomorrow""#, "merge tomorrow"),
        (r#""kind":"no""#, ""),
        (r#""kind":"choose","option":"a""#, "merge now"),
        (r#""kind":"choose","option":"b""#, "b"),
    ] {
        t.answer(ASK, &format!(r#"{members},"at":"2026-12-23T16:20:00Z""#));
        assert_eq!(member(&t.holds(), "reply"), reply, "{members}");
    }
}

#[test]
fn an_answer_changed_after_signing_is_refused() {
    let t = Table::new();
    t.answer(ASK, &APPROVE.replace("approve", "no"));
    let text = std::fs::read_to_string(t.dir.join("answer.json")).expect("the answer");
    t.write("answer.json", &text.replace(r#""no""#, r#""approve""#));
    t.fails(1, "the signature is not 'ann's");
}

#[test]
fn a_question_changed_after_the_answer_is_refused() {
    let t = Table::new();
    t.answer(ASK, APPROVE);
    // One space: the same JSON, and not the bytes that were answered.
    t.write("ask.json", &ASK.replacen(':', ": ", 1));
    t.fails(1, "about another question");
}

#[test]
fn another_persons_key_does_not_sign_for_ann() {
    let t = Table::new();
    t.answer_as(ASK, APPROVE, "bob", PURPOSE);
    t.fails(1, "the signature is not 'ann's");
}

#[test]
fn a_signature_made_for_another_purpose_is_refused() {
    let t = Table::new();
    t.answer_as(ASK, APPROVE, "ann", "git");
    t.fails(1, "the signature is not 'ann's");
}

#[test]
fn the_grants_decide_which_questions_a_person_answers() {
    let t = Table::new();
    t.answer(ASK, APPROVE);
    t.grants(r#""answers": ["someone-else"]"#);
    t.fails(1, "do not let 'ann' answer");
    // `answerable_by` narrows a granted neuron to a role.
    t.answer(&ASK.replace(r#""title""#, r#""answerable_by":"lead","title""#), APPROVE);
    t.grants(r#""answers": ["maintainer"], "roles": ["reviewer"]"#);
    t.fails(1, "do not let 'ann' answer");
    t.grants(r#""answers": ["maintainer"], "roles": ["lead"]"#);
    t.holds();
}

#[test]
fn a_person_without_a_key_or_not_in_the_grants_is_refused() {
    let t = Table::new();
    t.answer(ASK, APPROVE);
    t.write(
        "grants.json",
        r#"{"version": 0, "people": [{"id": "ann", "answers": ["maintainer"]}]}"#,
    );
    t.fails(1, "no key for 'ann'");
    t.write(
        "grants.json",
        r#"{"version": 0, "people": [{"id": "bob", "answers": ["maintainer"]}]}"#,
    );
    t.fails(1, "do not name 'ann'");
}

#[test]
fn an_answer_after_the_expiry_is_refused_and_one_at_it_holds() {
    let t = Table::new();
    t.answer(ASK, r#""kind":"approve","at":"2026-12-24T09:00:01Z""#);
    t.fails(1, "after the question expired");
    t.answer(ASK, r#""kind":"approve","at":"2026-12-24T09:00:00Z""#);
    t.holds();
}

#[test]
fn a_signed_answer_that_does_not_fit_is_refused() {
    let t = Table::new();
    let at = r#""at":"2026-12-23T16:20:00Z""#;
    for (members, says) in [
        (format!(r#""kind":"choose","option":"c",{at}"#), "no option 'c'"),
        (format!(r#""kind":"choose",{at}"#), "names one of the item's options"),
        (format!(r#""kind":"edit","text":" ",{at}"#), "blank edit"),
        (format!(r#""kind":"approve","text":"but",{at}"#), "only an edit carries a text"),
        (format!(r#""kind":"maybe",{at}"#), "is not approve, edit, no or choose"),
        (format!(r#""kind":"no","urgent":true,{at}"#), "a field 'urgent'"),
        (format!(r#""kind":"no","kind":"approve",{at}"#), "is not JSON"),
        (r#""kind":"no""#.to_string(), "the answer has no at"),
        (r#""kind":"no","at":"2026-12-23 16:20""#.to_string(), "is not a UTC time"),
        (r#""kind":"no","at":"2026-13-23T16:20:00Z""#.to_string(), "is not a UTC time"),
    ] {
        t.answer(ASK, &members);
        t.fails(1, says);
    }
    for (from, to, says) in [
        (r#""v":1"#, r#""v":2"#, "the ask is not \"v\": 1"),
        (r#""nth":1"#, r#""nth":0"#, "no nth"),
        (r#""run":"release-14","#, "", "the ask has no run"),
    ] {
        t.answer(&ASK.replace(from, to), APPROVE);
        t.fails(1, says);
    }
}

#[test]
fn what_cannot_be_checked_is_not_a_refusal() {
    let t = Table::new();
    t.answer(ASK, APPROVE);
    let o = t.command().env("PATH", "/nonexistent").output().expect("the engine runs");
    assert_eq!(o.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&o.stderr).contains("ssh-keygen does not start"));
    std::fs::remove_file(t.dir.join("answer.json.sig")).expect("remove");
    t.fails(2, "answer.json.sig: cannot read");
}

/// A key is a word of an allowed-signers line: an option before it, or a second
/// line, would widen who may sign.
#[test]
fn a_key_that_is_not_one_public_key_refuses_the_grants() {
    let t = Table::new();
    t.answer(ASK, APPROVE);
    let key = t.key("ann");
    for bad in [
        format!("cert-authority {key}"),
        format!("{key}\\n* {key}"),
        "ssh-ed25519".into(),
        String::new(),
    ] {
        t.write(
            "grants.json",
            &format!(r#"{{"version": 0, "people": [{{"id": "ann", "answers": ["maintainer"], "keys": ["{bad}"]}}]}}"#),
        );
        t.fails(2, "a key is not one line");
    }
}

/// Until the desk takes signed answers, its links would answer for someone who
/// is to sign.
#[test]
fn a_run_refuses_grants_with_keys() {
    let t = Table::new();
    t.write(
        "n.json",
        r#"{"version": 0, "neurons": [{"id": "s", "source": true}, {"id": "maintainer", "human": true}], "links": [{"from": "s", "to": "maintainer"}]}"#,
    );
    t.write("in.jsonl", "");
    let o = Command::new(env!("CARGO_BIN_EXE_neuron-engine"))
        .args(["run", "n.json", "--inputs", "in.jsonl", "--grants", "grants.json"])
        .current_dir(&t.dir)
        .output()
        .expect("the engine runs");
    assert_ne!(o.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&o.stderr).contains("does not take signed answers yet"));
}
