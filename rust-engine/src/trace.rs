// The trace and the live stream (the `--trace` and `--stream` of `run`).
use crate::host::STREAM_GRACE_MS;
use crate::json::{write, Obj, Value};
use crate::net::{Kind, Network};
use std::collections::VecDeque;
use std::fs::File;
use std::io::{ErrorKind, Write};
#[cfg(unix)]
use std::os::fd::{AsFd, AsRawFd};
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

pub const FORMAT: &str = "agent-neuron-trace";
pub const VERSION: i64 = 1;
pub const LIBRARY: &str = env!("CARGO_PKG_VERSION");
pub const ENGINE_NAME: &str = "agent-neuron-rust";

/// The trace header's `ids` field: how the file's event ids were assigned,
/// keyed "signal" and "trace" as the format names its two id kinds
/// (docs/TRACE.md: "Ids (signal ids, trace ids) are opaque strings: compare
/// them, never parse them"). This engine's scheme is `run-numbered`: the
/// run's own sequential decimal numbers, 1, 2, 3, ... from the one counter
/// the whole run draws on, in the order signals exist; a chain's `trace` id
/// is its first signal's id, and ids never reach a program (SPEC 11.1). An
/// inner signal takes a number of the same counter and is sealed (SPEC 2.6),
/// so the outer file's ids name no inner id. A v1 reader ignores a field it
/// does not know; a v1 writer may add one. Written on every trace the two
/// trace routes write (`run --trace`, and the MCP surface's `keep_trace`),
/// through the one header builder below.
pub const IDS_SIGNAL: &str = "run-numbered";
pub const IDS_TRACE: &str = "run-numbered";

pub fn ids_value() -> Value {
    Obj::new().str("signal", IDS_SIGNAL).str("trace", IDS_TRACE).build()
}

/// The trace header's kind of each network kind, as the format's `kind` lists
/// it (TRACE.md: a `network` is written `composed`).
fn kind_of(k: &Kind) -> &'static str {
    match k {
        Kind::Source => "source",
        Kind::Run(_) => "run",
        Kind::Serve(_) => "serve",
        Kind::Http(_) => "http",
        Kind::Human => "human",
        Kind::Network(_) | Kind::Team(_) => "composed",
    }
}

/// Units to whole-number amounts, as a trace writes a budget or a cost.
pub fn units_value(units: &crate::fixture::Units) -> Value {
    Value::Obj(units.iter().map(|(u, amt)| (u.clone(), Value::Int(*amt))).collect())
}

/// One neuron as a v1 trace declares it (TRACE.md "neurons"): `id`, `kind`,
/// a `description` that is never empty (the file's own words, or `<kind>
/// neuron`, SPEC 7.1), `options` when set and `cost` when declared. The
/// trace and the MCP `describe_network` tool share it, so the two never
/// describe one neuron two ways.
pub fn neuron_value(n: &crate::net::Node) -> Value {
    let kind = kind_of(&n.kind);
    let mut o = Obj::new().str("id", n.id.clone()).str("kind", kind);
    let desc = if n.desc.is_empty() {
        format!("<{}> neuron", kind)
    } else {
        n.desc.clone()
    };
    o = o.str("description", desc);
    let mut options = Obj::new();
    if let Some(t) = n.opts.threshold {
        options = options.int("threshold", t as i64);
    }
    if let Some(w) = n.opts.within {
        options = options.int("within", w as i64);
    }
    if let Some(m) = n.opts.max_hops {
        options = options.int("maxHops", m as i64);
    }
    if let Value::Obj(entries) = options.build() {
        if !entries.is_empty() {
            o = o.set("options", Value::Obj(entries));
        }
    }
    if let Some(cost) = &n.opts.cost {
        o = o.set("cost", units_value(cost));
    }
    // `at` (decision 0025): the network file's own placement, carried so a
    // drawing tool that reads a trace can stand the cast where the author put
    // it. It is descriptive like `description`: no engine acts on it, and a
    // reader that does not know it ignores it.
    if let Some(at) = n.at {
        o = o.set("at", Value::Arr(at.iter().map(|v| number(*v)).collect()));
    }
    o.build()
}

/// A number as the engine writes it: an integer when the value is whole, so a
/// placement of 2 is `2` and one of 2.5 is `2.5`.
pub fn number(v: f64) -> Value {
    if v.fract() == 0.0 && v.abs() < 9.0e15 {
        Value::Int(v as i64)
    } else {
        Value::float(v).expect("network positions are finite")
    }
}

/// One link as a v1 trace declares it: `from`, `to`, and the file's `label`
/// when it has one (SPEC 2.5, decision 0026). The label is descriptive like
/// `at`: no engine acts on it, and a reader that does not know it ignores it.
pub fn link_value(l: &crate::net::Link) -> Value {
    let mut o = Obj::new().str("from", l.from.clone()).str("to", l.to.clone());
    if let Some(label) = &l.label {
        o = o.str("label", label.clone());
    }
    o.build()
}

/// The trace file, per format v1 (docs/TRACE.md) and SPEC 7.1: the header
/// first, then neurons, links, events (one per line, so diffs read well), and
/// the demo's `summary` (the engine writes `{}`).
pub fn build(net: &Network, demo_fallback: &str, events: &[Value], carried: usize) -> String {
    let demo = if net.name.is_empty() {
        demo_fallback.to_string()
    } else {
        net.name.clone()
    };
    let mut out = String::new();
    out.push_str("{\n");
    let kv = |k: &str, v: &Value| format!("  \"{}\": {}", k, write(v));
    let mut lines = vec![
        kv("format", &Value::Str(FORMAT.into())),
        kv("version", &Value::Int(VERSION)),
        kv("demo", &Value::Str(demo.clone())),
        kv("description", &Value::Str(net.description.clone())),
        kv("library", &Value::Str(LIBRARY.into())),
        kv("engine", &Value::Str(ENGINE_NAME.into())),
        kv("ids", &ids_value()),
    ];
    if let Some(budget) = &net.budget {
        lines.push(kv("budget", &units_value(budget)));
    }
    // The places a carried ground gave the run (SPEC 4.5.1): additive, and
    // absent when there was none.
    if carried > 0 {
        lines.push(kv("carried", &Value::Int(carried as i64)));
    }
    // A neuron's `description` is never empty in a trace: the file's own
    // words, or `<kind> neuron` (SPEC 7.1).
    let mut neurons = String::from("  \"neurons\": [\n");
    for (i, n) in net.nodes.iter().enumerate() {
        let comma = if i + 1 < net.nodes.len() { "," } else { "" };
        neurons.push_str(&format!("    {}{}\n", write(&neuron_value(n)), comma));
    }
    neurons.push_str("  ]");
    lines.push(neurons);
    let mut links = String::from("  \"links\": [\n");
    for (i, l) in net.links.iter().enumerate() {
        let comma = if i + 1 < net.links.len() { "," } else { "" };
        links.push_str(&format!("    {}{}\n", write(&link_value(l)), comma));
    }
    links.push_str("  ]");
    lines.push(links);
    let mut events_lines = String::from("  \"events\": [\n");
    for (i, ev) in events.iter().enumerate() {
        let comma = if i + 1 < events.len() { "," } else { "" };
        events_lines.push_str(&format!("    {}{}\n", write(ev), comma));
    }
    events_lines.push_str("  ]");
    lines.push(events_lines);
    lines.push("  \"summary\": {}".to_string());
    out.push_str(&lines.join(",\n"));
    out.push_str("\n}\n");
    out
}

pub fn write_trace(path: &str, net: &Network, demo_fallback: &str, events: &[Value], carried: usize) -> Result<(), String> {
    let text = encoded(path, build(net, demo_fallback, events, carried));
    std::fs::write(path, text).map_err(|e| format!("{}: cannot write ({})", path, e))
}

/// Whether a trace or stream path names a gzip file (TRACE.md): by its name.
pub fn is_gz(path: &str) -> bool {
    path.ends_with(".gz")
}

/// The bytes a trace written to `path` holds: the text, gzipped for a `.gz` name.
fn encoded(path: &str, text: String) -> Vec<u8> {
    if is_gz(path) {
        crate::gzip::gzip(text.as_bytes())
    } else {
        text.into_bytes()
    }
}

/// A trace or stream file's text. A gzip file is known by its first two bytes,
/// not its name, so a renamed one reads too. A gzip file inflates to at most
/// `max` bytes: a client's path passes `gzip::MAX_INFLATED`, the engine reading
/// back what it wrote passes `usize::MAX`.
pub fn read_text(path: &str, max: usize) -> Result<String, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: cannot read ({})", path, e))?;
    let bytes = if crate::gzip::is_gzip(&bytes) {
        crate::gzip::gunzip(&bytes, max).map_err(|e| format!("{}: {}", path, e))?
    } else {
        bytes
    };
    String::from_utf8(bytes).map_err(|_| format!("{}: not UTF-8", path))
}

/// A server-managed trace: create a new owner-only file, never following or
/// replacing an existing path. The CLI's `write_trace` above keeps its
/// overwrite semantics.
pub fn write_trace_new(path: &str, net: &Network, demo_fallback: &str, events: &[Value], carried: usize) -> Result<(), String> {
    let text = encoded(path, build(net, demo_fallback, events, carried));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options.open(path).map_err(|e| format!("{}: cannot write ({})", path, e))?;
    file.write_all(&text).map_err(|e| format!("{}: cannot write ({})", path, e))
}

/// The events a trace file on disk holds, parsed back (only for the run's
/// events-vs-trace self-check; the format's own readers do not need this).
pub fn read_events(path: &str, max: usize) -> Result<Vec<Value>, String> {
    let text = read_text(path, max)?;
    let v = crate::json::parse(&text).map_err(|e| format!("{}: not JSON ({})", path, e))?;
    match v.get("events") {
        Some(Value::Arr(items)) => Ok(items.clone()),
        _ => Err(format!("{}: the trace has no events", path)),
    }
}

/// The header's `ids` field of a trace file on disk, read back (only for the
/// run's self-check, so the written header carries the field whole).
pub fn read_ids(path: &str, max: usize) -> Result<Value, String> {
    let text = read_text(path, max)?;
    let v = crate::json::parse(&text).map_err(|e| format!("{}: not JSON ({})", path, e))?;
    match v.get("ids") {
        Some(ids) => Ok(ids.clone()),
        _ => Err(format!("{}: the trace header has no ids", path)),
    }
}

const STREAM_GRACE: Duration = Duration::from_millis(STREAM_GRACE_MS);
/// How soon a pipe with a backlog is tried again: at once after the reader took
/// something, so its speed decides, then ever later while it takes nothing.
const STREAM_RETRY: Duration = Duration::from_micros(100);
const STREAM_RETRY_MAX: Duration = Duration::from_millis(5);
/// The most bytes kept for a pipe that is read more slowly than the run
/// writes; over it the reader is cut off, so a live run never grows without end.
const STREAM_BACKLOG: usize = 64 * 1024 * 1024;

/// The live stream of `run --stream <path>`: a file, or a pipe (SPEC 9.1). A
/// file gets every event as it happens; a pipe needs a reader when the run
/// starts (fail-open: a missing reader is off, with a message on stderr). What
/// a full pipe does not take is kept and written from the exact byte it
/// stopped at, so the reader gets every event whole and in order; a reader
/// that takes nothing for a short grace is cut off for good, with one message.
/// The stream never holds the run up.
#[derive(Clone)]
pub struct Stream(Arc<Mutex<Out>>);

#[cfg(target_vendor = "apple")]
const O_NONBLOCK: i32 = 0x0004;
#[cfg(not(target_vendor = "apple"))]
const O_NONBLOCK: i32 = 0x0800;

#[cfg(unix)]
extern "C" {
    fn fcntl(fd: i32, cmd: i32, ...) -> i32;
}

/// Did the open get a nonblocking pipe? One named as `/dev/fd/N` (a shell's
/// `>(cmd)`, a parent's pipe or socket) was open before the engine ran, and
/// macOS hands back that same open pipe, its flags as they were. Setting the
/// flag after would change the pipe for everyone who holds it.
#[cfg(unix)]
fn nonblocking(file: &File) -> bool {
    const F_GETFL: i32 = 3;
    let flags = unsafe { fcntl(file.as_raw_fd(), F_GETFL) };
    flags >= 0 && flags & O_NONBLOCK != 0
}

/// Whether the stream's pipe is the run's own stdout, its stderr, or both
/// (`2>&1`), under whatever name.
#[derive(Clone, Copy, Default)]
struct Own {
    stdout: bool,
    stderr: bool,
}

impl Own {
    /// What `file` is, and the run's own handle of it.
    #[cfg(unix)]
    fn of(file: &File) -> (Own, Option<File>) {
        use std::os::unix::fs::MetadataExt;
        let id = |f: &File| f.metadata().ok().map(|m| (m.dev(), m.ino())).filter(|id| id.1 != 0);
        let same = |fd: std::io::Result<std::os::fd::OwnedFd>| {
            let own = File::from(fd.ok()?);
            (id(&own).is_some() && id(&own) == id(file)).then_some(own)
        };
        let out = same(std::io::stdout().as_fd().try_clone_to_owned());
        let err = same(std::io::stderr().as_fd().try_clone_to_owned());
        let own = Own {
            stdout: out.is_some(),
            stderr: err.is_some(),
        };
        (own, out.or(err))
    }

    /// Write one line whole: what the run says itself takes the same locks, so
    /// neither is found inside a line of the other.
    fn write_line(self, mut file: &File, line: &[u8]) -> (usize, std::io::Result<()>) {
        let _out = self.stdout.then(|| std::io::stdout().lock());
        let _err = self.stderr.then(|| std::io::stderr().lock());
        let mut done = 0;
        while done < line.len() {
            match file.write(&line[done..]) {
                Ok(0) => return (done, Err(ErrorKind::WriteZero.into())),
                Ok(n) => done += n,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return (done, Err(e)),
            }
        }
        (done, Ok(()))
    }
}

struct Out {
    /// What the messages call it: "the stream", or "the tally stream" (9.2).
    name: &'static str,
    /// The pipe may block its writer, so only the drain thread writes to it,
    /// never holding the lock: a write that is stuck holds up nobody else.
    blocks: bool,
    own: Own,
    /// The cut-off message of a stream on the run's own stderr.
    unsaid: Option<String>,
    /// The thread that says any other cut-off.
    saying: Option<std::thread::JoinHandle<()>>,
    /// None once the stream is cut off or finished; closing it is what tells
    /// a reader the stream ended.
    file: Option<Arc<File>>,
    /// The bytes not yet taken, from the middle of a line if need be.
    pending: VecDeque<u8>,
    /// When the reader last took something, or the backlog began.
    moved: Instant,
    /// A thread is writing the backlog.
    draining: bool,
    /// A `.gz` stream: the events go out compressed, each one decodable the
    /// moment it is written (gzip.rs).
    gz: Option<crate::gzip::Gz>,
}

impl Out {
    /// Write what the pipe takes now, and cut off a reader that has taken
    /// nothing for the grace. Says how long to wait before the next try.
    fn flush(&mut self, waited: Duration) -> Duration {
        let mut wait = (waited * 2).min(STREAM_RETRY_MAX);
        while !self.pending.is_empty() {
            if self.blocks {
                self.cut_off_if_stalled();
                break;
            }
            let Some(file) = &self.file else { break };
            match file.as_ref().write(self.pending.as_slices().0) {
                Ok(0) => self.fail(&ErrorKind::WriteZero.into()),
                Ok(n) => {
                    self.pending.drain(..n);
                    self.moved = Instant::now();
                    wait = STREAM_RETRY;
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    self.cut_off_if_stalled();
                    break;
                }
                Err(e) => self.fail(&e),
            }
        }
        wait
    }

    fn cut_off_if_stalled(&mut self) {
        if self.moved.elapsed() > STREAM_GRACE {
            self.cut_off(&format!("{}'s reader took nothing for {} ms", self.name, STREAM_GRACE_MS));
        }
    }

    /// A write failed: the stream's failure, never the run's (9.1). What it
    /// holds is not the whole of the trace, so that is said, unless it was the
    /// reader that closed its end: that one knows.
    fn fail(&mut self, e: &std::io::Error) {
        match e.kind() {
            ErrorKind::BrokenPipe | ErrorKind::ConnectionReset => self.close(),
            _ => self.cut_off(&format!("{} cannot be written ({})", self.name, e)),
        }
    }

    fn cut_off(&mut self, why: &str) {
        self.close();
        let line = format!("{}; it is cut off (the run is unaffected)", why);
        if self.own.stderr {
            // Its reader may be the one that stopped: saying so now would wait for it.
            self.unsaid = Some(line);
        } else {
            // A stderr that is full and unread holds up this thread, never the
            // engine, which is what writes the events.
            // Best effort: the line is only a note, and with no thread to be had
            // the stream is closed all the same, the run unaffected.
            self.saying = std::thread::Builder::new().spawn(move || crate::host::say(&line)).ok();
        }
    }

    fn close(&mut self) {
        self.file = None;
        self.pending = VecDeque::new();
    }
}

impl Stream {
    pub fn open(path: &str) -> Result<Stream, String> {
        Stream::open_gz_as(path, "the stream")
    }

    /// `open`, its messages calling the stream `name` (the inspection's own).
    pub fn open_gz_as(path: &str, name: &'static str) -> Result<Stream, String> {
        let stream = Stream::open_as(path, name)?;
        if is_gz(path) {
            stream.out().gz = Some(crate::gzip::Gz::new());
        }
        Ok(stream)
    }

    /// A stream whose messages call it `name` (the tallies' own, 9.2).
    pub fn open_as(path: &str, name: &'static str) -> Result<Stream, String> {
        #[cfg(unix)]
        use std::os::unix::fs::FileTypeExt;
        let meta = std::fs::metadata(path);
        let kind = meta.map(|m| m.file_type());
        #[cfg(unix)]
        let is_pipe = kind.is_ok_and(|k| k.is_fifo() || k.is_socket());
        // Off unix (the page host's WebAssembly build) a stream is a plain file.
        #[cfg(not(unix))]
        let is_pipe = {
            let _ = kind;
            false
        };
        let (mut blocks, mut own) = (false, Own::default());
        #[cfg(not(unix))]
        let file = {
            let _ = (&mut blocks, &mut own, is_pipe);
            std::fs::OpenOptions::new()
                .create(true)
                .truncate(true)
                .write(true)
                .open(path)
                .map_err(|e| format!("{}: cannot write ({})", path, e))?
        };
        #[cfg(unix)]
        let file = if is_pipe {
            // A pipe with a reader when the run starts succeeds; without one
            // the stream is off (fail-open, 9.1), with its message.
            const O_WRONLY: i32 = 1;
            const ENXIO: i32 = 6;
            let file = std::fs::OpenOptions::new()
                .custom_flags(O_WRONLY | O_NONBLOCK)
                .write(true)
                .open(path)
                .map_err(|e| match e.raw_os_error() {
                    Some(ENXIO) => format!("{name} pipe {path} has no reader; {name} is off (9.1)"),
                    _ => format!("{path}: cannot write ({e}); {name} is off (9.1)"),
                })?;
            let handle;
            (own, handle) = Own::of(&file);
            blocks = handle.is_some() || !nonblocking(&file);
            handle.unwrap_or(file)
        } else {
            std::fs::OpenOptions::new()
                .create(true)
                .truncate(true)
                .write(true)
                .open(path)
                .map_err(|e| format!("{}: cannot write ({})", path, e))?
        };
        Ok(Stream(Arc::new(Mutex::new(Out {
            name,
            blocks,
            own,
            unsaid: None,
            saying: None,
            file: Some(Arc::new(file)),
            pending: VecDeque::new(),
            moved: Instant::now(),
            draining: false,
            gz: None,
        }))))
    }

    fn out(&self) -> MutexGuard<'_, Out> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn emit(&self, ev: &Value) {
        let mut out = self.out();
        if out.file.is_none() {
            return;
        }
        if out.pending.is_empty() {
            out.moved = Instant::now();
        }
        let mut line = write(ev).into_bytes();
        line.push(b'\n');
        match out.gz.take() {
            Some(mut gz) => {
                let bytes = gz.write(&line, true);
                out.pending.extend(bytes);
                out.gz = Some(gz);
            }
            None => out.pending.extend(line),
        }
        out.flush(STREAM_RETRY);
        if out.pending.len() > STREAM_BACKLOG {
            let why = format!("{}'s reader fell more than {} MiB behind", out.name, STREAM_BACKLOG >> 20);
            out.cut_off(&why);
        }
        // The rest is written as the reader takes it, not at the next event:
        // a quiet run would leave its reader in the middle of a line.
        if !out.pending.is_empty() && !out.draining {
            let (stream, blocks) = (self.clone(), out.blocks);
            // With no thread to be had, the next event or the end writes it.
            out.draining = std::thread::Builder::new()
                .spawn(move || if blocks { stream.drain_blocking() } else { stream.drain() })
                .is_ok();
        }
    }

    /// The drain of a pipe that may block: one line a write, the lock let go
    /// while it is written. Cut off meanwhile, a stuck write ends with the
    /// process, or when its reader goes.
    fn drain_blocking(&self) {
        loop {
            let (file, own, line) = {
                let mut out = self.out();
                let Some(file) = out.file.clone().filter(|_| !out.pending.is_empty()) else {
                    out.draining = false;
                    return;
                };
                let end = out.pending.iter().position(|b| *b == b'\n').map_or(out.pending.len(), |i| i + 1);
                (file, out.own, out.pending.range(..end).copied().collect::<Vec<u8>>())
            };
            let (done, wrote) = own.write_line(&file, &line);
            let mut out = self.out();
            if out.file.is_none() {
                continue;
            }
            if done > 0 {
                out.pending.drain(..done);
                out.moved = Instant::now();
            }
            match wrote {
                Ok(()) => {}
                // Someone else who holds the pipe made it nonblocking.
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    out.cut_off_if_stalled();
                    drop(out);
                    std::thread::sleep(STREAM_RETRY_MAX);
                }
                Err(e) => out.fail(&e),
            }
        }
    }

    fn drain(&self) {
        let mut wait = STREAM_RETRY;
        loop {
            std::thread::sleep(wait);
            let mut out = self.out();
            wait = out.flush(wait);
            if out.pending.is_empty() {
                out.draining = false;
                return;
            }
        }
    }

    /// The run is over, its trace and results written: give the reader the
    /// grace to take the rest, then close the stream (9.1). Returns the message
    /// still to say, once nothing is left that its wait could hold up.
    pub fn finish(&self) -> Option<String> {
        let unsaid = self.write_rest();
        // One being said gets the grace too, so the exit does not lose it.
        let began = Instant::now();
        while self.out().saying.as_ref().is_some_and(|t| !t.is_finished()) && began.elapsed() < STREAM_GRACE {
            std::thread::sleep(STREAM_RETRY);
        }
        unsaid
    }

    fn write_rest(&self) -> Option<String> {
        let began = Instant::now();
        let mut wait = STREAM_RETRY;
        {
            // A `.gz` stream ends with its last block and the checksum.
            let mut out = self.out();
            // Only while there is a reader: a stream cut off or closed has no
            // file, and bytes queued for it would wait out the grace.
            if let Some(mut gz) = out.gz.take().filter(|_| out.file.is_some()) {
                out.pending.extend(gz.finish());
            }
        }
        loop {
            let mut out = self.out();
            wait = out.flush(wait);
            if out.pending.is_empty() {
                out.close();
                return out.unsaid.take();
            }
            if began.elapsed() > STREAM_GRACE {
                let why = format!("{}'s reader had not taken the rest {} ms after the run", out.name, STREAM_GRACE_MS);
                out.cut_off(&why);
                return out.unsaid.take();
            }
            drop(out);
            std::thread::sleep(wait);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    /// The header says how many places a carried ground gave the run, and
    /// says nothing when there was none (SPEC 4.5.1, TRACE.md).
    #[test]
    fn the_header_carries_the_number_of_carried_places() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../spec/fixtures/journal/a-carried-entry-ages-from-before-the-start/network.json"
        );
        let net = crate::net::load(path, false).expect("the network loads");
        let header = |carried| crate::json::parse(&build(&net, "x", &[], carried)).expect("a trace is JSON");
        assert_eq!(header(3).get("carried"), Some(&Value::Int(3)));
        assert!(!header(0).has("carried"));
    }

    /// A stream on a pipe whose reader has it open, with `events` of 2 KB
    /// emitted and none read; and the text the reader is owed.
    fn backlogged(name: &str, events: usize) -> (Stream, File, String) {
        let path = std::env::temp_dir().join(format!("neuron-stream-{}-{}.fifo", name, std::process::id()));
        let _ = std::fs::remove_file(&path);
        let made = std::process::Command::new("mkfifo").arg(&path).status().expect("mkfifo runs");
        assert!(made.success());
        // Opened for both, so the open does not wait for a writer.
        let reader = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .expect("the reader opens");
        let stream = Stream::open(&path.to_string_lossy()).expect("the pipe has a reader");
        let _ = std::fs::remove_file(&path);
        let event = Obj::new().str("pad", "x".repeat(2000)).build();
        for _ in 0..events {
            stream.emit(&event);
        }
        assert!(!stream.out().pending.is_empty(), "the pipe took everything");
        (stream, reader, format!("{}\n", write(&event)).repeat(events))
    }

    /// Reads `len` bytes on a thread of its own, as fast as they come.
    fn read(mut reader: File, len: usize) -> std::sync::mpsc::Receiver<Vec<u8>> {
        let (done, got) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut buf = vec![0; len];
            if reader.read_exact(&mut buf).is_ok() {
                let _ = done.send(buf);
            }
        });
        got
    }

    #[test]
    fn a_backlog_reaches_its_reader_without_another_event() {
        let (_stream, reader, want) = backlogged("quiet", 200);
        let got = read(reader, want.len());
        let got = got.recv_timeout(Duration::from_secs(10)).expect("the backlog is written");
        assert!(got == want.as_bytes(), "the lines differ");
    }

    /// The reader's speed decides, not how often the pipe is tried again.
    #[test]
    fn a_large_backlog_reaches_a_fast_reader_when_the_run_ends() {
        let (stream, reader, want) = backlogged("large", 3000);
        let got = read(reader, want.len());
        stream.finish();
        let got = got
            .recv_timeout(Duration::from_secs(2))
            .expect("a reader that keeps up is not cut off");
        assert!(got == want.as_bytes(), "the lines differ");
    }

    /// A `.gz` stream whose reader closed early ends as fast as a plain one, with nothing said:
    /// there is no trailer to queue for a pipe nobody reads.
    #[test]
    fn a_gz_stream_whose_reader_left_ends_at_once() {
        for name in ["plain.fifo", "gz.fifo.gz"] {
            let path = std::env::temp_dir().join(format!("neuron-stream-left-{}-{}", std::process::id(), name));
            let _ = std::fs::remove_file(&path);
            assert!(std::process::Command::new("mkfifo")
                .arg(&path)
                .status()
                .expect("mkfifo runs")
                .success());
            let mut reader = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&path)
                .expect("the reader opens");
            let stream = Stream::open(&path.to_string_lossy()).expect("the pipe has a reader");
            let event = Obj::new().str("pad", "x".repeat(200)).build();
            for _ in 0..20 {
                stream.emit(&event);
            }
            let mut got = [0u8; 50];
            reader.read_exact(&mut got).expect("some bytes");
            drop(reader);
            for _ in 0..20 {
                stream.emit(&event);
            }
            let began = Instant::now();
            let unsaid = stream.finish();
            let _ = std::fs::remove_file(&path);
            assert!(
                began.elapsed() < Duration::from_millis(500),
                "{name}: finish took {:?}",
                began.elapsed()
            );
            assert_eq!(unsaid, None, "{name}");
        }
    }

    /// The limit on inflating is the caller's: a client's path is held to it, and
    /// the engine's own read-back of its file (`run`'s self-check) passes none.
    #[test]
    fn the_inflate_limit_is_the_callers() {
        let path = std::env::temp_dir().join(format!("neuron-limit-{}.json.gz", std::process::id()));
        let events = r#"{"events":[{"type":"signal"}],"pad":""#.to_string() + &"x".repeat(5000) + r#""}"#;
        std::fs::write(&path, crate::gzip::gzip(events.as_bytes())).expect("written");
        let p = path.to_string_lossy();
        let why = read_text(&p, 1000).expect_err("over a client's limit");
        assert!(why.contains("1000"), "{why}");
        assert!(read_text(&p, crate::gzip::MAX_INFLATED).is_ok());
        assert_eq!(read_events(&p, usize::MAX).expect("no limit").len(), 1);
        assert!(read_ids(&p, usize::MAX).is_err(), "no ids here, but not a limit error");
        let _ = std::fs::remove_file(&path);
    }
}
