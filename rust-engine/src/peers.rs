// The peers (decision 0013, docs/P2P.md P0): a run's peers file names the
// machines that execute some of its neurons, and this module carries one level
// P0 is the seam, not the protocol: the call is executed
// on the peer by the same `host` code a local call uses, and its outcome comes
// back as one `Ev::L0Done`, stamped by the engine when it reads the queue. The
// engine's decisions, its clock, its trace and its budgets stay where they
// were; only where a program runs moves.
//
// `peer --network <file>` is the other mode: the peer is *one neuron* whose
// inside is a whole network file. A call's payload is injected at the file's
// `entry` and the file's `exit` answers, so an outer network can place a
// `network` neuron on a peer and compose with it exactly as with a composed
// neuron run locally. The file is instance 0 of the per-call engine, so its own
// `--peers` placement works with plain neuron ids: a graph hosted by a peer can
// itself be spread over peers, and from outside it is still one neuron.
//
// The wire is newline-delimited JSON over TCP: a `hello` (the peer's name and
// the run's token), then `call` / `done` pairs. `v` 1 carries one call at a
// time per connection. `v` 2 (decision 0030, step 4) carries many: calls
// tagged with their id, answered in any order, `cancel` a message on the same
// connection, the worker's `maxInflight` in its hello answer, and a forward to
// many neurons on one peer as one `calls` line. The driver offers 2 and
// speaks 1 to a peer that answers only 1. The outcome is classified on the peer — one tagged object per
// `host::L0Out` variant — so the engine applies the same rules to it as to a
// local program's, down to the stderr head a failure carries.
//
// A std-only crate has no TLS: the token is a shared secret compared in constant
// time, and the wire is for a network the deployer already trusts (docs/P2P.md,
// security posture; a MAC per line is P1). A peer executes exactly what its
// driver's call names — that is what being a worker means — so the token gates
// a trusted network, not untrusted code. Cancellation is a `cancel` message
// naming the call (version 2, on the shared connection) or the socket's shutdown
// (version 1, as the http client's is); a peer that stops answering fails its
// call at the call's timeout, never retried.
use crate::engine::{Engine, GraphOut, HostedCall, HostedReq};
use crate::host::{self, L0Out};
use crate::json::{self, Obj, Value};
use crate::machines::{Machine, Made};
use crate::net::{Kind, May, NetFiles, Network};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// A wire line's cap: a classified outcome can carry a whole 1 MiB answer plus
/// its JSON; 8 MiB is far past anything 3.1 permits, and a line over it fails
/// the call the way an over-long output does.
pub const WIRE_CAP: usize = 8 * 1024 * 1024;
/// A `hello`'s cap: a name and a token.
const HELLO_CAP: usize = 8 * 1024;
/// How long a peer gets to open and answer the handshake.
const CONNECT_MS: u64 = 5_000;
/// The same for a peer reached through a command.
const THROUGH_MS: u64 = 30_000;
/// The window a cancel line has to be delivered before the socket is aborted
/// (finding 9, 0014): wide enough for a reading peer, short enough that a
/// stuck one does not hold the run.
const CANCEL_WRITE_MS: u64 = 500;
/// The worker's backstop past a call's own timeout: the engine's timeout owns
/// the call, and a worker that kept a program alive past it would leave work
/// nobody can report. P1's `cancel` makes this backstop rarely reached.
const BACKSTOP_MS: u64 = 5_000;

/// The longest call a worker runs, which it says in its hello as `longest`
/// (decision 0042): the longest a network file may ask for.
const LONGEST_MS: u64 = crate::net::WEEK_MS;
/// What a worker that says no `longest` holds a call to: it cuts a longer
/// `timeout` down to this without a word, and kills the call.
const LONGEST_UNSAID_MS: u64 = 3_600_000;

/// Why a call cannot go to a peer that would cut it short, if it cannot.
fn too_long(reply: &Value, req: &CallReq) -> Option<String> {
    let longest = reply.get("longest").and_then(Value::as_u64).unwrap_or(LONGEST_UNSAID_MS);
    (req.timeout > longest).then(|| {
        format!(
            "it runs a call for at most {} ms, and '{}' may take {} ms: update the peer's engine or lower the timeout",
            longest, req.node, req.timeout
        )
    })
}

/// Why a call that may say what it used cannot go to this peer, if it cannot:
/// an engine from before decision 0047 gives the program no descriptor 3, and
/// one that writes there would fail (SPEC 3.1).
fn deaf(reply: &Value, req: &CallReq) -> Option<String> {
    let hears = reply.get("claims").and_then(Value::as_bool) == Some(true);
    (req.claims && !hears).then(|| {
        format!(
            "its engine does not know `claims`, and '{}' may say what it used: update the peer's engine",
            req.node
        )
    })
}

/// Why a call or a start of a confined run cannot go to this peer, if it
/// cannot: every connection's own hello is looked at, for a peer may have been
/// started again, without `--confine`, since the run asked it (SPEC 2.9).
fn unheld(reply: &Value, confined: bool, node: &str) -> Option<String> {
    let confines = reply.get("confines").and_then(Value::as_bool) == Some(true);
    (confined && !confines).then(|| format!("it does not confine what it runs (`peer --confine`), and '{node}' is in a confined run"))
}

/// The machine's confine file, of a worker started with `--confine`: every
/// program it starts is held to the `may` its call or start carries, and to
/// the baseline alone when that carries none (decision 0047). One per process.
static CONFINE: std::sync::OnceLock<crate::confine::Confine> = std::sync::OnceLock::new();

/// A `may` as the wire carries it, and back. What is not a string grants
/// nothing.
fn may_value(may: &May) -> Value {
    let list = |name: &str| Value::Arr(may.member(name).iter().map(|e| Value::Str(e.clone())).collect());
    Value::Obj(crate::net::MAY_MEMBERS.iter().map(|m| (m.to_string(), list(m))).collect())
}

fn may_of(told: &Value) -> May {
    let list = |name: &str| {
        let entries = told.get("may").and_then(|m| m.get(name)).and_then(Value::as_arr).unwrap_or(&[]);
        entries.iter().filter_map(|e| e.as_str().map(str::to_string)).collect()
    };
    May {
        connect: list("connect"),
        listen: list("listen"),
        read: list("read"),
        write: list("write"),
    }
}

/// What a worker starts for a call or a serve start `told`.
fn held_here(told: &Value, argv: Vec<String>, cwd: Option<&Path>) -> Result<crate::confine::Held, String> {
    let Some(confine) = CONFINE.get() else {
        return Ok(crate::confine::Held::free(argv));
    };
    let node = told.get("node").and_then(Value::as_str).unwrap_or("a call");
    confine.wrap(node, &argv, cwd.unwrap_or(Path::new(".")), Some(&may_of(told)))
}

/// The answer to `holds`: whether this worker can hold every program the run
/// means to start here, and the first it cannot.
fn holds_here(asked: &Value) -> Value {
    let answer = |ok: bool| Obj::new().str("type", "holds").set("ok", Value::Bool(ok));
    let Some(confine) = CONFINE.get() else {
        return answer(false).str("error", "it does not confine what it runs").build();
    };
    for p in asked.get("programs").and_then(Value::as_arr).unwrap_or(&[]) {
        let text = |name: &str| p.get(name).and_then(Value::as_str).unwrap_or("");
        let cwd = cwd_here(p.get("cwd")).unwrap_or_default();
        if let Err(why) = confine.can_hold(text("node"), text("program"), &cwd, Some(&may_of(p))) {
            return answer(false).str("error", why).build();
        }
    }
    answer(true).build()
}

/// A program a confined run means to start on a peer.
#[derive(Clone, PartialEq)]
pub struct Meant {
    pub node: String,
    pub program: String,
    pub cwd: Option<PathBuf>,
    pub may: May,
}

/// The most targets one `calls` (or `signals`) line carries; a forward to more
/// neurons on one peer crosses as several lines.
const MULTICAST_MAX: usize = 1024;

/// One peer: a name the peers file uses, and how it is reached.
#[derive(Debug, Clone)]
pub struct Peer {
    pub name: String,
    pub way: Way,
}

#[derive(Debug, Clone)]
pub enum Way {
    /// Where it listens, and the run's shared secret.
    Address { host: String, port: u16, token: String },
    /// A command whose input and output are the connection, started in the
    /// peers file's folder (decision 0052).
    Through {
        argv: Vec<String>,
        dir: PathBuf,
        /// How the machine behind it is started and stopped for a run.
        machine: Option<Machine>,
        /// That machine, once this run has started it.
        made: Option<Arc<Made>>,
    },
}

impl Peer {
    /// How long it may take to open a connection and answer the hello. A
    /// command may have to log in somewhere first.
    fn window(&self) -> u64 {
        match self.way {
            Way::Address { .. } => CONNECT_MS,
            Way::Through { .. } => THROUGH_MS,
        }
    }
}

/// One range key of the placement: copies `from` to `to` of the counted entry
/// at path `stem`, on peer `peer`.
pub struct PlaceRange {
    pub stem: String,
    pub from: u64,
    pub to: u64,
    pub peer: usize,
}

/// `d-12` as (`d`, 12): a copy's path as its entry's path and number.
fn split_copy(path: &str) -> Option<(&str, u64)> {
    let (stem, n) = path.rsplit_once('-')?;
    // No leading zero: a copy's number is written as `copy_id` writes it.
    if n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) || (n.len() > 1 && n.starts_with('0')) {
        return None;
    }
    Some((stem, n.parse().ok()?))
}

/// The peers file, loaded: the machines, who runs which neuron, and this run's
/// own name on the wire. `live` is the driver side's table of calls in flight,
/// by the engine's level 0 index, so a cut can reach them.
pub struct Peers {
    /// The file it was read from.
    file: PathBuf,
    /// This run's own name on the wire (`self` in the file, default `driver`).
    pub local: String,
    pub list: Vec<Peer>,
    /// Node path (or counted entry's path) -> index into `list`.
    pub placement: HashMap<String, usize>,
    /// Range keys (`d-0..d-249`, inclusive): the counted entry's path, the
    /// first and last copy, and the peer.
    pub ranges: Vec<PlaceRange>,
    live: HashMap<usize, Call>,
    /// The run's hosted serves, by the engine's (node, process generation):
    /// one connection per generation (decision 0013, P1). Nothing of the
    /// engine's ids crosses the wire — the connection is the serve's identity.
    serves: HashMap<(usize, usize), ServeConn>,
    /// One link per peer that has had a call (decision 0030, step 4): the
    /// thread that holds the run's one connection to it for calls.
    links: HashMap<usize, Sender<LinkMsg>>,
    /// What the engine has started since the last `flush`, by peer, in the
    /// order it started: sent together, so a forward to many neurons on one
    /// peer crosses once.
    pending: HashMap<usize, Vec<LinkCall>>,
    /// The same for the lines a hosted serve is owed.
    serve_pending: HashMap<(usize, usize), Vec<Out>>,
}

/// One call in flight: the socket a v1 cancel shuts down, and whether the
/// thread already reported (a late cancel must not be counted as a kill).
struct Call {
    peer: usize,
    sock: Arc<Mutex<Option<TcpStream>>>,
    cancelled: Arc<AtomicBool>,
    done: Arc<AtomicBool>,
}

impl Call {
    fn handle(&self) -> Call {
        Call {
            peer: self.peer,
            sock: self.sock.clone(),
            cancelled: self.cancelled.clone(),
            done: self.done.clone(),
        }
    }
}

/// Where a placed `run` or `serve` starts, as the peer is told: the path from
/// the directory of the network's file to the neuron's own working directory
/// (2.4), which the peer takes from the directory it was started in, so the
/// same tree of files may lie anywhere on either machine. `None` is that
/// directory itself. Only a `cwd` that is written absolute is sent so: the
/// driver's paths mean nothing over there.
pub fn cwd_on_a_peer(n: &crate::net::Node, declared_in: &Path, root: &Path) -> Option<PathBuf> {
    if !matches!(n.kind, crate::net::Kind::Run(_) | crate::net::Kind::Serve(_)) {
        return None;
    }
    let cwd = Path::new(n.opts.cwd.as_deref().unwrap_or("."));
    if n.cwd_absolute {
        return Some(cwd.to_path_buf());
    }
    let cwd = crate::net::normalized_path(&declared_in.join(cwd));
    let root = crate::net::normalized_path(root);
    let shared = cwd.components().zip(root.components()).take_while(|(a, b)| a == b).count();
    let up = root.components().skip(shared).map(|_| std::path::Component::ParentDir);
    let way: PathBuf = up.chain(cwd.components().skip(shared)).collect();
    Some(way).filter(|w| !w.as_os_str().is_empty())
}

/// The worker's side of it: the directory a program starts in, whole.
/// (A worker whose own directory was deleted has none to follow a way from:
/// the way is left as it was told, and the start fails by that name.)
fn cwd_here(told: Option<&Value>) -> Option<PathBuf> {
    let here = std::env::current_dir().ok();
    match told.and_then(Value::as_str) {
        Some(way) => Some(here.unwrap_or_default().join(way)),
        None => here,
    }
}

/// What one dispatch carries: the level 0 call as the local host would run it.
pub struct CallReq {
    /// The neuron's id, for the peer's own logs.
    pub node: String,
    pub argv: Vec<String>,
    pub cwd: Option<std::path::PathBuf>,
    pub env: Vec<String>,
    /// The one JSON value the engine writes to a program's stdin (or the
    /// payload a hosted graph is injected with).
    pub input: String,
    pub timeout: u64,
    /// What the driver expects the peer to be: `false` a program worker,
    /// `true` a peer that is one neuron. The handshake must agree.
    pub graph: bool,
    /// The program may say what it used (SPEC 10.4).
    pub claims: bool,
    /// What the program may touch, for a peer that confines.
    pub may: Option<May>,
    /// The run is confined: a peer that is not gets no call.
    pub confined: bool,
}

/// What one serve start carries (decision 0013, P1): the program's argv as
/// the engine read it from the file, the `hello` line the engine would have
/// written itself, and where the process runs. The node's timeout rides
/// along: the engine arms its own start deadline, and the wire's reads wait
/// past it only so the peer's own word can arrive in time for a restart to
/// be scheduled.
pub struct ServeReq {
    /// The neuron's id, for the peer's own logs.
    pub node: String,
    /// The `hello` line of 3.2.
    pub hello: String,
    pub argv: Vec<String>,
    pub cwd: Option<std::path::PathBuf>,
    pub env: Vec<String>,
    pub timeout: u64,
    /// Not the run's first start of it: the engine tries again by itself, so
    /// a peer that says nothing is given up soon.
    pub again: bool,
    /// As a call's.
    pub may: Option<May>,
    pub confined: bool,
}

/// One hosted serve (decision 0013, P1): the connection the driver keeps for
/// the process's life, the lines the engine still wants written — a queue, so
/// no decision thread ever waits on the socket (finding 9's shape, hosted for
/// a serve) — and the stderr head the peer's `down` message carried (a
/// crash's message, 6.1).
struct ServeConn {
    sock: Arc<Mutex<Option<TcpStream>>>,
    tx: Sender<Vec<Out>>,
    /// The peer speaks wire version 2: a run of signals with one payload
    /// crosses as one `signals` line.
    multi: Arc<AtomicBool>,
    stderr: Arc<Mutex<String>>,
    /// The peer has answered the serve start.
    taken: Arc<AtomicBool>,
    /// The engine gave this process up; set under the lock of `sock`.
    gone: Arc<AtomicBool>,
}

/// What the engine owes a hosted serve's stdin: a line as it wrote it, or a
/// signal (3.2) in parts, so the signals of one forward can cross together
/// (decision 0030, step 4).
pub enum Out {
    Line(String),
    Signal(Sig),
}

/// A signal line in parts: the call's `re`, the shared process's entry
/// (2.10) and its arguments, and every other field of the line as one JSON
/// object, written once for all the entries of a forward.
pub struct Sig {
    pub re: u64,
    pub entry: Option<String>,
    pub args: Option<Value>,
    pub common: Arc<str>,
}

/// The line a signal is, as the program reads it: `type`, `re`, the common
/// fields, then `as` and `args`. `None` for a `common` that is not an object.
pub fn signal_line(re: u64, entry: Option<&str>, args: Option<&Value>, common: &str) -> Option<String> {
    let inner = common.strip_prefix('{')?.strip_suffix('}')?;
    let mut line = format!("{{\"type\":\"signal\",\"re\":{}", re);
    if !inner.is_empty() {
        line.push(',');
        line.push_str(inner);
    }
    if let Some(entry) = entry {
        line.push_str(",\"as\":");
        line.push_str(&json::write(&Value::Str(entry.to_string())));
    }
    if let Some(args) = args {
        line.push_str(",\"args\":");
        line.push_str(&json::write(args));
    }
    line.push('}');
    Some(line)
}

/// A peer that is one neuron (decision 0013): a network file behind one
/// composed boundary (finding 3, 0014). The file plants ONCE — it is the
/// boundary's inside, of the engine the worker keeps for its life — and its
/// own `--peers` placement rides the boundary's path, so a graph hosted by a
/// peer can itself be spread over peers, and from outside it is still one
/// neuron.
pub struct Graph {
    net: Network,
    files: NetFiles,
    base: PathBuf,
    /// The graph's own peers file, when the worker was given one.
    peers: Option<String>,
}

impl Graph {
    /// Load the file a worker hosts: an `entry` and an `exit` to be called
    /// through (2.6), a `source` to be fed at, or both; a `ground` is the worker's own
    /// (decision 0035; the driver's copy of the file still declares none, 4.5).
    pub fn open(file: &str, peers: Option<&str>) -> Result<Graph, String> {
        let path = std::path::Path::new(file);
        let abs = if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir()
                .map_err(|e| format!("{}: the working directory is unreadable ({})", file, e))?
                .join(path)
        };
        // A peers file that will not load is refused at the plant (below), so
        // here it only means no placement is known.
        let (placement, peers_error) = match peers.map(Peers::load) {
            Some(Ok(p)) => (Some(p), None),
            Some(Err(e)) => (None, Some(e)),
            None => (None, None),
        };
        let (net, files) = crate::runner::load_network_tree_placed(&abs, placement.as_ref()).map_err(|e| {
            let said = format!("{}: {}", file, e.join("; "));
            match &peers_error {
                Some(why) => format!("{said} (the peers file did not load either, so no node was taken as placed: {why})"),
                None => said,
            }
        })?;
        // Called, fed, or both (decision 0020, S4c): `entry` and `exit` are
        // what a call needs (2.6), a `source` is what an injection needs.
        let fed = net.nodes.iter().any(|n| matches!(n.kind, Kind::Source));
        if net.entry.is_some() != net.exit.is_some() {
            return Err(format!(
                "{}: declares only one of `entry` and `exit`; a call enters at one and is answered from the other (2.6)",
                file
            ));
        }
        if net.entry.is_none() && !fed {
            return Err(format!(
                "{}: has no `entry` and `exit` to be called through and no `source` to be fed at, so nothing can reach it",
                file
            ));
        }
        let base = abs.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| PathBuf::from("."));
        Ok(Graph {
            net,
            files,
            base,
            peers: peers.map(|s| s.to_string()),
        })
    }
}

/// The one engine of a hosted graph's instance, for the whole peer process
/// (finding 3, 0014). The file plants once — instance 0 is one composed
/// boundary whose inside is the file — and every call enters that boundary:
/// 2.6's per-call rules run through the engine's own composed machinery (the
/// first reply of `exit` is the call's answer, the rest of the inside is cut;
/// an inside with nothing left is quiet; an inner failure is `inner`), and
/// the serve programs and their state persist across the instance's calls.
///
/// The engine lives on a thread of its own and runs the run's loop, fed from
/// outside (decision 0020, S4c): a connection hands it a call and waits for
/// that call's outcome, and calls from different connections overlap as
/// traces do in a run. This is the handle a connection holds.
#[derive(Clone)]
struct Hosted {
    reqs: std::sync::mpsc::Sender<HostedReq>,
    /// Ends the engine's wait so it looks: after a call is sent, and when a
    /// cancel is in or a connection is gone. `None` when the plant refused
    /// (nothing waits on a host then). Shared, and replaced when the graph is
    /// planted again after a panic (`--replant`).
    post: std::sync::Arc<std::sync::Mutex<Option<host::Post>>>,
    /// The file's name, for the worker's stderr cause (sealing keeps the
    /// inside out of anything the wire reports).
    net_name: String,
}

/// What a worker does when the engine of the graph it hosts panics (#88).
/// Its programs end either way (#85), and the calls it held fail.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum OnPanic {
    /// The worker ends, non-zero, for its supervisor to start again: a fresh
    /// process is the only state known to be good. The default.
    End,
    /// `--replant`: the graph is planted again in this process, a new
    /// instance (its serve programs start again with the next call), and the
    /// requests still queued go to it.
    Replant,
}

/// A request to panic, in a test's call: what the worker does after (#88).
#[cfg(test)]
pub const PANIC_FOR_A_TEST: &str = "panic-for-a-test";

/// One engine of the instance, its calls served until the worker's requests
/// end (`Ok`) or it panics (`Err`). Unwinding drops the engine, which ends
/// its programs, and the calls it held, whose callers then read that the
/// engine is gone.
fn serve_until_done(mut eng: Engine, taken: &std::sync::mpsc::Receiver<HostedReq>) -> std::thread::Result<()> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        eng.serve_calls(taken, BACKSTOP_MS);
        // The worker's ending any other way than a signal (which has the
        // host's teardown): what the instance kept running stops.
        eng.kill_leftovers();
    }))
}

impl Hosted {
    /// The instance, from the file the worker hosts. The engine is planted
    /// here and nothing runs yet: the serve programs start with the first
    /// call, and a file this route cannot host is an `inner` refusal of
    /// every call.
    fn boot(
        g: Graph,
        stream: Option<crate::run::StreamSink>,
        at_once: Option<u64>,
        journal: Option<crate::journal::Journal>,
        on_panic: OnPanic,
        name: &str,
    ) -> Hosted {
        let net_name = g.net.name.clone();
        let journal_given = journal.is_some();
        // One stream for every engine the instance has (`--replant`).
        let stream = stream.map(|s| std::sync::Arc::new(std::sync::Mutex::new(s)));
        let plant = move || -> Result<Engine, String> {
            // A peers file that will not load is the instance's refusal from
            // the first call. The placement's keys are the file's own node
            // paths: the file is this engine's outer network.
            let out = match &g.peers {
                None => None,
                Some(file) => {
                    let peers = Peers::load(file).map_err(|e| format!("the graph's peers: {}", e))?;
                    peers
                        .starts_nothing()
                        .map_err(|e| format!("the graph's peers: {e}, and a worker starts none"))?;
                    Some(peers)
                }
            };
            let mut eng = Engine::new_real(Vec::new(), 10_000);
            // A person answers at a desk on their own machine; a worker's
            // surface has none (3.4), so a graph with a human neuron is
            // refused at its plant.
            eng.set_no_desk();
            if let Some(peers) = out {
                eng.set_peers(peers);
            }
            if let Some(sink) = &stream {
                let sink = sink.clone();
                eng.set_stream(Box::new(move |ev: Value| {
                    let mut f = sink.lock().unwrap_or_else(|p| p.into_inner());
                    (*f)(ev)
                }));
            }
            if let Some(n) = at_once {
                eng.set_at_once(n);
            }
            if let Some(confine) = CONFINE.get() {
                eng.set_confine(confine.clone());
            }
            // The journal is read again for each engine, so a replanted graph
            // starts from what the last one wrote (4.5.2).
            if let Some(journal) = &journal {
                eng.use_journal(journal)?;
            }
            match eng.plant_hosted(&g.net, &g.files, Some(&g.base)) {
                Ok(()) => Ok(eng),
                Err(e) => {
                    eng.kill_leftovers();
                    Err(format!("cannot plant: {}", e))
                }
            }
        };
        let (reqs, taken) = std::sync::mpsc::channel::<HostedReq>();
        let mut first = plant();
        // A worker given a journal the graph does not agree with does not start,
        // nor one that says it confines and cannot hold the graph's programs.
        if let (true, Err(why)) = (journal_given || CONFINE.get().is_some(), &first) {
            host::say(&format!("peer {}: cannot host the network: {}", name, why));
            std::process::exit(1);
        }
        let post = std::sync::Arc::new(std::sync::Mutex::new(first.as_mut().ok().map(|eng| eng.post_handle())));
        let posts = post.clone();
        let name = name.to_string();
        let name_for_say = name.clone();
        let spawned = host::spawn_thread("hosted-graph", move || {
            let refused = match first {
                Err(why) => why,
                Ok(mut eng) => loop {
                    if serve_until_done(eng, &taken).is_ok() {
                        return;
                    }
                    if on_panic == OnPanic::End {
                        host::say(&format!(
                            "peer {}: the graph's engine panicked; the worker ends for its supervisor to start again",
                            name
                        ));
                        std::process::exit(1);
                    }
                    host::say(&format!("peer {}: the graph's engine panicked; planting the graph again", name));
                    match plant() {
                        Ok(mut next) => {
                            *posts.lock().unwrap_or_else(|p| p.into_inner()) = Some(next.post_handle());
                            eng = next;
                        }
                        Err(why) => {
                            *posts.lock().unwrap_or_else(|p| p.into_inner()) = None;
                            break why;
                        }
                    }
                },
            };
            for req in taken {
                match req {
                    HostedReq::Call(call) => {
                        let _ = call.reply.send(GraphOut::Failed(Some(refused.clone())));
                    }
                    HostedReq::Inject(_) => host::say(&format!("refused an injection: {}", refused)),
                }
            }
        });
        // At the worker's start, like its other refusals: with no thread for
        // the graph's engine every call would wait for ever, so the worker
        // ends (what it planted with it) and its supervisor sees why.
        if let Err(why) = spawned {
            host::say(&format!("peer {}: cannot host the network: {}", name_for_say, why));
            host::kill_live_groups();
            std::process::exit(1);
        }
        Hosted { reqs, post, net_name }
    }

    /// One injection at a source of the file (SPEC 4.1), taken when the
    /// engine reads it. Nothing comes back: a refused one is a line on the
    /// worker's stderr, as a live producer's is.
    fn inject(&self, input: crate::fixture::Input) {
        if self.reqs.send(HostedReq::Inject(Box::new(input))).is_ok() {
            self.nudge();
        } else {
            host::say("dropped an injection: the graph's engine is gone");
        }
    }

    /// End the engine's wait: there is something for it beside its queue.
    fn nudge(&self) {
        if let Some(post) = &*self.post.lock().unwrap_or_else(|p| p.into_inner()) {
            post.post(host::Ev::Nudge);
        }
    }

    /// One wire call to the instance, and its outcome when the engine has
    /// one. Other connections' calls run meanwhile.
    fn call(&self, payload: Value, timeout_ms: u64, cancelled: Box<dyn Fn() -> bool + Send>) -> GraphOut {
        let (reply, outcome) = std::sync::mpsc::channel();
        let call = HostedCall {
            payload,
            timeout_ms,
            cancelled,
            reply,
        };
        if self.reqs.send(HostedReq::Call(call)).is_err() {
            return GraphOut::Failed(Some("the graph's engine is gone".to_string()));
        }
        self.nudge();
        outcome
            .recv()
            .unwrap_or_else(|_| GraphOut::Failed(Some("the graph's engine is gone".to_string())))
    }
}

const MACHINE_FIELDS: [&str; 3] = ["start", "stop", "atMost"];

/// A list of words that names a command.
fn command_of(v: &Value) -> Option<Vec<String>> {
    let argv: Option<Vec<String>> = v.as_arr()?.iter().map(|w| w.as_str().map(str::to_string)).collect();
    argv.filter(|a| a.first().is_some_and(|c| !c.is_empty()) && !a.iter().any(|w| w.contains('\0')))
}

/// How the machine of a peer is started and stopped, if it is: all three
/// fields, or none.
fn machine_of(p: &Value) -> Result<Option<Machine>, String> {
    if MACHINE_FIELDS.iter().all(|k| p.get(k).is_none()) {
        return Ok(None);
    }
    let command = |k: &str| match p.get(k) {
        None => Err(format!(
            ": a machine that is started needs `start`, `stop` and `atMost`, and it has no `{k}`"
        )),
        Some(v) => command_of(v).ok_or_else(|| format!(": `{k}` is not a command (a list of strings)")),
    };
    let (start, stop) = (command("start")?, command("stop")?);
    let at_most = p.get("atMost").and_then(Value::as_u64);
    let at_most = at_most
        .filter(|n| (1000..=crate::machines::AT_MOST_MAX).contains(n))
        .ok_or(format!(
            ": a machine that is started needs `atMost`, the longest it may run, in milliseconds (1000 to {})",
            crate::machines::AT_MOST_MAX
        ))?;
    Ok(Some(Machine { start, stop, at_most }))
}

impl Peers {
    /// Where the node at `path` runs, `None` for here. The most specific key
    /// wins: the copy's own, then the range holding it, then its entry's
    /// (`copy`: the node is a copy of a counted entry, 2.11).
    pub fn place(&self, path: &str, copy: bool) -> Option<usize> {
        if let Some(&p) = self.placement.get(path) {
            return Some(p);
        }
        let (stem, i) = split_copy(path).filter(|_| copy)?;
        let ranged = self.ranges.iter().find(|r| r.stem == stem && (r.from..=r.to).contains(&i));
        ranged.map(|r| r.peer).or_else(|| self.placement.get(stem).copied())
    }

    /// Whether any key or range of the placement lies under `prefix`, a tree
    /// path ending in `/` (`red/`): a file reached there may be placed
    /// differently from the same file elsewhere (decision 0038).
    pub fn under(&self, prefix: &str) -> bool {
        self.placement.keys().any(|k| k.starts_with(prefix)) || self.ranges.iter().any(|r| r.stem.starts_with(prefix))
    }

    /// Load and validate a peers file: `{version: 0, self?, peers: [{name,
    /// address, token}], placement: {neuron id: peer name}}`, closed. Errors
    /// name the file, as `run` reports them.
    pub fn load(path: &str) -> Result<Peers, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: cannot read ({})", path, e))?;
        let v = json::parse(&text).map_err(|e| format!("{}: is not JSON ({})", path, e))?;
        let bad = |why: String| format!("{}: {}", path, why);
        if !v.is_obj() {
            return Err(bad("is not an object".into()));
        }
        for k in v.keys() {
            if !matches!(k, "version" | "self" | "peers" | "placement") {
                return Err(bad(format!("unknown field '{}'", k)));
            }
        }
        let Some(version) = v.get("version").and_then(Value::as_u64) else {
            return Err(bad("has no `version`".into()));
        };
        if version != 0 {
            return Err(bad(format!("has version {}, and this engine implements 0", version)));
        }
        let local = match v.get("self") {
            None => "driver".to_string(),
            Some(Value::Str(s)) if id_ok(s) => s.clone(),
            Some(_) => return Err(bad("`self` is not a name ([A-Za-z][A-Za-z0-9_-]{0,63})".into())),
        };
        let Some(list) = v.get("peers").and_then(Value::as_arr) else {
            return Err(bad("has no `peers` array".into()));
        };
        if list.is_empty() {
            return Err(bad("names no peer".into()));
        }
        let mut peers: Vec<Peer> = Vec::new();
        for (i, p) in list.iter().enumerate() {
            if !p.is_obj() {
                return Err(bad(format!("peers[{}] is not an object", i)));
            }
            for k in p.keys() {
                if !matches!(k, "name" | "address" | "token" | "through" | "start" | "stop" | "atMost") {
                    return Err(bad(format!("peers[{}]: unknown field '{}'", i, k)));
                }
            }
            let name = p
                .get("name")
                .and_then(Value::as_str)
                .ok_or_else(|| bad(format!("peers[{}] has no `name`", i)))?
                .to_string();
            if !id_ok(&name) {
                return Err(bad(format!("peers[{}]: `name` is not a name ([A-Za-z][A-Za-z0-9_-]{{0,63}})", i)));
            }
            if peers.iter().any(|q| q.name == name) {
                return Err(bad(format!("peers[{}]: the name '{}' appears twice", i, name)));
            }
            if let Some(through) = p.get("through") {
                if p.get("address").is_some() || p.get("token").is_some() {
                    return Err(bad(format!("peers[{}] has a `through`, and then no `address` or `token`", i)));
                }
                let argv =
                    command_of(through).ok_or_else(|| bad(format!("peers[{}]: `through` is not a command (a list of strings)", i)))?;
                let dir = std::env::current_dir().unwrap_or_default();
                let dir = dir.join(Path::new(path).parent().unwrap_or(Path::new("")));
                peers.push(Peer {
                    name,
                    way: Way::Through {
                        argv,
                        dir,
                        machine: machine_of(p).map_err(|e| bad(format!("peers[{i}]{e}")))?,
                        made: None,
                    },
                });
                continue;
            }
            if MACHINE_FIELDS.iter().any(|k| p.get(k).is_some()) {
                return Err(bad(format!(
                    "peers[{i}] has a `start`, `stop` or `atMost`, which goes with a `through`: where a new machine is, nobody knows before"
                )));
            }
            let address = p
                .get("address")
                .and_then(Value::as_str)
                .ok_or_else(|| bad(format!("peers[{}] has no `address` (or `through`)", i)))?;
            let (host, port) = parse_address(address).map_err(|e| bad(format!("peers[{}]: {}", i, e)))?;
            let token = p
                .get("token")
                .and_then(Value::as_str)
                .ok_or_else(|| bad(format!("peers[{}] has no `token`", i)))?;
            if !token_ok(token) {
                return Err(bad(format!("peers[{}]: `token` is not 16 to 128 hex characters", i)));
            }
            peers.push(Peer {
                name,
                way: Way::Address {
                    host,
                    port,
                    token: token.to_string(),
                },
            });
        }
        let mut placement: HashMap<String, usize> = HashMap::new();
        let mut ranges: Vec<PlaceRange> = Vec::new();
        let Some(table) = v.get("placement") else {
            return Err(bad("has no `placement`".into()));
        };
        let Value::Obj(pairs) = table else {
            return Err(bad("`placement` is not an object".into()));
        };
        for (node, who) in pairs.iter() {
            let who = who
                .as_str()
                .ok_or_else(|| bad(format!("placement.'{}' is not a peer name", node)))?;
            let Some(idx) = peers.iter().position(|p| p.name == who) else {
                return Err(bad(format!("placement.'{}' names '{}', which is not a peer", node, who)));
            };
            let Some((a, b)) = node.split_once("..") else {
                placement.insert(node.to_string(), idx);
                continue;
            };
            // A range key `<entry>-<i>..<entry>-<j>` (inclusive, both ends
            // copies of one entry); its entry is checked at the plant.
            let ends = split_copy(a).zip(split_copy(b)).filter(|_| !b.contains(".."));
            let Some(((stem, from), (stem_b, to))) = ends else {
                return Err(bad(format!(
                    "placement.'{}' is not a range of copies (`<entry>-<i>..<entry>-<j>`, numbers without leading zeros)",
                    node
                )));
            };
            if stem != stem_b {
                return Err(bad(format!("placement.'{}' spans two entries, '{}' and '{}'", node, stem, stem_b)));
            }
            if from > to {
                return Err(bad(format!("placement.'{}' is reversed (copy {} comes after {})", node, from, to)));
            }
            // Ranges that meet are ambiguous, and refused; a copy key or the
            // entry's key beside a range is not (the most specific wins).
            if let Some(r) = ranges.iter().find(|r| r.stem == stem && from <= r.to && r.from <= to) {
                return Err(bad(format!(
                    "placement.'{}' overlaps the range '{}-{}..{}-{}'",
                    node, stem, r.from, stem, r.to
                )));
            }
            ranges.push(PlaceRange {
                stem: stem.to_string(),
                from,
                to,
                peer: idx,
            });
        }
        Ok(Peers {
            file: std::env::current_dir().unwrap_or_default().join(path),
            local,
            list: peers,
            placement,
            ranges,
            live: HashMap::new(),
            serves: HashMap::new(),
            links: HashMap::new(),
            pending: HashMap::new(),
            serve_pending: HashMap::new(),
        })
    }

    /// The peers this run places something on that are started for it.
    fn to_start(&self) -> Vec<usize> {
        let used = |i: &usize| self.placement.values().any(|p| p == i) || self.ranges.iter().any(|r| r.peer == *i);
        let started = |i: &usize| matches!(self.list[*i].way, Way::Through { machine: Some(_), .. });
        (0..self.list.len()).filter(started).filter(used).collect()
    }

    /// Refuse a run that would have to start a machine and was not told to.
    pub fn starts_nothing(&self) -> Result<(), String> {
        match self.to_start().first() {
            None => Ok(()),
            Some(&i) => Err(format!("the peer '{}' is a machine that is started for a run", self.list[i].name)),
        }
    }

    /// Start every machine the run uses, side by side, and wait until each
    /// answers (decision 0052). If one fails the others are given up, and
    /// `machines::end`, on the way out, stops them.
    pub fn start_machines(&mut self) -> Result<(), String> {
        let this = &*self;
        let bring_up = |i: usize| -> Result<Arc<Made>, String> {
            let mut p = this.list[i].clone();
            let Way::Through {
                dir,
                machine: Some(machine),
                made,
                ..
            } = &mut p.way
            else {
                return Err("it is not started".into());
            };
            let new = Made::new(&p.name, machine, &this.file, dir)?;
            new.start(&machine.start)?;
            *made = Some(new.clone());
            new.wait_for(|| match open_conn(&p, &this.local, 2, p.window(), false, |_| true) {
                Ok(_) => Ok(()),
                Err(e) => Err((matches!(e, Open::Away(_)), e.why())),
            })?;
            Ok(new)
        };
        let wanted = self.to_start();
        let came: Vec<(usize, Result<Arc<Made>, String>)> = std::thread::scope(|s| {
            let one = |i: usize| {
                let up = bring_up(i);
                if up.is_err() {
                    crate::machines::give_up();
                }
                up
            };
            let threads: Vec<_> = wanted.iter().map(|&i| (i, s.spawn(move || one(i)))).collect();
            let gone = |_| Err("its start was lost".to_string());
            threads.into_iter().map(|(i, t)| (i, t.join().unwrap_or_else(gone))).collect()
        });
        // The one that failed, and not those that were given up for it.
        let mut failed: Vec<(bool, String)> = Vec::new();
        for (i, up) in came {
            match up {
                Ok(new) => {
                    if let Way::Through { made, .. } = &mut self.list[i].way {
                        *made = Some(new);
                    }
                }
                Err(why) => failed.push((why == crate::machines::GIVEN_UP, format!("machine {}: {why}", self.list[i].name))),
            }
        }
        failed.sort_by_key(|(given_up, _)| *given_up);
        failed.into_iter().next().map_or(Ok(()), |(_, why)| Err(why))
    }

    /// Ask every peer a confined run uses whether it confines what it runs, and
    /// can hold the programs meant for it (SPEC 2.9). Asked before anything
    /// starts: one that does not, cannot, or does not answer refuses the run.
    pub fn ask_to_hold(&self, meant: &[(usize, Vec<Meant>)]) -> Result<(), String> {
        for (peer, programs) in meant {
            let p = &self.list[*peer];
            let said = |why: String| format!("peer {}: {}", p.name, why);
            let Opened {
                mut stream,
                mut reader,
                reply,
            } = open_conn(p, &self.local, 2, p.window(), false, |_| true).map_err(|e| said(e.why()))?;
            if reply.get("confines").and_then(Value::as_bool) != Some(true) {
                return Err(said(
                    "it does not confine what it runs (`peer --confine`), and a run is confined everywhere or refused (SPEC 2.9)".into(),
                ));
            }
            if programs.is_empty() {
                continue;
            }
            let one = |m: &Meant| {
                Obj::new()
                    .str("node", m.node.clone())
                    .str("program", m.program.clone())
                    .set_if("cwd", m.cwd.as_ref().map(|c| Value::Str(c.to_string_lossy().to_string())))
                    .set("may", may_value(&m.may))
                    .build()
            };
            for part in programs.chunks(MULTICAST_MAX) {
                let ask = Obj::new()
                    .str("type", "holds")
                    .set("programs", Value::Arr(part.iter().map(one).collect()))
                    .build();
                write_line(&mut stream, &ask).map_err(said)?;
                let text = read_line(&mut reader, WIRE_CAP).map_err(said)?;
                let answer = json::parse(&text).map_err(|e| said(format!("its answer is not JSON ({e})")))?;
                if answer.get("ok").and_then(Value::as_bool) != Some(true) {
                    let why = answer
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("it cannot hold the run's programs");
                    return Err(said(why.to_string()));
                }
            }
        }
        Ok(())
    }

    /// Dispatch one level 0 call to peer `peer`. The call is held until the
    /// engine's next `flush` (so the calls of one forward leave together), then
    /// handed to the peer's link, which sends it on the run's one connection
    /// (wire version 2) or on a connection of its own (version 1) and posts
    /// the outcome as `Ev::L0Done`. A connect or handshake failure is the call
    /// failing to start (`exit 127`, Appendix C's rule).
    pub fn start(&mut self, post: host::Post, l0: usize, peer: usize, req: CallReq) -> Result<(), String> {
        if peer >= self.list.len() {
            return Err("the placement names no peer".into());
        }
        let call = Call {
            peer,
            sock: Arc::new(Mutex::new(None)),
            cancelled: Arc::new(AtomicBool::new(false)),
            done: Arc::new(AtomicBool::new(false)),
        };
        self.pending.entry(peer).or_default().push(LinkCall {
            l0,
            req,
            call: call.handle(),
            post,
        });
        self.live.insert(l0, call);
        Ok(())
    }

    /// Send what the engine started since the last time: calls to their
    /// peers' links, lines to their serves' writers. Called before the engine
    /// waits for anything, and before a cancel or an abort, which must not
    /// overtake what they are about.
    pub fn flush(&mut self) {
        for (peer, calls) in std::mem::take(&mut self.pending) {
            let p = self.list[peer].clone();
            let local = self.local.clone();
            let link = match self.links.entry(peer) {
                std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
                std::collections::hash_map::Entry::Vacant(e) => match spawn_link(p, local) {
                    Ok(tx) => e.insert(tx),
                    // No thread for the link: its calls fail now, as a peer
                    // that cannot be reached fails them, and the next flush
                    // tries again.
                    Err(why) => {
                        for c in calls {
                            c.report(exit_127(&self.list[peer].name, &why), false, false);
                        }
                        continue;
                    }
                },
            };
            let _ = link.send(LinkMsg::Calls(calls));
        }
        for (key, outs) in std::mem::take(&mut self.serve_pending) {
            if let Some(conn) = self.serves.get(&key) {
                let _ = conn.tx.send(outs);
            }
        }
    }

    /// Cut a call (5.4): a `cancel` asks the peer to stop the program and
    /// answer, and `true` says the call had not reported yet — the engine owes
    /// it the kill grace in case the peer never answers. The write never
    /// happens on the decision thread (finding 9, 0014): a peer that took its
    /// handshake and stopped reading holds the socket's write for the whole
    /// timeout, which would stall every other decision the run owes. The
    /// peer's link carries the line, with a short window to deliver it in; a
    /// socket that cannot take the line promptly is aborted, and the grace
    /// owns the call's end either way.
    pub fn cancel(&mut self, l0: usize) -> bool {
        self.flush();
        let Some(call) = self.live.get(&l0) else { return false };
        call.cancelled.store(true, Ordering::SeqCst);
        let pending = !call.done.load(Ordering::SeqCst);
        if let Some(link) = self.links.get(&call.peer) {
            let _ = link.send(LinkMsg::Cancel {
                l0,
                sock: call.sock.clone(),
            });
        }
        pending
    }

    /// The kill grace's end: the socket is gone and the entry dropped. `true`
    /// when the call had not reported, so a `kill` note is owed (6.3).
    pub fn abort(&mut self, l0: usize) -> bool {
        let Some(call) = self.live.remove(&l0) else { return false };
        // Still held here: it was never sent, and is not.
        if let Some(held) = self.pending.get_mut(&call.peer) {
            held.retain(|c| c.l0 != l0);
        }
        call.cancelled.store(true, Ordering::SeqCst);
        if let Some(link) = self.links.get(&call.peer) {
            let _ = link.send(LinkMsg::Abort(l0));
        }
        if let Ok(mut slot) = call.sock.lock() {
            if let Some(s) = slot.take() {
                let _ = s.shutdown(std::net::Shutdown::Both);
            }
        }
        !call.done.load(Ordering::SeqCst)
    }

    /// The call's outcome arrived: its entry is no longer needed (the thread
    /// that reported has already shut its socket down). Called for every
    /// remote call, so a long run does not hold one entry per finished call.
    pub fn forget(&mut self, l0: usize) {
        self.live.remove(&l0);
    }

    /// Every call still in flight stops now (a run that ends, politely or
    /// not); every hosted serve's connection dies with it, and the peer
    /// stops the process stdin-first (3.2).
    pub fn abort_all(&mut self) {
        self.pending.clear();
        let all: Vec<usize> = self.live.keys().copied().collect();
        for l0 in all {
            self.abort(l0);
        }
        let serves: Vec<(usize, usize)> = self.serves.keys().copied().collect();
        for (node, gen) in serves {
            self.serve_abort(node, gen);
        }
        // The links end with the run: each closes its connection, and the
        // peers stop what is still running for it.
        for (_, link) in self.links.drain() {
            let _ = link.send(LinkMsg::End);
        }
    }

    /// Dispatch a serve start (decision 0013, P1): one connection kept for
    /// the process's life; the peer spawns and owns the process, and its
    /// lines and death relay back through the same queue a local serve's
    /// arrive on. A connection that cannot begin is a start failure carrying
    /// the wire's own word; the start deadline the engine armed still ends
    /// the wait if the peer says nothing at all (finding 5, 0014).
    pub fn serve_start(&mut self, post: host::Post, node: usize, gen: usize, peer: usize, req: ServeReq) -> Result<(), String> {
        let p = self.list.get(peer).ok_or("the placement names no peer")?.clone();
        let (lines_tx, lines_rx) = std::sync::mpsc::channel::<Vec<Out>>();
        let (sock_tx, sock_rx) = std::sync::mpsc::channel::<TcpStream>();
        let conn = ServeConn {
            sock: Arc::new(Mutex::new(None)),
            tx: lines_tx,
            multi: Arc::new(AtomicBool::new(false)),
            stderr: Arc::new(Mutex::new(String::new())),
            taken: Arc::new(AtomicBool::new(false)),
            gone: Arc::new(AtomicBool::new(false)),
        };
        let (sock, stderr, taken, gone) = (conn.sock.clone(), conn.stderr.clone(), conn.taken.clone(), conn.gone.clone());
        let multi = conn.multi.clone();
        let multi_writer = conn.multi.clone();
        // The lines the engine writes for the process go out from a writer of
        // its own: the decision thread only ever queues one, and a wire that
        // cannot take the line loses it, as a closed stdin does.
        host::spawn_thread("peer-serve-write", move || {
            let Ok(mut stream) = sock_rx.recv() else { return };
            let _ = stream.set_write_timeout(Some(Duration::from_millis(CANCEL_WRITE_MS)));
            for outs in lines_rx {
                if !write_outs(&mut stream, outs, multi_writer.load(Ordering::SeqCst)) {
                    break;
                }
            }
        })?;
        let local = self.local.clone();
        // A refusal here is a start failure (the engine's `Err` path). The
        // writer above ends with it: its socket sender is dropped with the
        // closure, so its `recv` fails.
        host::spawn_thread("peer-serve", move || {
            serve_dispatch(
                &p,
                &local,
                ServeDispatchInit {
                    node,
                    gen,
                    req,
                    writer: sock_tx,
                    sock,
                    stderr,
                    taken,
                    gone,
                    multi,
                },
                post,
            )
        })?;
        self.serves.insert((node, gen), conn);
        Ok(())
    }

    /// One line into the hosted process's stdin (the engine's `l1_send`, over
    /// the wire): queued, never a blocking step.
    pub fn serve_send(&mut self, node: usize, gen: usize, line: String) {
        if self.serves.contains_key(&(node, gen)) {
            self.serve_pending.entry((node, gen)).or_default().push(Out::Line(line));
        }
    }

    /// A signal into the hosted process's stdin, in parts: the signals of one
    /// forward that share their other fields cross as one line (version 2).
    pub fn serve_signal(&mut self, node: usize, gen: usize, sig: Sig) {
        if self.serves.contains_key(&(node, gen)) {
            self.serve_pending.entry((node, gen)).or_default().push(Out::Signal(sig));
        }
    }

    /// The hosted serve's connection is dropped (the process is down, or a
    /// hang the engine decided to stop): the peer sees the EOF and stops the
    /// program stdin-first, then term and kill (3.2, 6.3).
    pub fn serve_abort(&mut self, node: usize, gen: usize) {
        if let Some(outs) = self.serve_pending.remove(&(node, gen)) {
            if let Some(conn) = self.serves.get(&(node, gen)) {
                let _ = conn.tx.send(outs);
            }
        }
        if let Some(conn) = self.serves.remove(&(node, gen)) {
            if let Ok(mut slot) = conn.sock.lock() {
                conn.gone.store(true, Ordering::SeqCst);
                if let Some(s) = slot.take() {
                    let _ = s.shutdown(std::net::Shutdown::Both);
                }
            }
        }
    }

    /// Whether the peer has answered the start of this process, whatever the
    /// program did since.
    pub fn serve_taken(&self, node: usize, gen: usize) -> bool {
        self.serves.get(&(node, gen)).is_some_and(|c| c.taken.load(Ordering::SeqCst))
    }

    /// A peer's name in the peers file.
    pub fn name(&self, peer: usize) -> String {
        self.list.get(peer).map(|p| p.name.clone()).unwrap_or_default()
    }

    /// The stderr head the peer's `down` message carried (6.1's crash
    /// message). A serve the peer never reported on has said nothing.
    pub fn serve_stderr(&self, node: usize, gen: usize) -> String {
        self.serves
            .get(&(node, gen))
            .map(|c| c.stderr.lock().map(|h| h.clone()).unwrap_or_default())
            .unwrap_or_default()
    }
}

/// A connection that has been through its handshake, and the peer's answer.
struct Opened {
    stream: TcpStream,
    reader: BufReader<TcpStream>,
    reply: Value,
}

/// Why a connection did not open. `Away`: the peer was not there to answer
/// (nothing connected, the wire failed). `Said`: it answered and the answer
/// is no use. `Refused`: its hello says no, and why. `Gone`: the caller no
/// longer wants it.
enum Open {
    Away(String),
    Said(String),
    Refused(String),
    Gone,
}

impl Open {
    fn why(self) -> String {
        match self {
            Open::Away(w) | Open::Said(w) | Open::Refused(w) => w,
            Open::Gone => "the connection was given up".into(),
        }
    }
}

/// A refusal of the hello's version: the answer of a peer that speaks wire
/// version 1 only ("this peer speaks wire version 1").
fn version_refusal(why: &str) -> bool {
    why.contains("wire version")
}

/// Connect and shake hands, offering wire version `v`. `register` is told of
/// a second handle on the socket as soon as there is one (so a cancel or an
/// abort can shut the socket down while the handshake waits) and may give the
/// attempt up. `read_ms` is how long a read may wait; `watch` turns on the
/// far-end probes, for a connection that may sit silent.
fn open_conn(p: &Peer, local: &str, v: i64, read_ms: u64, watch: bool, register: impl FnOnce(TcpStream) -> bool) -> Result<Opened, Open> {
    let (mut stream, token, ended) = match &p.way {
        Way::Address { host, port, token } => match connect(host, *port) {
            Some(s) => (s, token.clone(), None),
            None => return Err(Open::Away(format!("cannot reach {}:{}", host, port))),
        },
        Way::Through { argv, dir, made, .. } => {
            let (s, ended) = crate::through::open(&p.name, argv, dir, made.as_deref()).map_err(Open::Said)?;
            (s, String::new(), Some((ended, argv[0].as_str())))
        }
    };
    // A command that ended says more than the connection it took with it.
    let away = |why: String| Open::Away(ended.as_ref().and_then(|(e, program)| e.why(program)).unwrap_or(why));
    let unusable = |e: std::io::Error| Open::Said(format!("cannot use the connection ({})", e));
    let watcher = stream.try_clone().map_err(unusable)?;
    if !register(watcher) {
        return Err(Open::Gone);
    }
    if watch {
        host::watch_the_far_end(&stream);
    }
    let _ = stream.set_read_timeout(Some(Duration::from_millis(read_ms)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(CONNECT_MS)));
    let mut reader = BufReader::new(stream.try_clone().map_err(unusable)?);
    let hello = Obj::new()
        .str("type", "hello")
        .int("v", v)
        .str("peer", local.to_string())
        .str("token", token)
        .build();
    write_line(&mut stream, &hello).map_err(away)?;
    let text = read_line(&mut reader, HELLO_CAP).map_err(away)?;
    let reply = json::parse(&text).map_err(|e| match &ended {
        None => Open::Said(format!("the handshake is not JSON ({})", e)),
        // A login that greets, most often.
        Some((_, program)) => {
            let head: String = text.chars().filter(|c| !c.is_control()).take(80).collect();
            Open::Said(format!("`{program}` printed {head:?} where the peer should answer"))
        }
    })?;
    if reply.get("ok").and_then(Value::as_bool) != Some(true) {
        let why = reply.get("error").and_then(Value::as_str).unwrap_or("the handshake was refused");
        return Err(Open::Refused(why.to_string()));
    }
    Ok(Opened { stream, reader, reply })
}

/// The driver's thread body for a peer that speaks wire version 1: one
/// connection, one call. `pre` is a connection the link already shook hands
/// on, to use for this call. The returned `started`
/// says whether the call could have begun on the peer: nothing that fails
/// before the call line went out (connect, handshake, a refused send) started
/// the effect, and everything that fails after it — the wire dying, a timed
/// read, a malformed reply — is genuinely ambiguous. The peer's own `done`
/// message narrows that: a program call whose spawn was refused carries
/// `started: false` though the call was written (finding 8, 0014).
fn dispatch(p: &Peer, local: &str, req: &CallReq, call: &Call, pre: Option<Opened>, used: &mut Option<Value>) -> (L0Out, bool, bool) {
    // `false` says the peer never answered: the call failed to start, or the
    // wire broke — not a program's outcome. `began` turns true when the call
    // line has gone out: from there the outcome is ambiguous, not unstarted.
    let began = std::cell::Cell::new(false);
    let fail = |why: String| {
        (
            L0Out::Exit {
                code: 127,
                stderr: format!("peer {}: {}", p.name, why),
            },
            false,
            began.get(),
        )
    };
    let read_timeout = req.timeout.saturating_add(BACKSTOP_MS).saturating_add(CONNECT_MS);
    let register = |w: TcpStream| {
        if let Ok(mut slot) = call.sock.lock() {
            *slot = Some(w);
        }
        true
    };
    let Opened {
        mut stream,
        mut reader,
        reply,
    } = match pre {
        Some(o) => {
            if let Ok(w) = o.stream.try_clone() {
                register(w);
            }
            let _ = o.stream.set_read_timeout(Some(Duration::from_millis(read_timeout)));
            o
        }
        None => match open_conn(p, local, 1, read_timeout, false, register) {
            Ok(o) => o,
            Err(e) => return fail(e.why()),
        },
    };
    // A peer that hosts a graph and one that runs programs speak the same wire
    // but not the same call: say which is which at the handshake, not by a
    // failure the graph would have to report as its own.
    let mode = reply.get("mode").and_then(Value::as_str).unwrap_or("program");
    let want = if req.graph { "graph" } else { "program" };
    if mode != want {
        return fail(format!(
            "peer {} speaks as a {} peer, and this call needs a {} peer",
            p.name, mode, want
        ));
    }
    if let Some(why) = too_long(&reply, req)
        .or_else(|| deaf(&reply, req))
        .or_else(|| unheld(&reply, req.confined, &req.node))
    {
        return fail(why);
    }
    // The call goes out only if no cancel for it is already in: `cancel` marks
    // the call before it writes the cancel line, and the worker refuses a call
    // whose id its cancels already hold either way (0014, finding 1).
    if call.cancelled.load(Ordering::SeqCst) {
        return fail("the call was cancelled before it was sent".into());
    }
    let call_line = call_value(1, req);
    if let Err(e) = write_line(&mut stream, &call_line) {
        return fail(e);
    }
    began.set(true);
    let done = match read_line(&mut reader, WIRE_CAP) {
        Ok(text) => match json::parse(&text) {
            Ok(v) => v,
            Err(e) => return fail(format!("the outcome is not JSON ({})", e)),
        },
        Err(e) => return fail(e),
    };
    // A `started` of false says the peer took the call and never ran it (its
    // own spawn was refused, or its cancel was already in); a peer of this
    // wire always says so, so a missing field keeps the call's ambiguity.
    let peer_started = done.get("started").and_then(Value::as_bool).unwrap_or(true);
    match done.get("out") {
        Some(out) => match outcome_of_json(out) {
            Ok(o) => {
                *used = done.get("used").cloned();
                (o, true, began.get() && peer_started)
            }
            Err(why) => fail(format!("the outcome is malformed ({})", why)),
        },
        None => fail("the outcome carries no `out`".into()),
    }
}

/// A `call` line, as the worker reads it.
fn call_value(id: i64, req: &CallReq) -> Value {
    let mut o = Obj::new().str("type", "call").int("id", id).str("input", req.input.clone());
    for (k, v) in target_fields(req) {
        o = o.set(k, v);
    }
    o.build()
}

/// What a call names that its siblings in a `calls` line do not share: the
/// neuron, its program and where it runs, and its timeout.
fn target_fields(req: &CallReq) -> Vec<(&'static str, Value)> {
    let strs = |v: &[String]| Value::Arr(v.iter().map(|a| Value::Str(a.clone())).collect());
    let mut f = vec![("node", Value::Str(req.node.clone())), ("argv", strs(&req.argv))];
    if let Some(c) = &req.cwd {
        f.push(("cwd", Value::Str(c.to_string_lossy().to_string())));
    }
    f.push(("env", strs(&req.env)));
    f.push(("timeout", Value::Int(req.timeout as i64)));
    if req.claims {
        f.push(("claims", Value::Bool(true)));
    }
    if let Some(may) = &req.may {
        f.push(("may", may_value(may)));
    }
    f
}

// -- The link: one connection to a peer for the run's calls (decision 0030, step 4)

/// What a peer's link is told.
enum LinkMsg {
    /// Calls the engine started, in the order it started them.
    Calls(Vec<LinkCall>),
    /// Cut a call. `sock` is the call's own connection, if it has one (a v1
    /// peer's).
    Cancel { l0: usize, sock: Arc<Mutex<Option<TcpStream>>> },
    /// The call is given up (the kill grace's end): forget it, say nothing.
    Abort(usize),
    /// A message, or the end, of the connection numbered `gen`.
    Wire(u64, Result<Value, String>),
    /// The run is over.
    End,
}

struct LinkCall {
    l0: usize,
    req: CallReq,
    call: Call,
    post: host::Post,
}

impl LinkCall {
    /// The call's end, posted as `L0Done`: unless the call was cut and the peer
    /// never answered (the grace owns its end then, 6.2 rule 6).
    fn report(&self, out: L0Out, answered: bool, started: bool) {
        self.report_used(out, answered, started, None);
    }

    fn report_used(&self, out: L0Out, answered: bool, started: bool, used: Option<Value>) {
        if self.call.cancelled.load(Ordering::SeqCst) && !answered {
            return;
        }
        self.call.done.store(true, Ordering::SeqCst);
        self.post.post(host::Ev::L0Done {
            l0: self.l0,
            out,
            started,
            used,
        });
    }
}

/// What the link knows of the peer's wire.
enum Wire {
    /// Not asked yet, or the connection is down: the next call opens one.
    Unknown,
    /// A peer that answered the offer of version 2 with version 1: every call
    /// goes on a connection of its own, as before.
    V1,
    /// One connection, many calls.
    V2(Mux),
}

struct Mux {
    stream: TcpStream,
    gen: u64,
    /// The peer's `maxInflight`: never more calls open than this.
    max: usize,
    /// What the peer says it is: `program`, `graph` or `serve`.
    mode: String,
    /// Its answer to the hello.
    hello: Value,
}

struct Link {
    p: Peer,
    local: String,
    tx: Sender<LinkMsg>,
    wire: Wire,
    gens: u64,
    ids: i64,
    /// Calls not yet sent, in the order they arrived.
    waiting: VecDeque<LinkCall>,
    /// Calls sent and not answered, by wire id.
    open: HashMap<i64, LinkCall>,
}

fn spawn_link(p: Peer, local: String) -> Result<Sender<LinkMsg>, String> {
    let (tx, rx) = std::sync::mpsc::channel::<LinkMsg>();
    let mut link = Link {
        p,
        local,
        tx: tx.clone(),
        wire: Wire::Unknown,
        gens: 0,
        ids: 0,
        waiting: VecDeque::new(),
        open: HashMap::new(),
    };
    host::spawn_thread("peer-link", move || link.run(rx))?;
    Ok(tx)
}

impl Link {
    fn run(&mut self, rx: Receiver<LinkMsg>) {
        // Everything that is already in is taken before anything is sent, so
        // the places several answers free go to one line, not one each.
        'run: while let Ok(first) = rx.recv() {
            let mut msg = Some(first);
            while let Some(m) = msg {
                match m {
                    LinkMsg::Calls(calls) => self.waiting.extend(calls),
                    LinkMsg::Cancel { l0, sock } => self.cancel(l0, sock),
                    LinkMsg::Abort(l0) => self.forget(l0),
                    LinkMsg::Wire(gen, got) => self.heard(gen, got),
                    LinkMsg::End => break 'run,
                }
                msg = rx.try_recv().ok();
            }
            self.pump();
        }
        // The run is over: the connection closes, and the peer stops what is
        // still running for it.
        self.down("the run ended".into(), false);
    }

    /// Send what can be sent: all waiting calls to a v1 peer, as many as the
    /// peer's `maxInflight` leaves room for to a v2 one.
    fn pump(&mut self) {
        while !self.waiting.is_empty() {
            let room = match &self.wire {
                Wire::V1 => {
                    if let Some(c) = self.waiting.pop_front() {
                        self.legacy(c, None);
                    }
                    continue;
                }
                Wire::Unknown => {
                    if !self.connect() {
                        return;
                    }
                    continue;
                }
                Wire::V2(m) => m.max.saturating_sub(self.open.len()),
            };
            if room == 0 {
                return;
            }
            let mut batch = Vec::new();
            while batch.len() < room {
                let Some(c) = self.waiting.pop_front() else { break };
                let Wire::V2(m) = &self.wire else { break };
                if c.call.cancelled.load(Ordering::SeqCst) {
                    // Cut before it was sent: it never ran, as a worker's
                    // answer to a call whose cancel is in says.
                    c.report(cancelled_out(&self.p.name), true, false);
                    continue;
                }
                let want = if c.req.graph { "graph" } else { "program" };
                if m.mode != want {
                    let why = format!(
                        "peer {} speaks as a {} peer, and this call needs a {} peer",
                        self.p.name, m.mode, want
                    );
                    c.report(exit_127(&self.p.name, &why), false, false);
                    continue;
                }
                if let Some(why) = too_long(&m.hello, &c.req)
                    .or_else(|| deaf(&m.hello, &c.req))
                    .or_else(|| unheld(&m.hello, c.req.confined, &c.req.node))
                {
                    c.report(exit_127(&self.p.name, &why), false, false);
                    continue;
                }
                batch.push(c);
            }
            self.send(batch);
        }
    }

    /// Open the connection, offering version 2. `false` when it could not be
    /// opened and the waiting calls have failed for it.
    fn connect(&mut self) -> bool {
        match open_conn(&self.p, &self.local, 2, self.p.window(), true, |_| true) {
            Ok(o) => {
                if o.reply.get("v").and_then(Value::as_u64) == Some(2) {
                    // A worker with no cap states none: nothing waits at the driver.
                    let max = o
                        .reply
                        .get("maxInflight")
                        .and_then(Value::as_u64)
                        .map_or(usize::MAX, |m| m.max(1) as usize);
                    let mode = o.reply.get("mode").and_then(Value::as_str).unwrap_or("program").to_string();
                    let Ok(stream) = o.stream.try_clone() else {
                        self.fail_waiting("cannot use the connection".into());
                        return false;
                    };
                    let _ = o.reader.get_ref().set_read_timeout(None);
                    self.gens += 1;
                    let (gen, tx, mut reader) = (self.gens, self.tx.clone(), o.reader);
                    // Refused, the connection (moved into the closure) closes
                    // and the waiting calls fail, never wait for a reader.
                    if let Err(why) = host::spawn_thread("peer-link-read", move || loop {
                        let got = read_line(&mut reader, WIRE_CAP)
                            .and_then(|t| json::parse(&t).map_err(|e| format!("the peer sent what is not JSON ({})", e)));
                        let end = got.is_err();
                        if tx.send(LinkMsg::Wire(gen, got)).is_err() || end {
                            return;
                        }
                    }) {
                        self.fail_waiting(why);
                        return false;
                    }
                    self.wire = Wire::V2(Mux {
                        stream,
                        gen,
                        max,
                        mode,
                        hello: o.reply,
                    });
                } else {
                    // A peer that answered the offer with version 1 and went
                    // on: this connection is the first call's.
                    self.wire = Wire::V1;
                    if let Some(c) = self.waiting.pop_front() {
                        self.legacy(c, Some(o));
                    }
                }
                true
            }
            Err(Open::Refused(why)) if version_refusal(&why) => {
                self.wire = Wire::V1;
                true
            }
            Err(e) => {
                self.fail_waiting(e.why());
                false
            }
        }
    }

    fn fail_waiting(&mut self, why: String) {
        for c in std::mem::take(&mut self.waiting) {
            c.report(exit_127(&self.p.name, &why), false, false);
        }
    }

    /// One call to a peer that speaks version 1: a thread and a connection.
    fn legacy(&self, c: LinkCall, pre: Option<Opened>) {
        let (p, local) = (self.p.clone(), self.local.clone());
        // What a refused thread still owes: the call's end (the closure, and
        // the call with it, is gone).
        let (call, post, l0) = (c.call.handle(), c.post.clone(), c.l0);
        let spawned = host::spawn_thread("peer-call", move || {
            let mut used = None;
            let (out, answered, started) = dispatch(&p, &local, &c.req, &c.call, pre, &mut used);
            if c.call.cancelled.load(Ordering::SeqCst) && !answered {
                // The socket went away under us: nothing to report, and the
                // grace owns the call's end (6.2 rule 6).
                return;
            }
            c.call.done.store(true, Ordering::SeqCst);
            if let Some(s) = c.call.sock.lock().ok().and_then(|mut g| g.take()) {
                let _ = s.shutdown(std::net::Shutdown::Both);
            }
            c.post.post(host::Ev::L0Done {
                l0: c.l0,
                out,
                started,
                used,
            });
        });
        if let Err(why) = spawned {
            if !call.cancelled.load(Ordering::SeqCst) {
                call.done.store(true, Ordering::SeqCst);
                post.post(host::Ev::L0Done {
                    l0,
                    out: exit_127(&self.p.name, &why),
                    started: false,
                    used: None,
                });
            }
        }
    }

    /// Write the batch: calls whose input is the same and that were started
    /// one after another cross as one `calls` line.
    fn send(&mut self, batch: Vec<LinkCall>) {
        let mut rest: VecDeque<LinkCall> = batch.into();
        while !rest.is_empty() {
            let mut group = vec![rest.pop_front().expect("one")];
            while group.len() < MULTICAST_MAX && rest.front().is_some_and(|n| n.req.input == group[0].req.input) {
                group.push(rest.pop_front().expect("one"));
            }
            let first = self.ids + 1;
            self.ids += group.len() as i64;
            let line = match group.as_slice() {
                [one] => call_value(first, &one.req),
                many => Obj::new()
                    .str("type", "calls")
                    .str("input", many[0].req.input.clone())
                    .set(
                        "targets",
                        Value::Arr(
                            many.iter()
                                .enumerate()
                                .map(|(i, c)| {
                                    let mut o = Obj::new().int("id", first + i as i64);
                                    for (k, v) in target_fields(&c.req) {
                                        o = o.set(k, v);
                                    }
                                    o.build()
                                })
                                .collect(),
                        ),
                    )
                    .build(),
            };
            let Wire::V2(m) = &mut self.wire else { return };
            match write_line(&mut m.stream, &line) {
                Ok(()) => {
                    for (i, c) in group.into_iter().enumerate() {
                        self.open.insert(first + i as i64, c);
                    }
                }
                Err(e) => {
                    // Not sent: nothing began (as a refused send is, in
                    // version 1). The connection is over.
                    for c in group.into_iter().chain(std::mem::take(&mut rest)) {
                        c.report(exit_127(&self.p.name, &e), false, false);
                    }
                    self.down(e, true);
                    return;
                }
            }
        }
    }

    /// A message from the peer.
    fn heard(&mut self, gen: u64, got: Result<Value, String>) {
        if !matches!(&self.wire, Wire::V2(m) if m.gen == gen) {
            return;
        }
        let msg = match got {
            Ok(v) => v,
            Err(why) => return self.down(why, true),
        };
        if msg.get("type").and_then(Value::as_str) != Some("done") {
            return;
        }
        let Some(c) = msg.get("id").and_then(Value::as_i64).and_then(|id| self.open.remove(&id)) else {
            return;
        };
        let peer_started = msg.get("started").and_then(Value::as_bool).unwrap_or(true);
        match msg.get("out").map(outcome_of_json) {
            Some(Ok(out)) => c.report_used(out, true, peer_started, msg.get("used").cloned()),
            Some(Err(why)) => c.report(exit_127(&self.p.name, &format!("the outcome is malformed ({})", why)), false, true),
            None => c.report(exit_127(&self.p.name, "the outcome carries no `out`"), false, true),
        }
    }

    /// The connection is over: the calls open on it were sent and nothing says
    /// how they ended, so each is the dead wire's outcome (and `unknown` for
    /// an effect that may have begun). The next call opens a new one.
    fn down(&mut self, why: String, report: bool) {
        if let Wire::V2(m) = std::mem::replace(&mut self.wire, Wire::Unknown) {
            let _ = m.stream.shutdown(std::net::Shutdown::Both);
        }
        for (_, c) in std::mem::take(&mut self.open) {
            if report {
                c.report(exit_127(&self.p.name, &why), false, true);
            }
        }
    }

    fn cancel(&mut self, l0: usize, sock: Arc<Mutex<Option<TcpStream>>>) {
        if let Some(i) = self.waiting.iter().position(|c| c.l0 == l0) {
            if let Some(c) = self.waiting.remove(i) {
                c.report(cancelled_out(&self.p.name), true, false);
            }
            return;
        }
        let id = self.open.iter().find(|(_, c)| c.l0 == l0).map(|(id, _)| *id);
        if let (Some(id), Wire::V2(m)) = (id, &mut self.wire) {
            let _ = m.stream.set_write_timeout(Some(Duration::from_millis(CANCEL_WRITE_MS)));
            let sent = write_line(&mut m.stream, &Obj::new().str("type", "cancel").int("id", id).build());
            let _ = m.stream.set_write_timeout(Some(Duration::from_millis(CONNECT_MS)));
            if let Err(e) = sent {
                // A peer that cannot take the line promptly: the connection
                // is aborted, and the grace owns the calls' ends.
                self.down(e, true);
            }
        } else if matches!(self.wire, Wire::V1) {
            cancel_v1(sock);
        }
    }

    fn forget(&mut self, l0: usize) {
        self.waiting.retain(|c| c.l0 != l0);
        self.open.retain(|_, c| c.l0 != l0);
    }
}

/// A version 1 call's cancel: the line goes from a writer of its own, with a
/// short window to deliver it in, and a socket that cannot take it is aborted.
fn cancel_v1(sock: Arc<Mutex<Option<TcpStream>>>) {
    let line = Obj::new().str("type", "cancel").int("id", 1).build();
    let aborted = sock.clone();
    let spawned = host::spawn_thread("peer-cancel", move || {
        // Clone under the lock, write with no lock held: the dispatch
        // thread takes the lock too (to shut its socket down at the end),
        // and a hold across a stuck write would block it as well.
        let clone = sock.lock().ok().and_then(|slot| slot.as_ref().and_then(|s| s.try_clone().ok()));
        let Some(mut c) = clone else {
            // No socket to write on: nothing can be delivered, so the
            // socket is gone either way.
            if let Ok(mut slot) = sock.lock() {
                if let Some(s) = slot.take() {
                    let _ = s.shutdown(std::net::Shutdown::Both);
                }
            }
            return;
        };
        let _ = c.set_write_timeout(Some(Duration::from_millis(CANCEL_WRITE_MS)));
        if write_line(&mut c, &line).is_err() {
            // The line cannot be delivered promptly (a stuck peer): the
            // socket is aborted, and the kill grace owns the call's end.
            if let Ok(mut slot) = sock.lock() {
                if let Some(s) = slot.take() {
                    let _ = s.shutdown(std::net::Shutdown::Both);
                }
            }
        }
    });
    // No thread to write it: the socket is aborted, as one that cannot take
    // the line is, and the kill grace owns the call's end.
    if spawned.is_err() {
        if let Ok(mut slot) = aborted.lock() {
            if let Some(s) = slot.take() {
                let _ = s.shutdown(std::net::Shutdown::Both);
            }
        }
    }
}

/// What a worker answers for a call that was cut before it ran.
fn cancelled_out(peer: &str) -> L0Out {
    L0Out::Signal {
        num: 9,
        stderr: format!("peer {}: the driver cancelled the call", peer),
    }
}

fn exit_127(peer: &str, why: &str) -> L0Out {
    L0Out::Exit {
        code: 127,
        stderr: format!("peer {}: {}", peer, why),
    }
}

/// Write what a hosted serve is owed. `multi` says the peer takes a `signals`
/// line: then the signals of a run that share their other fields go as one.
/// `false` when the wire could not take a line.
fn write_outs(stream: &mut TcpStream, outs: Vec<Out>, multi: bool) -> bool {
    let mut outs: VecDeque<Out> = outs.into();
    while let Some(out) = outs.pop_front() {
        let line = match out {
            Out::Line(text) => Obj::new().str("type", "line").str("text", text).build(),
            Out::Signal(sig) => {
                let mut group = vec![sig];
                while multi && group.len() < MULTICAST_MAX && matches!(outs.front(), Some(Out::Signal(n)) if n.common == group[0].common) {
                    if let Some(Out::Signal(n)) = outs.pop_front() {
                        group.push(n);
                    }
                }
                if group.len() > 1 {
                    let targets = group.iter().map(|g| {
                        Obj::new()
                            .int("re", g.re as i64)
                            .set_if("as", g.entry.clone().map(Value::Str))
                            .set_if("args", g.args.clone())
                            .build()
                    });
                    Obj::new()
                        .str("type", "signals")
                        .str("common", group[0].common.to_string())
                        .set("targets", Value::Arr(targets.collect()))
                        .build()
                } else {
                    let g = &group[0];
                    let Some(text) = signal_line(g.re, g.entry.as_deref(), g.args.as_ref(), &g.common) else {
                        continue;
                    };
                    Obj::new().str("type", "line").str("text", text).build()
                }
            }
        };
        if write_line(stream, &line).is_err() {
            return false;
        }
    }
    true
}

fn connect(host: &str, port: u16) -> Option<TcpStream> {
    let addr = format!("{}:{}", host, port);
    let addrs: Vec<_> = addr.to_socket_addrs().ok()?.collect();
    for a in addrs {
        if let Ok(s) = TcpStream::connect_timeout(&a, Duration::from_millis(CONNECT_MS)) {
            return Some(s);
        }
    }
    None
}

/// One hosted serve's wire state, as the dispatch thread holds it: the
/// engine-side identity (node, generation), the start the wire carries, the
/// writer that takes the socket once the start is confirmed, and the handles
/// the teardown and the crash's head read.
struct ServeDispatchInit {
    node: usize,
    gen: usize,
    req: ServeReq,
    writer: std::sync::mpsc::Sender<TcpStream>,
    sock: Arc<Mutex<Option<TcpStream>>>,
    stderr: Arc<Mutex<String>>,
    taken: Arc<AtomicBool>,
    gone: Arc<AtomicBool>,
    multi: Arc<AtomicBool>,
}

/// The driver's thread for one hosted serve (decision 0013, P1): connect,
/// handshake — the mode must be `serve`, as a call dispatch's must be its own
/// — one `serve_start`, then the relay from the peer until its `down`. A
/// failure before the process could have been spawned is a start failure
/// carrying the wire's own word (the Appendix C refusal a local spawn gives);
/// a wire that dies after it is a down with no exit, which the engine reads
/// the way it reads a stdout that closed.
fn serve_dispatch(p: &Peer, local: &str, init: ServeDispatchInit, post: host::Post) {
    let ServeDispatchInit {
        node,
        gen,
        req,
        writer,
        sock,
        stderr,
        taken,
        gone,
        multi,
    } = init;
    let failed = |why: String, away: bool| {
        post.post(host::Ev::ServeStartFailed {
            server: node,
            gen,
            why: format!("peer {}: {}", p.name, why),
            away,
        });
    };
    // The peer answered and would not, or the peer was not there to answer.
    let start_failed = |why: String| failed(why, false);
    let away = |why: String| failed(why, true);
    // Version 2 is offered; a peer that refuses it by its version is asked
    // again in version 1, and its lines go one by one.
    let register = |w: TcpStream| {
        // The engine may have given this attempt up while it was connecting:
        // then no one would ever end what it starts.
        let Ok(mut slot) = sock.lock() else { return false };
        if gone.load(Ordering::SeqCst) {
            return false;
        }
        *slot = Some(w);
        true
    };
    // The start's own window: past the node's timeout with the connect
    // margin, so the engine's armed deadline answers first and this read
    // carries only the peer's own word. A peer that vanished is noticed here
    // too, and not only by the timeout of a call or a ping: its worker gives
    // the program up as soon.
    let read_timeout = match req.again {
        true => p.window(),
        false => req.timeout.saturating_add(BACKSTOP_MS).saturating_add(CONNECT_MS),
    };
    let opened = match open_conn(p, local, 2, read_timeout, true, register) {
        Err(Open::Refused(why)) if version_refusal(&why) => open_conn(p, local, 1, read_timeout, true, register),
        other => other,
    };
    let Opened {
        mut stream,
        mut reader,
        reply,
    } = match opened {
        Ok(o) => o,
        Err(Open::Away(why)) => return away(why),
        Err(Open::Gone) => return,
        Err(e) => return start_failed(e.why()),
    };
    multi.store(reply.get("v").and_then(Value::as_u64) == Some(2), Ordering::SeqCst);
    let mode = reply.get("mode").and_then(Value::as_str).unwrap_or("program");
    if mode != "serve" {
        return start_failed(format!(
            "peer {} speaks as a {} peer, and this serve needs a serve peer",
            p.name, mode
        ));
    }
    if let Some(why) = unheld(&reply, req.confined, &req.node) {
        return start_failed(why);
    }
    let start_line = Obj::new()
        .str("type", "serve_start")
        .str("node", req.node.clone())
        .set("argv", Value::Arr(req.argv.iter().map(|a| Value::Str(a.clone())).collect()))
        .set_if("cwd", req.cwd.as_ref().map(|c| Value::Str(c.to_string_lossy().to_string())))
        .set("env", Value::Arr(req.env.iter().map(|a| Value::Str(a.clone())).collect()))
        .str("hello", req.hello.clone())
        .set_if("may", req.may.as_ref().map(may_value))
        .build();
    if let Err(e) = write_line(&mut stream, &start_line) {
        return away(e);
    }
    let spawned = match read_line(&mut reader, WIRE_CAP) {
        Ok(text) => match json::parse(&text) {
            Ok(v) => v,
            Err(e) => return start_failed(format!("the serve start is not JSON ({})", e)),
        },
        Err(e) => return away(e),
    };
    if spawned.get("ok").and_then(Value::as_bool) != Some(true) {
        let why = spawned
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("the serve start was refused");
        return start_failed(why.to_string());
    }
    // From here this thread only reads: the socket goes to the writer, and
    // the process's lines relay as they were read. The ids stay on this side
    // of the wire: node and generation name the events, never a message.
    taken.store(true, Ordering::SeqCst);
    let _ = reader.get_ref().set_read_timeout(None);
    if writer.send(stream).is_err() {
        return;
    }
    let mut said_something = false;
    loop {
        let text = match read_line(&mut reader, WIRE_CAP) {
            Ok(t) => t,
            // The connection ended without the worker's `down`: the worker or
            // the link is gone, not the program.
            Err(_) if !said_something => return away("the connection was lost before the program was ready".into()),
            Err(_) => {
                if let Ok(mut head) = stderr.lock() {
                    *head = format!("the connection to peer {} was lost", p.name);
                }
                post.post(host::Ev::L1Down {
                    server: node,
                    gen,
                    exited: false,
                    lost: true,
                });
                return;
            }
        };
        let Ok(msg) = json::parse(&text) else {
            post.post(host::Ev::L1Down {
                server: node,
                gen,
                exited: false,
                lost: false,
            });
            return;
        };
        match msg.get("type").and_then(Value::as_str).unwrap_or("") {
            "ready" | "line" => {
                said_something = true;
                post.post(host::Ev::L1Line {
                    server: node,
                    gen,
                    line: relayed_line(&msg),
                });
            }
            "down" => {
                if let Ok(mut head) = stderr.lock() {
                    *head = msg.get("stderr").and_then(Value::as_str).unwrap_or("").to_string();
                }
                post.post(host::Ev::L1Down {
                    server: node,
                    gen,
                    exited: msg.get("exited").and_then(Value::as_bool).unwrap_or(true),
                    lost: false,
                });
                return;
            }
            // A message this wire does not exchange: the connection is not
            // what it was, and the engine hears a wire that closed.
            _ => {
                post.post(host::Ev::L1Down {
                    server: node,
                    gen,
                    exited: false,
                    lost: false,
                });
                return;
            }
        }
    }
}

/// A relayed line back into the host's shape: the worker sends a raw line's
/// text (or marks it over the line cap), and the engine reads it exactly as
/// it would have read the program's stdout: a JSON object with a string `type`
/// is a protocol object; anything else is other text. A line the worker marks
/// `junk` stays text whatever it parses as: the worker saw the program's
/// bytes, and bytes that are not UTF-8 reach this side replaced.
fn relayed_line(v: &Value) -> crate::host::Line {
    if v.get("overlong").and_then(Value::as_bool).unwrap_or(false) {
        return crate::host::Line::Overlong;
    }
    let text = v.get("text").and_then(Value::as_str).unwrap_or("").to_string();
    if v.get("junk").and_then(Value::as_bool).unwrap_or(false) {
        return crate::host::Line::Text(text);
    }
    match json::parse(&text) {
        Ok(parsed) if parsed.is_obj() && parsed.get("type").and_then(Value::as_str).is_some() => crate::host::Line::Obj(parsed),
        _ => crate::host::Line::Text(text),
    }
}

/// The peer side: `neuron-engine peer --listen <host:port> --token <hex>
/// [--name <name>]`. One connection at a time; each connection carries one
/// handshake and then calls until the driver closes it. With `--serve` the
/// worker is a serve host (decision 0013, P1): each connection carries one
/// handshake, one serve start, and one hosted serve process for its whole
/// life. The listening line on stderr is the readiness signal a host script
/// waits for, and the mode it names is the one the handshakes speak.
pub fn main(args: &[String]) {
    let mut listen: Option<String> = None;
    let mut token: Option<String> = None;
    let mut name = "peer".to_string();
    let mut network: Option<String> = None;
    let mut peers: Option<String> = None;
    let mut stream: Option<String> = None;
    let mut at_once: Option<u64> = None;
    let mut journal: Option<String> = None;
    let mut confine: Option<String> = None;
    let mut serve_host = false;
    let mut stdio = false;
    let mut on_panic = OnPanic::End;
    let mut i = 0;
    while i < args.len() {
        // These take no value; the rest are name/value pairs.
        if args[i].as_str() == "--serve" {
            serve_host = true;
            i += 1;
            continue;
        }
        if args[i].as_str() == "--stdio" {
            stdio = true;
            i += 1;
            continue;
        }
        if args[i].as_str() == "--replant" {
            on_panic = OnPanic::Replant;
            i += 1;
            continue;
        }
        if i + 1 >= args.len() {
            usage();
        }
        match args[i].as_str() {
            "--listen" => listen = Some(args[i + 1].clone()),
            // One secret, said once: here anybody on this machine can read it
            // in the process list, in a file only who may read the file.
            "--token" if token.is_none() => token = Some(args[i + 1].clone()),
            "--token-file" if token.is_none() => match std::fs::read_to_string(&args[i + 1]) {
                Ok(t) => token = Some(t.trim().to_string()),
                Err(e) => {
                    host::say(&format!("{}: cannot read ({})", args[i + 1], e));
                    std::process::exit(1);
                }
            },
            "--name" => name = args[i + 1].clone(),
            "--network" => network = Some(args[i + 1].clone()),
            "--peers" => peers = Some(args[i + 1].clone()),
            "--stream" => stream = Some(args[i + 1].clone()),
            "--confine" => confine = Some(args[i + 1].clone()),
            "--journal" => journal = Some(args[i + 1].clone()),
            "--at-once" => match args[i + 1].parse::<u64>() {
                Ok(n) if n >= 1 => at_once = Some(n),
                _ => usage(),
            },
            _ => usage(),
        }
        i += 2;
    }
    // On its own input and output a worker has one driver, whoever could start
    // it: there is nobody to ask for a token.
    let at = match (stdio, listen, token) {
        (true, None, None) => None,
        (false, Some(listen), Some(token)) if token_ok(&token) => Some((listen, token)),
        _ => usage(),
    };
    if !id_ok(&name) {
        usage();
    }
    // One job per worker: the hello's mode says exactly one thing, so a
    // worker asked to host both a network and somebody's serves refuses its
    // own invocation.
    if serve_host && network.is_some() {
        usage();
    }
    // The stream is a hosted file's own events; a worker that hosts none has
    // none to write.
    if (stream.is_some() || journal.is_some()) && network.is_none() {
        usage();
    }
    // Planting again is a hosted file's: a worker that hosts none has no
    // engine of its own to plant.
    if on_panic == OnPanic::Replant && network.is_none() {
        usage();
    }
    // The cap is on level 0 programs (decision 0021). A serve host starts
    // each program once, for the driver that asked, and has none to count.
    if at_once.is_some() && serve_host {
        usage();
    }
    // Refused at the start, as a run is: a worker that cannot confine does not
    // say later that it does.
    if let Some(file) = &confine {
        match crate::confine::Confine::supported().and_then(|()| crate::confine::Confine::load(file)) {
            Ok(c) => {
                let _ = CONFINE.set(c);
            }
            Err(why) => {
                host::say(&format!("peer {}: cannot confine: {}", name, why));
                std::process::exit(1);
            }
        }
    }
    // A worker that runs programs holds the cap itself; a worker that hosts
    // a file gives it to the file's engine.
    if let (Some(n), None) = (at_once, &network) {
        let _ = GATE.set(Gate::new(n));
    }
    // A peer without `--network` runs programs; with it, the peer *is* one
    // neuron whose inside is a graph — one engine for the process's life
    // (finding 3, 0014), its instance shared by every call the worker takes.
    let graph: Option<Hosted> = match &network {
        None => None,
        Some(file) => match Graph::open(file, peers.as_deref()) {
            Ok(g) => {
                // The file's own events, one line each as they happen, on
                // this machine (decision 0020): what a live run's `--stream`
                // writes. Fail-open, as a run's is (9.1).
                let sink: Option<crate::run::StreamSink> = stream.as_ref().and_then(|path| match crate::trace::Stream::open(path) {
                    Ok(s) => Some(Box::new(move |ev: Value| s.emit(&ev)) as crate::run::StreamSink),
                    Err(why) => {
                        host::say(&why);
                        None
                    }
                });
                // The ground the graph keeps for its life, in a file (decision 0035).
                let journal = journal.as_ref().map(|path| {
                    crate::journal::Journal::open(path, &g.net).unwrap_or_else(|why| {
                        host::say(&format!("peer {}: cannot host the network: {}", name, why));
                        std::process::exit(1);
                    })
                });
                Some(Hosted::boot(g, sink, at_once, journal, on_panic, &name))
            }
            Err(why) => {
                host::say(&format!("peer {}: cannot host the network: {}", name, why));
                std::process::exit(1);
            }
        },
    };
    host::install_signal_teardown();
    let Some((listen, token)) = at else {
        let served = crate::through::serve_stdio(|s| {
            if serve_host {
                serve_host_conn(s, None, &name);
            } else {
                serve(s, None, &name, graph, at_once);
            }
        });
        if let Err(why) = served {
            host::say(&format!("peer {}: {}", name, why));
            std::process::exit(1);
        }
        return;
    };
    let listener = match TcpListener::bind(&listen) {
        Ok(l) => l,
        Err(e) => {
            host::say(&format!("peer {}: cannot listen on {} ({})", name, listen, e));
            std::process::exit(1);
        }
    };
    let bound = listener.local_addr().map(|a| a.to_string()).unwrap_or_else(|_| listen.clone());
    let mode: &'static str = if serve_host {
        "serve"
    } else if graph.is_some() {
        "graph"
    } else {
        "program"
    };
    host::say(&format!("peer {}: listening on {} ({})", name, bound, mode));
    for stream in listener.incoming() {
        match stream {
            // One thread per connection, as the desk's page has: a driver that
            // went quiet must not keep the next one waiting to be served.
            Ok(s) => {
                let token = token.clone();
                let name = name.clone();
                let graph = graph.clone();
                let max = at_once;
                let said = name.clone();
                // Refused, the connection drops with the closure: the driver
                // sees it close at once (its call fails), and the log says why.
                if let Err(why) = host::spawn_thread("peer-conn", move || {
                    if mode == "serve" {
                        serve_host_conn(s, Some(&token), &name);
                    } else {
                        serve(s, Some(&token), &name, graph, max);
                    }
                }) {
                    host::say(&format!("peer {}: a connection was dropped: {}", said, why));
                }
            }
            // A probe that connected and left is not an error worth ending the
            // peer's service for (a test's readiness poll, a port scan).
            Err(_) => continue,
        }
    }
}

fn usage() -> ! {
    host::say("usage: neuron-engine peer --listen <host:port> --token <hex> [--name <name>] [--at-once <n>] [--confine <json>]");
    host::say("       neuron-engine peer --stdio [the same, and what follows, without --listen and --token]");
    host::say("       neuron-engine peer --listen <host:port> --token <hex> [--name <name>] --serve [--confine <json>]");
    host::say(
        "       neuron-engine peer --listen <host:port> --token <hex> --network <file> [--peers <json>] [--stream <path[.gz]>] [--journal <file>] [--at-once <n>] [--replant] [--confine <json>]",
    );
    std::process::exit(2);
}

/// `neuron-engine peers <file>`: ask every peer of a peers file who it is, and
/// run nothing. Exit 1 if one does not answer.
pub fn ask_main(args: &[String]) {
    let file = match args {
        [file] => file,
        [stop, file] if stop == "stop" => crate::machines::stop_main(file),
        _ => {
            host::say("usage: neuron-engine peers <json>");
            host::say("       neuron-engine peers stop <json>");
            std::process::exit(2);
        }
    };
    let peers = Peers::load(file).unwrap_or_else(|why| {
        host::say(&why);
        std::process::exit(1);
    });
    host::install_signal_teardown();
    let asked = host::clock_ms();
    let answers: Vec<Result<Option<String>, String>> = std::thread::scope(|s| {
        let ask = |p: &Peer| {
            if matches!(p.way, Way::Through { machine: Some(_), .. }) {
                return Ok(None);
            }
            let hello = open_conn(p, &peers.local, 2, p.window(), false, |_| true).map_err(Open::why)?.reply;
            let text = |k: &str| hello.get(k).and_then(Value::as_str).map(str::to_string);
            let mode = text("mode").unwrap_or("program".into());
            let engine = text("engine").map_or("an engine that does not say its version".into(), |v| format!("engine {v}"));
            let confines = if hello.get("confines").and_then(Value::as_bool) == Some(true) {
                "confines what it runs"
            } else {
                "does not confine"
            };
            let most = hello.get("maxInflight").and_then(Value::as_u64);
            let most = most.map_or(String::new(), |n| format!(", at most {n} at once"));
            Ok(Some(format!(
                "{mode}, {engine}, {confines}{most}, answered in {} ms",
                host::clock_ms() - asked
            )))
        };
        let threads: Vec<_> = peers.list.iter().map(|p| s.spawn(move || ask(p))).collect();
        let gone = |_| Err("the question was lost".to_string());
        threads.into_iter().map(|t| t.join().unwrap_or_else(gone)).collect()
    });
    let mut code = 0;
    for (p, answer) in peers.list.iter().zip(answers) {
        match answer {
            Ok(Some(what)) => println!("ok   {}: {}", p.name, what),
            Ok(None) => println!(
                "new  {}: is started for a run (`run --start-machines`), so it was not asked",
                p.name
            ),
            Err(why) => {
                println!("fail {}: {}", p.name, why);
                code = 1;
            }
        }
    }
    crate::through::end();
    let (left, bad) = crate::machines::left(&peers.file);
    for l in left {
        match l.in_use {
            true => println!("open {}: {}, a run is using it", l.peer, l.name),
            false => println!(
                "left {}: {}, by a run that is gone. `neuron-engine peers stop {file}` stops it",
                l.peer, l.name
            ),
        }
    }
    for entry in bad {
        println!("left {entry}: cannot be read");
    }
    std::process::exit(code);
}

/// The handshake of one connection: the hello's shape and version (1, or 2
/// for many calls on the connection), then the token, then the ok answered with
/// the mode this worker speaks and, to a version 2 driver, how many calls it
/// takes at once (`max`). `None` is a refused connection; the reason already
/// went back on the wire.
fn handshake(
    stream: TcpStream,
    token: Option<&str>,
    name: &str,
    mode: &str,
    max: Option<u64>,
) -> Option<(BufReader<TcpStream>, TcpStream, u64)> {
    let _ = stream.set_read_timeout(Some(Duration::from_millis(CONNECT_MS)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(CONNECT_MS)));
    let mut reader = BufReader::new(match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return None,
    });
    let mut writer = stream;
    host::watch_the_far_end(&writer);
    let Ok(line) = read_line(&mut reader, HELLO_CAP) else { return None };
    let Ok(hello) = json::parse(&line) else {
        refuse(&mut writer, "the hello is not JSON");
        return None;
    };
    if hello.get("type").and_then(Value::as_str) != Some("hello") {
        refuse(&mut writer, "the first line is not a hello");
        return None;
    }
    let Some(v @ (1 | 2)) = hello.get("v").and_then(Value::as_u64) else {
        refuse(&mut writer, "this peer speaks wire versions 1 and 2");
        return None;
    };
    let got = hello.get("token").and_then(Value::as_str).unwrap_or("");
    if token.is_some_and(|token| !token_eq(got, token)) {
        refuse(&mut writer, "the token does not match");
        return None;
    }
    let ok = Obj::new()
        .str("type", "hello")
        .int("v", v as i64)
        .str("peer", name.to_string())
        .str("mode", mode.to_string())
        .set("ok", Value::Bool(true))
        .str("engine", env!("CARGO_PKG_VERSION"))
        .int("longest", LONGEST_MS as i64)
        .set("claims", Value::Bool(true))
        .set_if("confines", CONFINE.get().map(|_| Value::Bool(true)))
        .set_if("maxInflight", max.filter(|_| v == 2).map(|m| Value::Int(m as i64)))
        .build();
    if write_line(&mut writer, &ok).is_err() {
        return None;
    }
    Some((reader, writer, v))
}

/// One connection: the handshake, then calls until the driver closes it. A
/// version 1 driver's connection has one call at a time; a version 2 driver's
/// has as many as `max` (`serve_mux`).
fn serve(stream: TcpStream, token: Option<&str>, name: &str, graph: Option<Hosted>, max: Option<u64>) {
    let mode = if graph.is_some() { "graph" } else { "program" };
    let Some((reader, mut writer, v)) = handshake(stream, token, name, mode, max) else {
        return;
    };
    if v == 2 {
        return serve_mux(reader, writer, name, graph);
    }
    // A call runs for its own timeout; the socket's read timeout is the
    // handshake's and must not cut a long call short.
    let _ = reader.get_ref().set_read_timeout(None);
    // A reader of its own, so a `cancel` line is seen while a call runs: the
    // running program is stopped and answered, instead of the driver waiting
    // out its kill grace (P1). A cancel is kept by the call's id and never
    // cleared: it is a decision about a call, not a phase of one, so a cancel
    // that arrives before (or with) its call still reaches it (finding 1,
    // 0014). The wire dying is the one unconditional stop, as the socket
    // shutdown's fallback has always been.
    let (tx, rx) = std::sync::mpsc::channel::<Msg>();
    let cancels = Arc::new(Mutex::new(HashSet::new()));
    let dead = Arc::new(AtomicBool::new(false));
    let reader_cancels = cancels.clone();
    let reader_dead = dead.clone();
    // A hosted graph's engine waits on its own queue, so a cancel or a dead
    // wire ends that wait for it to look (decision 0020, S4c).
    let reader_graph = graph.clone();
    let inject_graph = graph.clone();
    let nudge = move || {
        if let Some(g) = &reader_graph {
            g.nudge();
        }
    };
    // Refused, this connection ends (its stream closes as the closure and the
    // writer drop): the driver's call fails at once.
    if host::spawn_thread("peer-read", move || {
        let mut reader = reader;
        loop {
            match read_line(&mut reader, WIRE_CAP) {
                Ok(line) => match json::parse(&line) {
                    Ok(msg) if msg.get("type").and_then(Value::as_str) == Some("call") => {
                        if tx.send(Msg::Call(msg)).is_err() {
                            break;
                        }
                    }
                    Ok(msg) if msg.get("type").and_then(Value::as_str) == Some("cancel") => {
                        if let Ok(mut ids) = reader_cancels.lock() {
                            ids.insert(wire_call_id(&msg));
                        }
                        nudge();
                        let _ = tx.send(Msg::Cancel);
                    }
                    // An injection at a source of the hosted file (decision
                    // 0020, S4c): the object a live producer writes, taken
                    // when the engine reads it, with no reply. One the
                    // engine cannot take is a line on the worker's stderr.
                    Ok(msg) if msg.get("type").and_then(Value::as_str) == Some("inject") && inject_graph.is_some() => {
                        let fields = match msg {
                            Value::Obj(members) => Value::Obj(members.into_iter().filter(|(k, _)| k != "type").collect()),
                            other => other,
                        };
                        match crate::run::live_input_of(fields) {
                            Ok(input) => inject_graph.as_ref().expect("checked").inject(input),
                            Err(why) => {
                                let _ = writeln!(std::io::stderr(), "refused an injection: {}", why);
                            }
                        }
                    }
                    _ => {
                        reader_dead.store(true, Ordering::SeqCst);
                        nudge();
                        let _ = tx.send(Msg::Eof);
                        break;
                    }
                },
                Err(_) => {
                    reader_dead.store(true, Ordering::SeqCst);
                    nudge();
                    let _ = tx.send(Msg::Eof);
                    break;
                }
            }
        }
    })
    .is_err()
    {
        return;
    }
    while let Ok(msg) = rx.recv() {
        match msg {
            Msg::Call(call) => {
                let id = wire_call_id(&call);
                // A call whose cancel is already in does not run: the check
                // and the reader's insert share the set's lock, so a cancel
                // recorded before this instant cannot be missed (0014, finding 1).
                if wire_cancelled(&cancels, &dead, id) {
                    // The call never ran: the outcome says so, and the driver
                    // reports an error for it, never an unknown (finding 8,
                    // 0014).
                    let reply = Obj::new()
                        .str("type", "done")
                        .int("id", id)
                        .set("out", cancelled_outcome(name))
                        .set("started", Value::Bool(false))
                        .build();
                    if write_or_hang_up(&mut writer, &reply).is_err() {
                        return;
                    }
                    continue;
                }
                let done = match &graph {
                    // One engine for the process (finding 3, 0014): this
                    // connection waits for its call, and the instance runs it
                    // beside the calls of other connections (0020, S4c).
                    Some(hosted) => execute_graph(hosted, &call, name, &cancels, &dead),
                    None => execute_program(&call, name, &cancels, &dead),
                };
                if write_or_hang_up(&mut writer, &done).is_err() {
                    return;
                }
            }
            Msg::Cancel => continue,
            Msg::Eof => return,
        }
    }
}

/// A version 2 connection (decision 0030, step 4): calls tagged with their
/// ids, each run on a thread of its own and answered when it is done, in any
/// order; `cancel` is a message about an id, kept as in version 1. A `calls`
/// line is the calls of one forward with the same input. The driver holds the
/// connection to its `maxInflight`, so this loop takes whatever it is sent.
fn serve_mux(mut reader: BufReader<TcpStream>, writer: TcpStream, name: &str, graph: Option<Hosted>) {
    let _ = reader.get_ref().set_read_timeout(None);
    let writer = Arc::new(Mutex::new(writer));
    let cancels = Arc::new(Mutex::new(HashSet::new()));
    let dead = Arc::new(AtomicBool::new(false));
    // The ids of calls taken and not finished: a cancel of any other id is for
    // a call that is over, and is not kept.
    let open = Arc::new(Mutex::new(HashSet::<i64>::new()));
    let nudge = |graph: &Option<Hosted>| {
        if let Some(g) = graph {
            g.nudge();
        }
    };
    let run = |call: Value| {
        let (writer, cancels, dead, graph, name) = (writer.clone(), cancels.clone(), dead.clone(), graph.clone(), name.to_string());
        let id = wire_call_id(&call);
        if let Ok(mut ids) = open.lock() {
            ids.insert(id);
        }
        let open = open.clone();
        let (refused_writer, refused_open, refused_cancels, is_graph) = (writer.clone(), open.clone(), cancels.clone(), graph.is_some());
        let refused_name = name.clone();
        let spawned = host::spawn_thread("peer-call-run", move || {
            let done = match &graph {
                Some(hosted) => execute_graph(hosted, &call, &name, &cancels, &dead),
                None => execute_program(&call, &name, &cancels, &dead),
            };
            if let Ok(mut ids) = open.lock() {
                ids.remove(&id);
            }
            if let Ok(mut ids) = cancels.lock() {
                ids.remove(&id);
            }
            if let Ok(mut w) = writer.lock() {
                let _ = write_or_hang_up(&mut w, &done);
            }
        });
        // No thread to run it: the driver is told now that the call never
        // ran, as it is for a call refused for its argv.
        if let Err(why) = spawned {
            let why = format!("peer {}: {}", refused_name, why);
            let out = if is_graph {
                Obj::new().str("kind", "inner").str("message", why).build()
            } else {
                outcome_json(&L0Out::Exit { code: 127, stderr: why })
            };
            let done = Obj::new()
                .str("type", "done")
                .int("id", id)
                .set("out", out)
                .set("started", Value::Bool(false))
                .build();
            if let Ok(mut ids) = refused_open.lock() {
                ids.remove(&id);
            }
            if let Ok(mut ids) = refused_cancels.lock() {
                ids.remove(&id);
            }
            if let Ok(mut w) = refused_writer.lock() {
                let _ = write_or_hang_up(&mut w, &done);
            }
        }
    };
    while let Ok(Ok(msg)) = read_line(&mut reader, WIRE_CAP).map(|l| json::parse(&l)) {
        match msg.get("type").and_then(Value::as_str) {
            Some("call") => run(msg),
            Some("holds") => {
                if let Ok(mut w) = writer.lock() {
                    let _ = write_or_hang_up(&mut w, &holds_here(&msg));
                }
            }
            Some("calls") => {
                let input = msg.get("input").cloned().unwrap_or(Value::Null);
                for t in msg.get("targets").and_then(Value::as_arr).unwrap_or(&[]) {
                    let mut fields: Vec<(String, Value)> =
                        vec![("type".into(), Value::Str("call".into())), ("input".into(), input.clone())];
                    if let Value::Obj(m) = t {
                        fields.extend(m.iter().cloned());
                    }
                    run(Value::Obj(fields));
                }
            }
            Some("cancel") => {
                let id = wire_call_id(&msg);
                // The check and the insert share the open set's lock, so a call
                // that finishes between them cannot leave its id behind.
                let kept = open.lock().is_ok_and(|o| {
                    let live = o.contains(&id);
                    if live {
                        if let Ok(mut ids) = cancels.lock() {
                            ids.insert(id);
                        }
                    }
                    live
                });
                if kept {
                    nudge(&graph);
                }
            }
            Some("inject") if graph.is_some() => {
                let fields = match msg {
                    Value::Obj(members) => Value::Obj(members.into_iter().filter(|(k, _)| k != "type").collect()),
                    other => other,
                };
                match crate::run::live_input_of(fields) {
                    Ok(input) => graph.as_ref().expect("checked").inject(input),
                    Err(why) => {
                        let _ = writeln!(std::io::stderr(), "refused an injection: {}", why);
                    }
                }
            }
            _ => break,
        }
    }
    // The wire is gone: what still runs for it is stopped.
    dead.store(true, Ordering::SeqCst);
    nudge(&graph);
}

/// What the connection's reader hands the serving thread.
enum Msg {
    Call(Value),
    Cancel,
    Eof,
}

/// A call's id on the wire (the driver sends one on every call and cancel).
fn wire_call_id(v: &Value) -> i64 {
    v.get("id").and_then(Value::as_i64).unwrap_or(0)
}

/// One connection of a serve host (decision 0013, P1): the driver sends
/// `serve_start` once, the worker spawns the program here — the same spawn a
/// local serve gets (3.2) — and relays the process's lines and its death
/// back, while the driver's lines go into its stdin. One connection is one
/// serve process for its whole life; the driver reconnects to restart.
fn serve_host_conn(stream: TcpStream, token: Option<&str>, name: &str) {
    let Some((mut reader, mut writer, _)) = handshake(stream, token, name, "serve", None) else {
        return;
    };
    // What a confined run asks first comes in as many lines as it needs, on a
    // connection of its own.
    let start = loop {
        let mut line = String::new();
        match BufRead::read_line(&mut reader, &mut line) {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        let Ok(start) = json::parse(&line) else {
            return;
        };
        if start.get("type").and_then(Value::as_str) != Some("holds") {
            break start;
        }
        if write_line(&mut writer, &holds_here(&start)).is_err() {
            return;
        }
    };
    // The handshake's read timeout covers the start line and no more: an idle
    // serve, or one at work on a long call, has nothing to say for as long as
    // it takes (#74). A driver that is gone is noticed by `watch_the_far_end`.
    let _ = reader.get_ref().set_read_timeout(None);
    if start.get("type").and_then(Value::as_str) != Some("serve_start") {
        return;
    }
    let argv: Vec<String> = start
        .get("argv")
        .and_then(Value::as_arr)
        .map(|a| a.iter().filter_map(|s| s.as_str().map(|s| s.to_string())).collect())
        .unwrap_or_default();
    let env: Vec<String> = start
        .get("env")
        .and_then(Value::as_arr)
        .map(|a| a.iter().filter_map(|s| s.as_str().map(|s| s.to_string())).collect())
        .unwrap_or_default();
    let cwd = cwd_here(start.get("cwd"));
    let hello = start.get("hello").and_then(Value::as_str).unwrap_or("").to_string();
    let node = start.get("node").and_then(Value::as_str).unwrap_or("serve").to_string();
    // The spawn is the local one: its own process group, stdin for the
    // engine's lines, stdout re-read as protocol lines, stderr kept for a
    // crash's head (6.1).
    let l1host = Arc::new(Mutex::new(host::Host::new()));
    let held = held_here(&start, argv, cwd.as_deref());
    let begun = held.as_ref().map_err(String::clone).and_then(|held| {
        let mut host = l1host.lock().expect("the serve's host");
        host.l1_begin(0, 1, &hello, held, cwd.as_deref(), &env, &[])
    });
    let gid = match begun {
        Ok(gid) => gid,
        Err(why) => {
            // A start that never began: the reply says so, the driver's
            // engine refuses or restarts for the reason it carries (3.2,
            // Appendix C), and this worker's stderr keeps the cause too (a
            // log line that cannot be written is dropped, never a panic).
            let reply = Obj::new()
                .str("type", "serve_start")
                .set("ok", Value::Bool(false))
                .str("error", why.clone())
                .build();
            let _ = write_line(&mut writer, &reply);
            let _ = writeln!(std::io::stderr(), "peer {}: serve {:?} did not start: {}", name, node, why);
            return;
        }
    };
    let ok = Obj::new().str("type", "serve_start").set("ok", Value::Bool(true)).build();
    if write_line(&mut writer, &ok).is_err() {
        stop_serve(&l1host, gid);
        return;
    }
    // The relay out: the process's lines and its death go back as they were
    // read — the first line as `ready` (its raw text; the engine validates it
    // exactly as it reads a program's stdout directly), the rest as `line`,
    // and the exit as `down` with the stderr head it left (6.1). Nothing is
    // re-classified here: 3.2's reading of a line is the engine's, not the
    // wire's.
    let eof = Arc::new(AtomicBool::new(false));
    let (relay_eof, relay_host) = (eof.clone(), l1host.clone());
    let mut relay_writer = match writer.try_clone() {
        Ok(w) => w,
        Err(_) => {
            stop_serve(&l1host, gid);
            return;
        }
    };
    // Refused, the serve is stopped and the connection closes. The `ok` of the
    // start is already sent, so the driver sees a lost connection before the
    // process's ready line, and reports the peer as away, once `stop_serve`
    // has returned.
    let (stop_host, stop_gid) = (l1host.clone(), gid);
    let relay = host::spawn_thread("peer-serve-relay", move || {
        let mut first = true;
        loop {
            if relay_eof.load(Ordering::SeqCst) {
                return;
            }
            // The host mutex is held for the poll alone, never for the wait:
            // a relay that slept a 50 ms tick holding it starved the wire
            // reader's own l1_send behind the same mutex for tens of seconds
            // (the relay re-acquires within microseconds of letting go, and
            // the runner wins the lock race against the parked waiter). A
            // millisecond tick, then a sleep with the lock released: a line
            // reaches the process at most a tick or two later, and the wire
            // reader always gets its turn.
            let tick = host::clock_ms().saturating_add(1);
            let Some(msg) = relay_host.lock().expect("the serve's host").pump(Some(tick)) else {
                host::sleep_ms(5);
                continue;
            };
            let kind = if first { "ready" } else { "line" };
            let wire = match msg.ev {
                host::Ev::L1Line { line, .. } => match line {
                    host::Line::Obj(v) => Some(Obj::new().str("type", kind).str("text", json::write(&v)).build()),
                    host::Line::Text(t) => Some(Obj::new().str("type", kind).str("text", t).set("junk", Value::Bool(true)).build()),
                    host::Line::Overlong => Some(Obj::new().str("type", kind).set("overlong", Value::Bool(true)).build()),
                },
                host::Ev::L1Down { exited, .. } => {
                    let head = relay_host.lock().expect("the serve's host").l1_stderr_head(0, 1);
                    let done = Obj::new()
                        .str("type", "down")
                        .set("exited", Value::Bool(exited))
                        .str("stderr", head)
                        .build();
                    let _ = write_or_hang_up(&mut relay_writer, &done);
                    return;
                }
                _ => None,
            };
            if let Some(w) = wire {
                first = false;
                // The wire is gone, or the driver stopped reading: what it
                // would read next is not whole. Both ends hear of it: the
                // driver's engine has the death it needs, and the loop below
                // stops the program, which nobody relays any more.
                if write_or_hang_up(&mut relay_writer, &w).is_err() {
                    return;
                }
            }
        }
    });
    if relay.is_err() {
        stop_serve(&stop_host, stop_gid);
        return;
    }
    // The driver's lines into the process's stdin, one at a time. The wire's
    // EOF is the shutdown of 3.2 (the run ended, or cut this serve): stdin
    // closed first, then term and kill for whatever stayed (6.3).
    loop {
        let mut line = String::new();
        match BufRead::read_line(&mut reader, &mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let Ok(msg) = json::parse(&line) else {
            continue;
        };
        match msg.get("type").and_then(Value::as_str) {
            Some("line") => {
                if let Some(text) = msg.get("text").and_then(Value::as_str) {
                    l1host.lock().expect("the serve's host").l1_send(0, 1, text.to_string());
                }
            }
            // Version 2: signals with one set of fields, each its own `re`
            // and entry, as the lines the program would have read.
            Some("signals") => {
                let common = msg.get("common").and_then(Value::as_str).unwrap_or("");
                for t in msg.get("targets").and_then(Value::as_arr).unwrap_or(&[]) {
                    let re = t.get("re").and_then(Value::as_u64).unwrap_or(0);
                    let entry = t.get("as").and_then(Value::as_str);
                    if let Some(text) = signal_line(re, entry, t.get("args"), common) {
                        l1host.lock().expect("the serve's host").l1_send(0, 1, text);
                    }
                }
            }
            _ => break, // the connection stops carrying what this serve reads
        }
    }
    eof.store(true, Ordering::SeqCst);
    stop_serve(&l1host, gid);
}

/// The end of a hosted serve whose connection is gone: stdin closed (the
/// shutdown of 3.2), then SIGTERM, and SIGKILL one grace later for whatever
/// stayed — the same end a run gives its own serve processes (6.3).
fn stop_serve(l1host: &Mutex<host::Host>, gid: i32) {
    l1host.lock().expect("the serve's host").l1_close(0, 1);
    let mut deadline = host::clock_ms().saturating_add(host::GRACE_MS);
    while host::clock_ms() < deadline && host::group_alive(gid) {
        std::thread::sleep(Duration::from_millis(50));
    }
    if host::group_alive(gid) {
        host::term_group(gid);
    }
    deadline = host::clock_ms().saturating_add(host::GRACE_MS);
    while host::clock_ms() < deadline && host::group_alive(gid) {
        std::thread::sleep(Duration::from_millis(50));
    }
    if host::group_alive(gid) {
        host::kill_group(gid);
    }
}

/// Whether this call's cancel is already in, or the wire is gone. The set is
/// the reader's and the executors' only shared state, so a cancel is recorded
/// or read in one order: the final check before a spawn cannot miss a cancel
/// that arrived before it (0014, finding 1).
fn wire_cancelled(ids: &Mutex<HashSet<i64>>, dead: &AtomicBool, id: i64) -> bool {
    if dead.load(Ordering::SeqCst) {
        return true;
    }
    ids.lock().map(|ids| ids.contains(&id)).unwrap_or(false)
}

/// The outcome of a call refused because its cancel is already in: the same
/// classification a cancelled run reports (the driver's cut machinery owns the
/// call's end; the reply only releases the connection).
fn cancelled_outcome(name: &str) -> Value {
    outcome_json(&L0Out::Signal {
        num: 9,
        stderr: format!("peer {}: the driver cancelled the call", name),
    })
}

/// A program worker's cap (decision 0021, `peer --at-once <n>`): at most `n`
/// programs at once, the rest waiting in arrival order. One per process.
static GATE: std::sync::OnceLock<Gate> = std::sync::OnceLock::new();

struct Gate {
    cap: u64,
    st: Mutex<GateSt>,
    freed: std::sync::Condvar,
}

#[derive(Default)]
struct GateSt {
    live: u64,
    next: u64,
    waiting: std::collections::VecDeque<u64>,
}

/// One place under the cap, given back when it is dropped.
struct Place(&'static Gate);

impl Drop for Place {
    fn drop(&mut self) {
        if let Ok(mut st) = self.0.st.lock() {
            st.live -= 1;
        }
        self.0.freed.notify_all();
    }
}

impl Gate {
    fn new(cap: u64) -> Gate {
        Gate {
            cap,
            st: Mutex::new(GateSt::default()),
            freed: std::sync::Condvar::new(),
        }
    }

    /// Wait for a place, first come first served. `None` when `cancelled`
    /// turned true first (it is polled at the pump's 50 ms tick).
    fn enter(&'static self, cancelled: impl Fn() -> bool) -> Option<Place> {
        let mut st = self.st.lock().ok()?;
        let ticket = st.next;
        st.next += 1;
        st.waiting.push_back(ticket);
        loop {
            if st.waiting.front() == Some(&ticket) && st.live < self.cap {
                st.waiting.pop_front();
                st.live += 1;
                drop(st);
                // The next in line may fit too.
                self.freed.notify_all();
                return Some(Place(self));
            }
            if cancelled() {
                st.waiting.retain(|&t| t != ticket);
                drop(st);
                self.freed.notify_all();
                return None;
            }
            st = self.freed.wait_timeout(st, Duration::from_millis(50)).ok()?.0;
        }
    }
}

/// Run one program call here, in this host's code: the same spawn, the same
/// 1 MiB cap, the same settle and the same classification a local call gets.
fn execute_program(call: &Value, name: &str, cancels: &Mutex<HashSet<i64>>, dead: &AtomicBool) -> Value {
    let id = wire_call_id(call);
    // `started` says whether the program was ever spawned: a call refused for
    // its argv, for a cancel already in, or by the spawn itself never ran,
    // and the driver reports an error for it, never an unknown (finding 8,
    // 0014).
    let reply = |out: Value, started: bool| {
        Obj::new()
            .str("type", "done")
            .int("id", id)
            .set("out", out)
            .set("started", Value::Bool(started))
            .build()
    };
    let argv: Vec<String> = call
        .get("argv")
        .and_then(Value::as_arr)
        .map(|a| a.iter().filter_map(|s| s.as_str().map(|s| s.to_string())).collect())
        .unwrap_or_default();
    if argv.is_empty() {
        return reply(
            outcome_json(&L0Out::Exit {
                code: 127,
                stderr: format!("peer {}: the call names no program", name),
            }),
            false,
        );
    }
    let env: Vec<String> = call
        .get("env")
        .and_then(Value::as_arr)
        .map(|a| a.iter().filter_map(|s| s.as_str().map(|s| s.to_string())).collect())
        .unwrap_or_default();
    let cwd = cwd_here(call.get("cwd"));
    let input = call.get("input").and_then(Value::as_str).unwrap_or("");
    let timeout = call.get("timeout").and_then(Value::as_u64).unwrap_or(30_000).min(LONGEST_MS);
    // The spawn is the point of no return: a cancel already in for this id
    // stops the call here, with the check ordered against the reader's insert
    // (0014 finding 1). A cancel that arrives after this instant is caught by
    // the pump below, before the program can finish.
    if wire_cancelled(cancels, dead, id) {
        return reply(cancelled_outcome(name), false);
    }
    // The worker's cap (decision 0021): the call waits here for a place, in
    // the order it arrived, and holds it until its group is gone. A cancel
    // that arrives while it waits ends the wait, and the program never ran.
    let _place = match GATE.get() {
        None => None,
        Some(gate) => match gate.enter(|| wire_cancelled(cancels, dead, id)) {
            Some(place) => Some(place),
            None => return reply(cancelled_outcome(name), false),
        },
    };
    let mut host = host::Host::new();
    let held = held_here(call, argv, cwd.as_deref()).map(|held| held.claiming(call.get("claims").and_then(Value::as_bool) == Some(true)));
    let begun = held
        .as_ref()
        .map_err(String::clone)
        .and_then(|held| host.l0_begin(0, held, cwd.as_deref(), &env, &[], input.as_bytes()));
    if let Err(why) = begun {
        return reply(outcome_json(&L0Out::Exit { code: 127, stderr: why }), false);
    }
    // The worker's backstop: the engine's timeout owns the call, so a program
    // still alive past it is work nobody will report — it is killed here.
    let due = host::clock_ms().saturating_add(timeout).saturating_add(BACKSTOP_MS);
    // The pump's cap is the cancel's poll: a 50 ms tick is the worst delay
    // between the driver's `cancel` and the program's SIGTERM.
    let mut cancelled = false;
    let mut used = None;
    let out = loop {
        let tick = host::clock_ms().saturating_add(50).min(due);
        if let Some(m) = host.pump(Some(tick)) {
            if let host::Ev::L0Done { out, used: said, .. } = m.ev {
                used = said;
                break Some(out);
            }
            continue;
        }
        if wire_cancelled(cancels, dead, id) {
            cancelled = true;
            break None;
        }
        if host::clock_ms() >= due {
            break None;
        }
    };
    let out = match out {
        Some(out) => out,
        None => {
            if let Some(gid) = host.l0_gid(0) {
                host::term_group(gid);
                host::kill_group(gid);
            }
            L0Out::Signal {
                num: 9,
                stderr: if cancelled {
                    format!("peer {}: the driver cancelled the call", name)
                } else {
                    format!("peer {}: the call outlived its timeout", name)
                },
            }
        }
    };
    // The call is over, and what its program left in the group ends with it
    // (decision 0001), as does a program whose output was too long (6.3).
    if let Some(gid) = host.l0_gid(0) {
        host::kill_group(gid);
    }
    let mut done = reply(outcome_json(&out), true);
    if let (Value::Obj(fields), Some(used)) = (&mut done, used) {
        fields.push(("used".into(), used));
    }
    done
}

/// Answer one wire call for the hosted graph (finding 3, 0014): the wire's
/// pre-checks — a cancel already in, the input's JSON — then the instance's
/// ONE engine. The engine was planted for the process, so this per-call shape
/// keeps only the call's own shape: the boundary's answer is the inside's
/// `exit` (2.6 step 2), a quiet inside (step 3), the boundary's `inner` for a
/// failure (the inside's cause on stderr only, sealing), a cut's signal.
fn execute_graph(hosted: &Hosted, call: &Value, name: &str, cancels: &Arc<Mutex<HashSet<i64>>>, dead: &Arc<AtomicBool>) -> Value {
    let id = call.get("id").and_then(Value::as_i64).unwrap_or(0);
    // The flag rides the wire for uniformity; the composed boundary reports
    // `inner` failures, which 6.1 keeps an error whatever started.
    let reply = |out: Value, started: bool| {
        Obj::new()
            .str("type", "done")
            .int("id", id)
            .set("out", out)
            .set("started", Value::Bool(started))
            .build()
    };
    let inner = |why: String, started: bool| reply(Obj::new().str("kind", "inner").str("message", why).build(), started);
    // A call whose cancel is already in never reaches the instance (finding
    // 1, 0014). Nothing ran, and the reply says so (finding 8, 0014); a
    // graph's other replies need no flag — the composed boundary reports an
    // `inner` failure, which 6.1 keeps an error whatever started.
    if wire_cancelled(cancels, dead, id) {
        return reply(cancelled_outcome(name), false);
    }
    let text = call.get("input").and_then(Value::as_str).unwrap_or("");
    let payload = match json::parse(text) {
        Ok(v) => v,
        Err(e) => return inner(format!("the call's input is not JSON ({})", e), false),
    };
    let timeout = call.get("timeout").and_then(Value::as_u64).unwrap_or(30_000).min(LONGEST_MS);
    // The wire's cancel, as the engine's loop reads it one step at a time:
    // the decision is this call's id (a cancel held for another call never
    // cuts this one), recorded by the connection's reader.
    let (cut_ids, cut_dead) = (cancels.clone(), dead.clone());
    let cut = Box::new(move || wire_cancelled(&cut_ids, &cut_dead, id));
    // Sealing (2.6): the inside's cause stays on the worker's stderr, and
    // the boundary says only what a composed neuron says. A log line that
    // cannot be written is dropped: a closed stderr pipe must not take the
    // connection (and the call) down with it.
    let what = hosted.net_name.clone();
    let why_logged = |why: String| {
        let _ = writeln!(std::io::stderr(), "peer {}: graph {:?} failed: {}", name, what, why);
        inner("no answer: an inner neuron failed".to_string(), true)
    };
    match hosted.call(payload, timeout, cut) {
        GraphOut::Answer(payload) => reply(Obj::new().str("kind", "answer").set("payload", payload).build(), true),
        GraphOut::Quiet => reply(Obj::new().str("kind", "quiet").build(), true),
        GraphOut::Failed(why) => why_logged(why.unwrap_or_else(|| "an inner neuron failed".to_string())),
        GraphOut::TimedOut => why_logged(format!(
            "the graph did not settle within {} ms",
            timeout.saturating_add(BACKSTOP_MS)
        )),
        // The cut was the wire's (the driver's own cut of the call): the
        // same classification a cancelled run reports, and the driver owns
        // the call's end — the reply only releases the connection.
        GraphOut::Cancelled => reply(cancelled_outcome(name), true),
    }
}

/// A level 0 outcome as one wire object: the classification the engine applies,
/// not the raw streams, so both sides of the wire agree on what happened.
fn outcome_json(out: &L0Out) -> Value {
    match out {
        L0Out::Answer(v) => Obj::new().str("kind", "answer").set("payload", v.clone()).build(),
        L0Out::Quiet => Obj::new().str("kind", "quiet").build(),
        L0Out::Junk(text) => Obj::new().str("kind", "junk").str("text", text.clone()).build(),
        L0Out::Exit { code, stderr } => Obj::new()
            .str("kind", "exit")
            .int("code", *code as i64)
            .str("stderr", stderr.clone())
            .build(),
        L0Out::Signal { num, stderr } => Obj::new()
            .str("kind", "signal")
            .int("num", *num as i64)
            .str("stderr", stderr.clone())
            .build(),
        L0Out::Overlong => Obj::new().str("kind", "overlong").build(),
        L0Out::Inner(msg) => Obj::new().str("kind", "inner").str("message", msg.clone()).build(),
    }
}

fn outcome_of_json(v: &Value) -> Result<L0Out, String> {
    let kind = v.get("kind").and_then(Value::as_str).ok_or("no `kind`")?;
    let stderr = || v.get("stderr").and_then(Value::as_str).unwrap_or("").to_string();
    Ok(match kind {
        "answer" => L0Out::Answer(v.get("payload").cloned().ok_or("no `payload`")?),
        "quiet" => L0Out::Quiet,
        "junk" => L0Out::Junk(v.get("text").and_then(Value::as_str).unwrap_or("").to_string()),
        "exit" => L0Out::Exit {
            code: v.get("code").and_then(Value::as_i64).unwrap_or(1) as i32,
            stderr: stderr(),
        },
        "signal" => L0Out::Signal {
            num: v.get("num").and_then(Value::as_i64).unwrap_or(9) as i32,
            stderr: stderr(),
        },
        "overlong" => L0Out::Overlong,
        "inner" => L0Out::Inner(
            v.get("message")
                .and_then(Value::as_str)
                .unwrap_or("no answer: an inner neuron failed")
                .to_string(),
        ),
        other => return Err(format!("unknown kind '{}'", other)),
    })
}

// -- The small pieces of the wire --------------------------------------------

/// A peer name: the network file's id rule ([A-Za-z][A-Za-z0-9_-]{0,63}).
fn id_ok(s: &str) -> bool {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() => {}
        _ => return false,
    }
    s.len() <= 64 && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// A token: 16 to 128 hex characters (8 to 64 bytes of shared secret), the
/// shape the desk's 128-bit token already has.
fn token_ok(s: &str) -> bool {
    (16..=128).contains(&s.len()) && s.len().is_multiple_of(2) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Constant-time comparison, as the desk's token check is: the time it takes
/// says nothing about how much of a guess was right.
fn token_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for i in 0..a.len() {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

/// `host:port`, with the `tcp://` scheme allowed and ignored (the only one
/// there is: a std-only crate has no TLS).
fn parse_address(s: &str) -> Result<(String, u16), String> {
    let bare = s.strip_prefix("tcp://").unwrap_or(s);
    let Some((host, port)) = bare.rsplit_once(':') else {
        return Err(format!("`address` '{}' is not host:port", s));
    };
    if host.is_empty() {
        return Err(format!("`address` '{}' names no host", s));
    }
    let port: u16 = port.parse().map_err(|_| format!("`address` '{}' has no port", s))?;
    if port == 0 {
        return Err(format!("`address` '{}' names port 0", s));
    }
    Ok((host.to_string(), port))
}

/// One line, its newline stripped, never more than `cap` bytes.
fn read_line(r: &mut BufReader<TcpStream>, cap: usize) -> Result<String, String> {
    let mut buf = Vec::new();
    let n = (&mut *r)
        .take(cap as u64 + 1)
        .read_until(b'\n', &mut buf)
        .map_err(|e| format!("the wire failed ({})", e))?;
    if n == 0 {
        return Err("the peer closed the connection".into());
    }
    if buf.len() > cap {
        return Err("a wire line is over its cap".into());
    }
    if buf.last() == Some(&b'\n') {
        buf.pop();
    }
    String::from_utf8(buf).map_err(|_| "a wire line is not UTF-8".into())
}

fn write_line(w: &mut TcpStream, v: &Value) -> Result<(), String> {
    let mut line = json::write(v);
    line.push('\n');
    w.write_all(line.as_bytes())
        .and_then(|_| w.flush())
        .map_err(|e| format!("the wire failed ({})", e))
}

/// A worker's line to a driver that is owed it. One that cannot be written
/// ends the connection for both ends, whoever else holds the socket: the
/// driver would wait for the rest of it, or take what follows for something
/// else.
fn write_or_hang_up(w: &mut TcpStream, v: &Value) -> Result<(), String> {
    let wrote = write_line(w, v);
    if wrote.is_err() {
        let _ = w.shutdown(std::net::Shutdown::Both);
    }
    wrote
}

fn refuse(w: &mut TcpStream, why: &str) {
    let v = Obj::new()
        .str("type", "hello")
        .int("v", 1)
        .set("ok", Value::Bool(false))
        .str("error", why)
        .build();
    let _ = write_line(w, &v);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A peers file that does not load is said beside a placed file that is
    /// absent: the worker's refusal names both (decision 0038).
    #[test]
    fn a_hosted_file_says_its_peers_file_did_not_load() {
        let dir = std::env::temp_dir().join(format!("an-badpeers-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a dir");
        let file = dir.join("outer.json");
        std::fs::write(
            &file,
            r#"{"version": 0, "name": "o", "neurons": [{"id": "g", "network": "gone.json"}], "entry": "g", "exit": "g"}"#,
        )
        .expect("a file");
        let bad = dir.join("peers.json");
        std::fs::write(&bad, "{not json").expect("a file");
        let why = Graph::open(file.to_str().expect("a path"), bad.to_str()).err().expect("refused");
        let _ = std::fs::remove_dir_all(&dir);
        assert!(why.contains("cannot read"), "{why}");
        assert!(why.contains("the peers file did not load either"), "{why}");
    }

    /// A hosted graph planted again after its engine panicked (`--replant`,
    /// #88): the call that was in fails, its serve state is new, and the next
    /// call is answered by the new instance, woken by its own post.
    #[test]
    fn a_replanted_graph_answers_after_its_engine_panicked() {
        let dir = std::env::temp_dir().join(format!("an-replant-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a dir");
        let file = dir.join("inner.json");
        std::fs::write(
            &file,
            r#"{"version": 0, "name": "inner",
              "neurons": [{"id": "entry", "run": ["/bin/cat"]},
                          {"id": "exit", "run": ["/bin/sh", "-c", "read line; printf '{\"tagged\":%s}' \"$line\""]}],
              "links": [{"from": "entry", "to": "exit"}], "entry": "entry", "exit": "exit"}"#,
        )
        .expect("the file");
        let g = Graph::open(file.to_str().expect("a path"), None).expect("the graph");
        let h = Hosted::boot(g, None, None, None, OnPanic::Replant, "t");
        let call = |v: Value| h.call(v, 10_000, Box::new(|| false));
        assert!(matches!(call(Value::Int(1)), GraphOut::Answer(v) if json::write(&v) == r#"{"tagged":1}"#));
        let panicked = call(Value::Str(PANIC_FOR_A_TEST.to_string()));
        assert!(
            matches!(&panicked, GraphOut::Failed(Some(why)) if why == "the graph's engine is gone"),
            "{panicked:?}"
        );
        let after = call(Value::Int(2));
        assert!(
            matches!(&after, GraphOut::Answer(v) if json::write(v) == r#"{"tagged":2}"#),
            "{after:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A replanted graph reads its journal again (4.5.2): the deposit the first
    /// engine wrote is carried by the second, whose own deposit then stores 2.
    #[test]
    fn a_replanted_graph_carries_what_the_last_engine_journalled() {
        let dir = std::env::temp_dir().join(format!("an-replant-journal-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a dir");
        let file = dir.join("vault.json");
        std::fs::write(
            &file,
            r#"{"version": 0, "name": "vault",
              "neurons": [{"id": "vault", "run": ["/bin/sh", "-c", "read line; printf '{\"place\":\"p\",\"amount\":1}'"]}],
              "links": [], "entry": "vault", "exit": "vault",
              "ground": {"deposit": {"on": "place", "add": "amount"}}}"#,
        )
        .expect("the file");
        let g = Graph::open(file.to_str().expect("a path"), None).expect("the graph");
        let path = dir.join("vault.journal");
        let journal = crate::journal::Journal::open(path.to_str().expect("a path"), &g.net).expect("the journal");
        let h = Hosted::boot(g, None, None, Some(journal), OnPanic::Replant, "t");
        let call = |v: Value| h.call(v, 10_000, Box::new(|| false));
        assert!(matches!(call(Value::Int(1)), GraphOut::Answer(_)));
        assert!(matches!(call(Value::Str(PANIC_FOR_A_TEST.to_string())), GraphOut::Failed(_)));
        assert!(matches!(call(Value::Int(2)), GraphOut::Answer(_)));
        let text = std::fs::read_to_string(&path).expect("the journal");
        let last = text.lines().rfind(|l| l.contains("\"ground\"")).expect("a ground line");
        assert!(last.contains("\"v\":2"), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A worker whose system refuses the thread of a call answers the driver
    /// at once: the call never ran, and the driver is not left to its timeout.
    #[test]
    fn a_call_whose_thread_is_refused_is_answered_not_started() {
        let marker = std::env::temp_dir().join(format!("an-refused-call-{}", std::process::id()));
        let _ = std::fs::remove_file(&marker);
        let listener = TcpListener::bind("127.0.0.1:0").expect("a listener");
        let addr = listener.local_addr().expect("its address");
        let worker = std::thread::spawn(move || {
            let _refuse = host::refusal::refuse("peer-call-run");
            let (stream, _) = listener.accept().expect("the driver");
            serve_mux(BufReader::new(stream.try_clone().expect("a clone")), stream, "t", None);
        });
        let mut driver = TcpStream::connect(addr).expect("the worker");
        driver.set_read_timeout(Some(Duration::from_secs(5))).expect("a timeout");
        let script = format!("touch {}", marker.display());
        let call = Obj::new()
            .str("type", "call")
            .int("id", 7)
            .set(
                "argv",
                Value::Arr(["/bin/sh", "-c", &script].map(|a| Value::Str(a.into())).to_vec()),
            )
            .str("input", "1")
            .int("timeout", 5000)
            .build();
        write_line(&mut driver, &call).expect("the call");
        let mut reader = BufReader::new(driver.try_clone().expect("a clone"));
        let done = read_line(&mut reader, WIRE_CAP).expect("an answer, not a wait");
        let done = json::parse(&done).expect("JSON");
        assert_eq!(done.get("id").and_then(Value::as_i64), Some(7));
        assert_eq!(done.get("started"), Some(&Value::Bool(false)));
        let out = json::write(done.get("out").expect("an outcome"));
        assert!(
            out.contains("exit") && out.contains("127") && out.contains("refused a thread"),
            "{out}"
        );
        drop(reader);
        let _ = driver.shutdown(std::net::Shutdown::Both);
        worker.join().expect("the worker ends");
        assert!(!marker.exists(), "the program ran");
    }
}
