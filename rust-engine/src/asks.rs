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
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// One question, as the file holds it.
#[derive(Clone)]
pub struct Ask {
    /// The file's name without `.ask.json`: SHA-256 of the question but its expiry.
    pub id: String,
    pub bytes: Vec<u8>,
    pub expires: String,
    pub written: bool,
    /// The answers refused so far, the latest of each file.
    pub refused: Vec<Refusal>,
    /// Does the status file say how the question stands now?
    pub told: bool,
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
    /// How often each question was asked: two equal ones need two answers.
    asked: Mutex<HashMap<[u8; 32], i64>>,
}

impl Asks {
    /// The run is named at random, so no answer to another run's question fits
    /// one of this run.
    pub fn open(folder: &str, network: String, signed: Vec<String>, people: Vec<Person>) -> Result<Asks, String> {
        let folder = PathBuf::from(folder);
        if !folder.is_dir() {
            return Err(format!("the --asks folder {} is not there", folder.display()));
        }
        Ok(Asks {
            folder,
            network,
            run: format!("run-{}", random_hex(16)),
            signed,
            people,
            asked: Mutex::default(),
        })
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
        let nth = {
            let mut asked = self.asked.lock().unwrap_or_else(|e| e.into_inner());
            let n = asked.entry(sha256(json::write(&of(0).build()).as_bytes())).or_insert(0);
            *n += 1;
            *n
        };
        let expires = utc_in(item.timeout);
        Some(Ask {
            id: hex(&sha256(json::write(&of(nth).build()).as_bytes())),
            bytes: json::write(&of(nth).str("expires", &expires).build()).into_bytes(),
            expires,
            written: false,
            refused: Vec::new(),
            told: true, // that it waits is what the ask says
        })
    }

    /// Writes a question whole or not at all; its file name.
    pub fn write(&self, ask: &Ask) -> Result<String, String> {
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

/// The time `ms` from now, as `utc` writes it.
pub fn utc_in(ms: u64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    utc((now + ms) / 1000)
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
fn utc(secs: u64) -> String {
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
        }
    }
}
