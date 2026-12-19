//! A carried ground (SPEC 4.5.1, decision 0035): the lines of a journal, read
//! into the entries a run starts with; and the journal file that holds them
//! between runs (4.5.2): the lock, the load that compacts, the write-through.
//! A fixture hands the lines in and collects what the run appends in memory
//! (CONFORMANCE 2), as does the page host (decision 0036): neither touches a file.

use crate::json::{self, Obj, Value};
use crate::net::Network;
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// The journal format this engine reads (4.5.2).
const VERSION: i64 = 1;

/// The entries the lines carry, by place, with `at` on the new run's clock:
/// a line's wall instant minus `start` (the run's start, wall ms since the
/// epoch; positive for an instant after it, which the engine reads as 0 at
/// time zero, so a clock set back never makes an entry younger). The last `ground` line of a place is its entry.
/// `name` and `evaporate` are the network's; a house that differs refuses.
pub fn carry(lines: &[Value], name: &str, evaporate: f64, start: i64) -> Result<HashMap<String, (f64, i64)>, String> {
    let bad = |i: usize, why: &str| format!("the carried ground, line {}: {} (4.5.1)", i + 1, why);
    if name.is_empty() {
        return Err("a carried ground, and the network has no name (4.5.1)".into());
    }
    let mut places = HashMap::new();
    for (i, line) in lines.iter().enumerate() {
        if !line.is_obj() {
            return Err(bad(i, "not an object"));
        }
        let kind = line.get("k").and_then(Value::as_str).ok_or_else(|| bad(i, "no kind `k`"))?;
        if (i == 0) != (kind == "house") {
            return Err(bad(i, "the house line is the first line, and only the first"));
        }
        match kind {
            "house" => {
                if line.get("v").and_then(Value::as_i64) != Some(VERSION) {
                    return Err(bad(i, "a version this engine does not know"));
                }
                line.get("id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| bad(i, "a house without a string id"))?;
                if line.get("net").and_then(Value::as_str) != Some(name) {
                    return Err(bad(i, "written for another network name"));
                }
                match line.get("evaporate") {
                    Some(Value::Int(n)) if *n as f64 == evaporate => {}
                    Some(Value::Float(f)) if f.get() == evaporate => {}
                    _ => return Err(bad(i, "written under another evaporate")),
                }
            }
            "run" => {
                line.get("start")
                    .and_then(Value::as_i64)
                    .ok_or_else(|| bad(i, "a run without an integer start"))?;
            }
            "ground" => {
                let place = line.get("place").and_then(Value::as_str).ok_or_else(|| bad(i, "no place"))?;
                let v = match line.get("v") {
                    Some(Value::Int(n)) => *n as f64,
                    Some(Value::Float(f)) => f.get(),
                    _ => return Err(bad(i, "no numeric v")),
                };
                let at = line.get("at").and_then(Value::as_i64).ok_or_else(|| bad(i, "no integer at"))?;
                places.insert(place.to_string(), (v, at.saturating_sub(start)));
            }
            _ => return Err(bad(i, "a line kind this engine does not know")),
        }
    }
    if lines.is_empty() {
        return Err("the carried ground has no house line (4.5.1)".into());
    }
    Ok(places)
}

/// Where the lines go: the journal's file, held under its lock, or a fixture's
/// memory.
enum Sink {
    File { path: PathBuf, file: Mutex<File> },
    Memory(Arc<Mutex<Vec<Value>>>),
}

struct Inner {
    sink: Sink,
    /// The network's `name` and the ground's `evaporate`: what a load checks the house against.
    name: String,
    evaporate: f64,
    /// Whether a failed write was said already: once, as the stream's (9.1).
    said: AtomicBool,
}

/// A journal (4.5.2). Cloned into the engine that writes it; a hosted graph's
/// worker keeps the one for its life and loads it again for each engine.
#[derive(Clone)]
pub struct Journal(Arc<Inner>);

/// A new file for `path`, created owner-only (it names places) and locked
/// before anything is written to it.
fn create_locked(path: &str) -> Result<File, String> {
    let mut options = OpenOptions::new();
    options.read(true).append(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let file = options.open(path).map_err(|e| format!("the journal {path}: cannot create ({e})"))?;
    file.try_lock().map_err(|e| format!("the journal {path}: cannot lock ({e})"))?;
    Ok(file)
}

/// The journal file, created owner-only and locked: a file another engine
/// holds is refused. The lock is the OS's, released when the process ends. A
/// lock on a file that is no longer the one at `path` (another engine
/// compacted it between our open and our lock) holds nothing: opened again once.
fn hold(path: &str) -> Result<File, String> {
    let mut options = OpenOptions::new();
    options.read(true).append(true).create(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    for _ in 0..2 {
        let file = options.open(path).map_err(|e| format!("the journal {path}: cannot open ({e})"))?;
        match file.try_lock() {
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) => return Err(format!("the journal {path} is held by another engine (4.5.2)")),
            Err(e) => return Err(format!("the journal {path}: cannot lock ({e})")),
        }
        if is_at(&file, path)? {
            return Ok(file);
        }
    }
    Err(format!("the journal {path} is being rewritten by another engine (4.5.2)"))
}

/// Whether the locked `file` is still the one at `path`: the inode of each.
/// The engine runs on unix (host.rs); the page host, built for wasm32, keeps
/// no files and never calls this, but the crate must still compile there.
#[cfg(unix)]
fn is_at(file: &File, path: &str) -> Result<bool, String> {
    use std::os::unix::fs::MetadataExt;
    let ours = file.metadata().map_err(|e| e.to_string())?.ino();
    Ok(std::fs::metadata(path).map(|m| m.ino() == ours).unwrap_or(false))
}

#[cfg(not(unix))]
fn is_at(_file: &File, _path: &str) -> Result<bool, String> {
    Ok(true)
}

/// The text of lines: one JSON line each, a newline after every one (4.5.2).
pub fn text_of(lines: &[Value]) -> String {
    lines.iter().map(|l| json::write(l) + "\n").collect()
}

/// A random journal id: 16 bytes of the OS's, hex. The file journal's; the
/// page host's comes from its page (`crypto.getRandomValues`), because
/// `/dev/urandom` is not there.
fn random_id() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    std::io::Read::read_exact(&mut File::open("/dev/urandom").map_err(|e| e.to_string())?, &mut bytes)
        .map_err(|e| format!("a journal id: /dev/urandom is unreadable ({e})"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// The lines of a journal's text (4.5.2): blank lines skipped, a last row with
/// no newline after it that is not JSON dropped (a write the engine died in),
/// any other row that is not JSON refused. A new journal (empty text, or only
/// such rows) starts with its house line, `new_id` called then; the lines are
/// checked as 4.5.1 says and compacted to the house and the last line of each
/// place. A function of the text: the file's `load` and the page host's open
/// both call it.
pub fn compact_text(text: &str, name: &str, evaporate: f64, new_id: impl FnOnce() -> Result<String, String>) -> Result<Vec<Value>, String> {
    let mut lines = Vec::new();
    let rows: Vec<&str> = text.split('\n').collect();
    for (i, row) in rows.iter().enumerate() {
        if json::is_blank(row) {
            continue;
        }
        match json::parse(row) {
            Ok(v) => lines.push(v),
            Err(_) if i + 1 == rows.len() => {}
            Err(e) => return Err(format!("line {} is not JSON ({e})", i + 1)),
        }
    }
    if lines.is_empty() {
        lines.push(
            Obj::new()
                .str("k", "house")
                .int("v", VERSION)
                .str("id", new_id()?)
                .str("net", name.to_string())
                .set("evaporate", Value::float(evaporate).ok_or("the ground's evaporate is not finite")?)
                .build(),
        );
    }
    carry(&lines, name, evaporate, 0)?;
    // The last ground line of each place, after the house.
    let place = |l: &Value| match l.get("k").and_then(Value::as_str) {
        Some("ground") => l.get("place").and_then(Value::as_str).map(str::to_string),
        _ => None,
    };
    let mut last: HashMap<String, usize> = HashMap::new();
    for (i, l) in lines.iter().enumerate() {
        if let Some(p) = place(l) {
            last.insert(p, i);
        }
    }
    Ok(lines
        .into_iter()
        .enumerate()
        .filter(|(i, l)| *i == 0 || place(l).is_some_and(|p| last[&p] == *i))
        .map(|(_, l)| l)
        .collect())
}

impl Journal {
    /// Open and lock `path` for this network (4.5.2): it needs a `name` and a
    /// `ground`. Nothing is read yet: `load` does that.
    pub fn open(path: &str, net: &Network) -> Result<Journal, String> {
        let ground = net.ground.as_ref().ok_or("a journal, and the network declares no ground (4.5.2)")?;
        if net.name.is_empty() {
            return Err("a journal, and the network has no name (4.5.2)".into());
        }
        Ok(Journal(Arc::new(Inner {
            sink: Sink::File {
                path: PathBuf::from(path),
                file: Mutex::new(hold(path)?),
            },
            name: net.name.clone(),
            evaporate: ground.evaporate,
            said: AtomicBool::new(false),
        })))
    }

    /// A fixture's journal: the lines a run appends are kept in `lines`.
    pub fn memory(lines: Arc<Mutex<Vec<Value>>>) -> Journal {
        Journal(Arc::new(Inner {
            sink: Sink::Memory(lines),
            name: String::new(),
            evaporate: 0.0,
            said: AtomicBool::new(false),
        }))
    }

    /// Load the file (4.5.2): check it as 4.5.1 says, start it if it is new or
    /// empty, and rewrite it as the house and the last line of each place, in a
    /// new file renamed over the old one (so a failure leaves the old one, and
    /// the lock moves to the new one). Returns the lines to carry. Every call
    /// reads the file as it stands now: a replanted engine sees what the last wrote.
    pub fn load(&self) -> Result<Vec<Value>, String> {
        let Sink::File { path, file } = &self.0.sink else {
            return Ok(Vec::new());
        };
        let name = path.to_string_lossy();
        let mut held = file.lock().unwrap_or_else(|e| e.into_inner());
        let text = std::fs::read_to_string(path).map_err(|e| format!("the journal {name}: cannot read ({e})"))?;
        let kept = compact_text(&text, &self.0.name, self.0.evaporate, random_id).map_err(|e| format!("the journal {name}: {e}"))?;
        // The new file is locked before it holds a line and keeps its lock
        // across the rename, so there is no moment the path names an unheld file.
        let tmp = format!("{name}.new");
        match std::fs::remove_file(&tmp) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(format!("the journal {name}: cannot clear {tmp} ({e})")),
            _ => {}
        }
        let mut next = create_locked(&tmp)?;
        let out = text_of(&kept);
        next.write_all(out.as_bytes())
            .and_then(|()| std::fs::rename(&tmp, path))
            .map_err(|e| format!("the journal {name}: cannot rewrite it ({e})"))?;
        *held = next;
        Ok(kept)
    }

    /// One line, written through (4.5.2): a single `write`, no `fsync`. A write
    /// that fails is said once and the run goes on.
    pub fn append(&self, line: &Value) {
        match &self.0.sink {
            Sink::Memory(lines) => lines.lock().unwrap_or_else(|e| e.into_inner()).push(line.clone()),
            Sink::File { file, .. } => {
                let text = json::write(line) + "\n";
                let mut f = file.lock().unwrap_or_else(|e| e.into_inner());
                if let Err(e) = f.write_all(text.as_bytes()) {
                    if !self.0.said.swap(true, Ordering::SeqCst) {
                        crate::host::say(&format!(
                            "journal: a line did not write ({e}); the run goes on and the line is lost"
                        ));
                    }
                }
            }
        }
    }
}

/// The `run` line (4.5.2): the wall instant of the run's time zero.
pub fn run_line(start: i64) -> Value {
    Obj::new().str("k", "run").int("start", start).build()
}

/// The `ground` line of one write (4.5.2).
pub fn ground_line(place: &str, v: json::FiniteFloat, at: i64) -> Value {
    Obj::new()
        .str("k", "ground")
        .str("place", place)
        .set("v", Value::Float(v))
        .int("at", at)
        .build()
}
