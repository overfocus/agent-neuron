// The questions of a run that need a signed answer, as files in a folder that
// other machines can reach (decision 0040, SPEC Appendix F): `run --asks
// <folder>`. The desk's thread writes them and takes the answers (`desk.rs`);
// this is what the files are called and hold.
//
// The folder is shared and not trusted. The run keeps the bytes of every
// question itself and judges an answer against those, never against the file.
use crate::approval;
use crate::contract::{hex, sha256};
use crate::desk::{random_hex, NewItem, Person};
use crate::json::{self, Obj, Value};
use crate::net::{Kind, Network};
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The format of the run file.
const RUN_FILE: i64 = 1;

/// One question, as the file holds it.
#[derive(Clone)]
pub struct Ask {
    /// The file's name without `.ask.json`: SHA-256 of the question but its expiry.
    pub id: String,
    pub bytes: Vec<u8>,
    /// When it expires, in ms since the epoch.
    pub until: u64,
    /// What it has in common with its equals, and its number among them; 0 when
    /// the run file has it already.
    equal: String,
    nth: i64,
    pub written: bool,
    /// An answer taken before a restart that nothing used up (decision 0046).
    pub taken: Option<Pair>,
    /// The answers refused so far, the latest of each file.
    pub refused: Vec<Refusal>,
    /// Does the status file say how the question stands now?
    pub told: bool,
}

impl Ask {
    pub fn new(id: String, equal: String, nth: i64, bytes: Vec<u8>, until: u64) -> Ask {
        Ask {
            id,
            bytes,
            until,
            equal,
            nth,
            written: false,
            taken: None,
            refused: Vec::new(),
            told: true, // that it waits is what the ask says
        }
    }

    pub fn expires(&self) -> String {
        utc(self.until / 1000)
    }
}

/// An answer the run refused: its file, the digest of what the file held, why.
#[derive(Clone)]
pub struct Refusal {
    pub file: String,
    pub answer: String,
    pub why: String,
}

/// An answer file's bytes and its signature's.
pub type Pair = (Vec<u8>, Vec<u8>);

/// The folder, and what every question of this run says.
pub struct Asks {
    folder: PathBuf,
    network: String,
    run: String,
    /// The human neurons that take signed answers only.
    signed: Vec<String>,
    people: Vec<Person>,
    /// Every question asked so far, by what it says but its number.
    asked: Mutex<HashMap<String, Equal>>,
    /// What outlives the engine (`--run-file`), when the run has it.
    notes: Option<Mutex<File>>,
    /// Which neurons' answers each neuron uses up as it starts (`uses`).
    uses: Uses,
    /// The answers taken and not used up yet: the neuron and the question's id.
    taken: Mutex<Vec<(String, String)>>,
}

/// By neuron: the signed neurons whose answers it uses up.
pub type Uses = HashMap<String, Vec<String>>;

/// An approval is used up when an effect it can lead to starts, or when it
/// leaves the run as the answer of a person nothing follows (decision 0046).
/// Until then a run started again takes the same answer. So whatever else can
/// come after a signed answer would run twice on it, and is refused.
pub fn uses(net: &Network, signed: &[String]) -> Result<Uses, String> {
    let mut uses = Uses::new();
    for from in signed {
        // What an answer inside lets happen is partly in another file, and
        // this looks at one (decision 0051).
        if from.contains('/') {
            return Err(format!(
                "'{from}' takes signed answers only and is inside another neuron, and --run-file cannot tell yet what such an \
                 answer is used up by. Run without --run-file, or grant '{from}' to people without keys"
            ));
        }
        let mut seen: Vec<String> = vec![from.clone()];
        let mut i = 0;
        while i < seen.len() {
            let id = seen[i].clone();
            i += 1;
            let Some(node) = net.node(&id) else { continue };
            let next = net.out(&id);
            let effect = node.opts.effect;
            if effect || next.is_empty() {
                let by = uses.entry(id.clone()).or_default();
                if !by.contains(from) {
                    by.push(from.clone());
                }
            }
            if effect {
                continue; // what follows an effect finds the answer used up
            }
            if node.kind != Kind::Human {
                return Err(format!(
                    "an answer of '{from}' can lead to '{id}', which is not marked as an effect: a run started again could do it \
                     twice on one approval. Give '{id}' \"effect\": true, or run without --run-file"
                ));
            }
            for n in next {
                if !seen.contains(&n) {
                    seen.push(n);
                }
            }
        }
    }
    Ok(uses)
}

/// The questions that say the same: two of them need two answers.
#[derive(Default)]
struct Equal {
    /// The highest `nth` so far.
    nth: i64,
    /// Asked before a restart and still open, in order.
    open: Vec<Stored>,
    /// Whether an answer to one was used before a restart.
    used: bool,
}

/// A question as the run file has it.
struct Stored {
    id: String,
    bytes: Vec<u8>,
    until: u64,
    taken: Option<Pair>,
}

const AGAIN: &str = "An answer to this question was used before the run was started again. What followed may have happened or not.";

impl Asks {
    /// The run is named at random, so no answer to another run's question fits
    /// one of this run. With a run file it keeps the name it has there.
    pub fn open(
        folder: &str,
        network: String,
        signed: Vec<String>,
        people: Vec<Person>,
        run_file: Option<&str>,
        uses: Uses,
    ) -> Result<Asks, String> {
        let folder = PathBuf::from(folder);
        if !folder.is_dir() {
            return Err(format!("the --asks folder {} is not there", folder.display()));
        }
        let mut asks = Asks {
            folder,
            network,
            run: format!("run-{}", random_hex(16)),
            signed,
            people,
            asked: Mutex::default(),
            notes: None,
            uses,
            taken: Mutex::default(),
        };
        if let Some(path) = run_file {
            asks.load(path).map_err(|e| format!("the run file {path}: {e}"))?;
        }
        Ok(asks)
    }

    /// Takes up the run a file holds, or starts one there. Locked for as long as
    /// this engine lives: two engines on one run would each use an answer.
    fn load(&mut self, path: &str) -> Result<(), String> {
        let real = |p: &Path| p.canonicalize().map_err(|e| e.to_string());
        let parent = Path::new(path)
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        // Whoever can write to the shared folder could take a note away there,
        // and have an answer used twice.
        if real(parent)?.starts_with(real(&self.folder)?) {
            return Err("it is in the --asks folder, which others can write to; keep it elsewhere".into());
        }
        let mut options = OpenOptions::new();
        options.read(true).append(true).create(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(path).map_err(|e| format!("cannot open ({e})"))?;
        match file.try_lock() {
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) => return Err("another engine is running it".into()),
            Err(e) => return Err(format!("cannot lock ({e})")),
        }
        let mut text = String::new();
        file.read_to_string(&mut text).map_err(|e| format!("cannot read ({e})"))?;
        // A last line with no newline is a write the engine died in: what it
        // was to note had not happened yet.
        let whole = text.rfind('\n').map_or(0, |i| i + 1);
        file.set_len(whole as u64).map_err(|e| format!("cannot write ({e})"))?;
        self.replay(&text[..whole])?;
        let new = whole == 0;
        self.notes = Some(Mutex::new(file));
        if new {
            self.note(Obj::new().str("k", "run").int("v", RUN_FILE).str("run", &self.run))?;
        }
        self.check_taken()
    }

    /// The answers kept from before the restart, against the grants of today:
    /// one whose key is gone since is used up, and its question asked anew.
    fn check_taken(&self) -> Result<(), String> {
        let mut gone = Vec::new();
        for equal in self.asked.lock().unwrap_or_else(|e| e.into_inner()).values_mut() {
            let mut open = Vec::new();
            for s in std::mem::take(&mut equal.open) {
                let holds = match &s.taken {
                    None => true,
                    Some((answer, sig)) => match approval::verify(&s.bytes, answer, sig, &self.people) {
                        Ok(_) => true,
                        Err(approval::No::Refused(_)) => false,
                        Err(approval::No::Unable(why)) => return Err(format!("an answer in it cannot be checked: {why}")),
                    },
                };
                if holds {
                    open.push(s);
                } else {
                    equal.used = true;
                    gone.push(s.id);
                }
            }
            equal.open = open;
        }
        gone.iter().try_for_each(|id| self.used(id))
    }

    fn replay(&mut self, text: &str) -> Result<(), String> {
        let mut asked: HashMap<String, Equal> = HashMap::new();
        for (i, row) in text.lines().enumerate() {
            let bad = |why: &str| format!("line {}: {why}", i + 1);
            let line = json::parse(row).map_err(|e| bad(&format!("not JSON ({e})")))?;
            let get = |k: &str| line.get(k).and_then(Value::as_str).ok_or_else(|| bad(&format!("no {k}")));
            match (i, get("k")?) {
                (0, "run") => {
                    if line.get("v").and_then(Value::as_i64) != Some(RUN_FILE) {
                        return Err(bad("a version this engine does not know"));
                    }
                    self.run = get("run")?.to_string();
                }
                (0, _) | (_, "run") => return Err(bad("the run's line is the first, and only the first")),
                (_, "ask") => {
                    let equal = asked.entry(get("equal")?.to_string()).or_default();
                    let number = |k: &str| line.get(k).and_then(Value::as_u64).ok_or_else(|| bad(&format!("no {k}")));
                    equal.nth = equal.nth.max(number("nth")? as i64);
                    equal.open.retain(|s| get("id").is_ok_and(|id| s.id != id));
                    equal.open.push(Stored {
                        id: get("id")?.to_string(),
                        bytes: get("ask")?.as_bytes().to_vec(),
                        until: number("until")?,
                        taken: None,
                    });
                }
                (_, "taken") => {
                    let (id, pair) = (get("id")?, (get("answer")?.as_bytes().to_vec(), get("sig")?.as_bytes().to_vec()));
                    if let Some(s) = asked.values_mut().flat_map(|e| &mut e.open).find(|s| s.id == id) {
                        s.taken = Some(pair);
                    }
                }
                (_, k @ ("used" | "closed")) => {
                    let id = get("id")?;
                    for equal in asked.values_mut() {
                        let before = equal.open.len();
                        equal.open.retain(|s| s.id != id);
                        equal.used |= k == "used" && equal.open.len() < before;
                    }
                }
                _ => return Err(bad("a line this engine does not know")),
            }
        }
        self.asked = Mutex::new(asked);
        Ok(())
    }

    /// One line of the run file, on the disk before this returns.
    fn note(&self, line: Obj) -> Result<(), String> {
        let Some(notes) = &self.notes else { return Ok(()) };
        let mut file = notes.lock().unwrap_or_else(|e| e.into_inner());
        let failed = |e: std::io::Error| format!("the run file: {e}");
        let whole = file.metadata().map_err(failed)?.len();
        let done = file
            .write_all((json::write(&line.build()) + "\n").as_bytes())
            .and_then(|_| file.sync_data());
        if done.is_err() {
            // Half a line (a full disk) would spoil the next one.
            let _ = file.set_len(whole);
        }
        done.map_err(failed)
    }

    /// Can this run be started again and find its open questions?
    pub fn returns(&self) -> bool {
        self.notes.is_some()
    }

    /// An answer to this question is about to be handed on. The run file gets
    /// it whole, for a run started again before anything used it up.
    pub fn take(&self, neuron: &str, id: &str, (answer, sig): &Pair) -> Result<(), String> {
        let text = |b: &[u8]| String::from_utf8(b.to_vec()).map_err(|_| "it is not UTF-8".to_string());
        self.note(
            Obj::new()
                .str("k", "taken")
                .str("id", id)
                .str("answer", text(answer)?)
                .str("sig", text(sig)?),
        )?;
        self.taken_now().push((neuron.to_string(), id.to_string()));
        Ok(())
    }

    fn taken_now(&self) -> std::sync::MutexGuard<'_, Vec<(String, String)>> {
        self.taken.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `neuron` is about to start, or to give the run's answer: every answer
    /// that can have led to it is used up, on the disk before this returns. It
    /// may take one of another trace too, and that person is then asked once
    /// more after a restart; the other way round, something would happen twice.
    pub fn spend(&self, neuron: &str) -> Result<(), String> {
        let Some(from) = self.uses.get(neuron) else { return Ok(()) };
        let mut taken = self.taken_now();
        while let Some(i) = taken.iter().position(|(n, _)| from.contains(n)) {
            self.used(&taken[i].1)?;
            taken.remove(i);
        }
        Ok(())
    }

    /// No restarted run takes this question's answer again.
    fn used(&self, id: &str) -> Result<(), String> {
        self.note(Obj::new().str("k", "used").str("id", id))
    }

    /// This question takes no answer any more.
    pub fn closed(&self, id: &str) -> Result<(), String> {
        self.note(Obj::new().str("k", "closed").str("id", id))
    }

    /// The run's name, which a run file keeps.
    pub fn run(&self) -> &str {
        &self.run
    }

    /// The question of `item`, if its neuron takes signed answers.
    pub fn ask(&self, item: &NewItem) -> Option<Ask> {
        if !self.signed.contains(&item.neuron) {
            return None;
        }
        let to: Vec<Value> = self
            .people
            .iter()
            .filter(|p| p.may_answer(&item.neuron, &item.payload))
            .map(|p| Value::Str(p.id.clone()))
            .collect();
        let of = |nth: i64| {
            Obj::new()
                .int("v", approval::VERSION)
                .str("network", &self.network)
                .str("run", &self.run)
                .str("neuron", &item.neuron)
                .int("nth", nth)
                .set("input", item.payload.clone())
                .set("to", Value::Arr(to.clone()))
        };
        let key = hex(&sha256(json::write(&of(0).build()).as_bytes()));
        let mut asked = self.asked.lock().unwrap_or_else(|e| e.into_inner());
        let equal = asked.entry(key.clone()).or_default();
        let now = now_ms();
        // Asked before a restart, and open: the same question, its answer may
        // be there already. One that expired meanwhile is asked anew.
        while !equal.open.is_empty() {
            let old = equal.open.remove(0);
            // An answer taken in time stays in time.
            if old.taken.is_some() || old.until > now {
                let mut ask = Ask::new(old.id, key, 0, old.bytes, old.until);
                ask.taken = old.taken;
                return Some(ask);
            }
        }
        equal.nth += 1;
        let nth = equal.nth;
        let ask = of(nth).set_if("again", equal.used.then(|| Value::Str(AGAIN.into())));
        let id = hex(&sha256(json::write(&ask.build()).as_bytes()));
        let until = now + item.timeout;
        let ask = of(nth)
            .set_if("again", equal.used.then(|| Value::Str(AGAIN.into())))
            .str("expires", utc(until / 1000));
        Some(Ask::new(id, key, nth, json::write(&ask.build()).into_bytes(), until))
    }

    /// Writes a question whole or not at all; its file name.
    /// The run file has it first, so a question in the folder is never one a
    /// restarted run does not know.
    pub fn write(&self, ask: &Ask) -> Result<String, String> {
        if ask.nth > 0 {
            self.note(
                Obj::new()
                    .str("k", "ask")
                    .str("id", &ask.id)
                    .str("equal", &ask.equal)
                    .int("nth", ask.nth)
                    .int("until", ask.until as i64)
                    .str("ask", String::from_utf8_lossy(&ask.bytes)),
            )?;
        }
        let name = format!("{}.ask.json", ask.id);
        put(&self.folder, &name, &ask.bytes)?;
        Ok(name)
    }

    /// Tells the approvers how a question stands: `<id>.status.json`. For their
    /// pages only; the run never reads it.
    pub fn tell(&self, ask: &Ask, status: &str, by: Option<String>) -> Result<(), String> {
        let refused = ask
            .refused
            .iter()
            .map(|r| Obj::new().str("file", &r.file).str("answer", &r.answer).str("why", &r.why).build());
        let v = Obj::new()
            .int("v", approval::VERSION)
            .str("status", status)
            .set_if("by", by.map(Value::Str))
            .set("refused", Value::Arr(refused.collect()))
            .build();
        put(&self.folder, &format!("{}.status.json", ask.id), json::write(&v).as_bytes())
    }

    /// The names of the answers in the folder, any run's: `<id>.<who>.answer.json`.
    pub fn answers(&self) -> Vec<String> {
        names(&self.folder, ".answer.json")
    }

    /// An answer and its signature; `None` until both are there.
    pub fn read(&self, name: &str) -> Result<Option<Pair>, String> {
        let (answer, sig) = (self.folder.join(name), self.folder.join(format!("{name}.sig")));
        // Only files: opening a pipe somebody left here would wait for ever.
        if !answer.is_file() || !sig.is_file() {
            return Ok(None);
        }
        let read = |p: &Path| match approval::read(p) {
            Ok(b) => Ok(b),
            Err(approval::No::Refused(why) | approval::No::Unable(why)) => Err(why),
        };
        Ok(Some((read(&answer)?, read(&sig)?)))
    }
}

/// The files of `folder` whose name ends in `end`, in order.
pub fn names(folder: &Path, end: &str) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new(); // a share that is away for a moment
    };
    let mut names: Vec<String> = entries
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| n.ends_with(end) && !n.starts_with('.'))
        .collect();
    names.sort();
    names
}

/// Writes a file whole or not at all.
pub fn put(folder: &Path, name: &str, bytes: &[u8]) -> Result<(), String> {
    let part = folder.join(format!(".{name}.{}.part", random_hex(4)));
    let done = std::fs::write(&part, bytes).and_then(|_| std::fs::rename(&part, folder.join(name)));
    if done.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    done.map_err(|e| e.to_string())
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Now, as `utc` writes it.
pub fn utc_now() -> String {
    utc(now_ms() / 1000)
}

/// The digest of a network's files by what they hold: SHA-256 over the digest
/// of the network file and then those of the files it is composed of, sorted,
/// each in hexadecimal and a line of its own. No path is in it, so it is the
/// same on every machine.
pub fn network<'a>(file: &Path, composed: impl Iterator<Item = &'a PathBuf>) -> Result<String, String> {
    let digest = |p: &Path| {
        std::fs::read(p)
            .map(|b| hex(&sha256(&b)))
            .map_err(|e| format!("{}: cannot read ({e})", p.display()))
    };
    let mut others = composed.map(|p| digest(p)).collect::<Result<Vec<_>, _>>()?;
    others.sort();
    let mut lines = digest(file)?;
    lines.push('\n');
    for d in others {
        lines.push_str(&d);
        lines.push('\n');
    }
    Ok(format!("sha256:{}", hex(&sha256(lines.as_bytes()))))
}

/// Seconds since the epoch as `2026-12-24T09:00:00Z` (Hinnant's civil-from-days).
pub fn utc(secs: u64) -> String {
    let (days, s) = ((secs / 86_400) as i64, secs % 86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", s / 3600, s / 60 % 60, s % 60)
}

/// The ms since the epoch of a UTC time written as `utc` writes it.
pub fn utc_ms(text: &str) -> Option<u64> {
    let n = |r: std::ops::Range<usize>| text.get(r)?.parse::<i64>().ok();
    let (y, m, d) = (n(0..4)?, n(5..7)?, n(8..10)?);
    let (y, m) = if m <= 2 { (y - 1, m + 9) } else { (y, m - 3) };
    let (era, yoe) = (y.div_euclid(400), y.rem_euclid(400));
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + (153 * m + 2) / 5 + d - 1 - 719_468;
    let secs = days * 86_400 + n(11..13)? * 3600 + n(14..16)? * 60 + n(17..19)?;
    u64::try_from(secs).ok()?.checked_mul(1000)
}

#[cfg(test)]
mod tests {
    use super::utc;

    #[test]
    fn utc_gives_the_calendars_day() {
        for (secs, is) in [
            (0, "1970-01-01T00:00:00Z"),
            (951_782_399, "2000-02-28T23:59:59Z"),
            (951_782_400, "2000-02-29T00:00:00Z"),
            (1_709_251_200, "2024-03-01T00:00:00Z"),
            (4_102_444_799, "2099-12-31T23:59:59Z"),
        ] {
            assert_eq!(utc(secs), is);
            assert_eq!(super::utc_ms(is), Some(secs * 1000));
        }
    }
}
