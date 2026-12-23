// The questions of a run that need a signed answer, as files in a folder that
// other machines can reach (decision 0040, SPEC Appendix F): `run --asks
// <folder>`. The desk's thread writes them and takes the answers (`desk.rs`);
// this is what the files are called and hold.
//
// The folder is shared and not trusted. The run keeps the bytes of every
// question itself and judges an answer against those, never against the file.
use crate::approval;
use crate::contract::{hex, sha256};
use crate::desk::{random_hex, NewItem};
use crate::json::{self, Obj};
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
    /// How often each question was asked: two equal ones need two answers.
    asked: Mutex<HashMap<[u8; 32], i64>>,
}

impl Asks {
    /// The run is named at random, so no answer to another run's question fits
    /// one of this run.
    pub fn open(folder: &str, network: String, signed: Vec<String>) -> Result<Asks, String> {
        let folder = PathBuf::from(folder);
        if !folder.is_dir() {
            return Err(format!("the --asks folder {} is not there", folder.display()));
        }
        Ok(Asks {
            folder,
            network,
            run: format!("run-{}", random_hex(16)),
            signed,
            asked: Mutex::default(),
        })
    }

    /// The question of `item`, if its neuron takes signed answers.
    pub fn ask(&self, item: &NewItem) -> Option<Ask> {
        if !self.signed.contains(&item.neuron) {
            return None;
        }
        let of = |nth: i64| {
            Obj::new()
                .int("v", approval::VERSION)
                .str("network", &self.network)
                .str("run", &self.run)
                .str("neuron", &item.neuron)
                .int("nth", nth)
                .set("input", item.payload.clone())
        };
        let nth = {
            let mut asked = self.asked.lock().unwrap_or_else(|e| e.into_inner());
            let n = asked.entry(sha256(json::write(&of(0).build()).as_bytes())).or_insert(0);
            *n += 1;
            *n
        };
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let expires = utc((now + item.timeout) / 1000);
        Some(Ask {
            id: hex(&sha256(json::write(&of(nth).build()).as_bytes())),
            bytes: json::write(&of(nth).str("expires", &expires).build()).into_bytes(),
            expires,
            written: false,
        })
    }

    /// Writes a question whole or not at all; its file name.
    pub fn write(&self, ask: &Ask) -> Result<String, String> {
        let name = format!("{}.ask.json", ask.id);
        let part = self.folder.join(format!(".{name}.part"));
        std::fs::write(&part, &ask.bytes)
            .and_then(|_| std::fs::rename(&part, self.folder.join(&name)))
            .map_err(|e| e.to_string())?;
        Ok(name)
    }

    /// The names of the answers in the folder, any run's: `<id>.<who>.answer.json`.
    pub fn answers(&self) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(&self.folder) else {
            return Vec::new(); // a share that is away for a moment
        };
        let mut names: Vec<String> = entries
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .filter(|n| n.ends_with(".answer.json"))
            .collect();
        names.sort();
        names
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
