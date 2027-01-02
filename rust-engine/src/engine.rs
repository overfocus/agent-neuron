// The engine (SPEC sections 4-11), in one event loop, on either host.
//
// The event core never reads a clock and never touches the world: time is a
// count of milliseconds and every event comes out of one queue of wake-ups, in
// the order they were set (SPEC 6.2 rule 1). On the scripted host of
// CONFORMANCE 5 (the fixtures), programs are plans: a call's entry says when it
// ends and what it writes, and the wake-ups deliver those promises. On the real
// host (`host.rs`, the `run` command), programs are processes: the host starts
// them, reads their streams, and delivers what happened with the time it read
// it; the engine consumes those events at the same points (a reply line, a
// ready line, a ping's pong, a process's exit) and arms only its own wake-ups
// (timeouts, graces, restarts, pings).
//
// Structure: `plant` loads the network file(s) into one forest of instances
// (the outer network, then every composed file it names, one instance per
// `network` entry); `start_serves` starts every serve program and computes time
// zero (CONFORMANCE 4.2); `run` arms the injections (set before the run sets
// anything of its own, CONFORMANCE 4.1) and processes wake-ups until the run is
// over or the queue is empty (SPEC 6.2 rule 6). Events are `json::Value`s with
// opaque string ids; the runner renormalises both lists by first appearance.
// Events of the outer instance are reported; the inside of a composed neuron is
// discarded (sealing, SPEC 2.6). A call's reply wake-up is armed before its
// timeout, so a reply due at the timeout instant wins (SPEC 6.2 rule 7); every
// other same-instant order falls out of the arm order. On the real host an
// event's time is when the host read it, so a reply that made it to the queue
// by its timeout instant goes first (`Engine::ended_by`).
use crate::fixture::{CallEntry, Input, Prog, Rule, Units};
use crate::host::{self, Host, Line};
use crate::json::{self, FiniteFloat, Obj, Value};
use crate::net::{Ground, Kind, NetFiles, Network};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap, HashMap, HashSet};
use std::path::PathBuf;
use std::time::Duration;

/// The ground as the engine runs it (SPEC 4.5, decision 0012): the section of
/// the one network file that may declare it (2.6 refuses a composed one, so
/// there is at most one per run), the per-place state — a value and the
/// instant of its last write, an unwritten place reading 0 — and the one
/// 32-bit state of the pinned generator, seeded once by `ground.seed` here at
/// the plant and advanced one word per omitted-`to` reply.
struct GroundState {
    deposit: Option<crate::net::GroundDeposit>,
    evaporate: f64,
    select: bool,
    base: f64,
    power: f64,
    /// Place -> (value, instant of the last write). A read never changes an
    /// entry; a write stores the old value aged to its instant plus the
    /// amount (4.5).
    places: HashMap<String, (f64, i64)>,
    rng: u32,
}

impl GroundState {
    fn of(g: &Ground) -> GroundState {
        GroundState {
            deposit: g.deposit.clone(),
            evaporate: g.evaporate,
            select: g.select,
            base: g.base,
            power: g.power,
            places: HashMap::new(),
            // The generator is 32-bit: the seed rides its low 32 bits, the
            // same place the first add's wrap lands (4.5).
            rng: (g.seed as u64 & 0xFFFF_FFFF) as u32,
        }
    }

    /// The effective value of one entry at `t` (4.5): the stored value aged
    /// by `evaporate` a second since its write. Ageing for both a write (the
    /// old value, before the amount adds) and a read.
    fn effective(&self, (v, at): (f64, i64), t: i64) -> f64 {
        v * (-self.evaporate * (t - at) as f64 / 1000.0).exp()
    }
}

/// The staleness and sealing scope of a signal and the work it starts: the
/// outer instance is one scope; a composed neuron's inside is one scope per
/// call, so one call can never cut another (SPEC 2.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct ScopeKey(u32, usize);

/// A payload as the engine carries it: a JSON value or a text payload (a JSON
/// string is text: the one lossy spot, SPEC 7.2).
#[derive(Debug, Clone)]
pub(crate) enum PVal {
    Json(Value),
    Text(String),
}

impl PVal {
    /// The payload as a trace event carries it (7.2, TRACE.md): the whole
    /// value up to 2000 characters; a longer one is cut to its first 2000 and
    /// marked `truncated` (a JSON's preview stands in for its `data`). The
    /// run's printed answers carry the whole one (9.1, `as_full`).
    fn shaped(&self) -> Value {
        match self {
            PVal::Json(v) if json::fits_in(v, TRACE_PAYLOAD_CAP) => {
                // Surely no longer than the cap in bytes, so in characters:
                // whole, and not written out to be measured.
                Obj::new().str("type", "json").set("data", v.clone()).build()
            }
            PVal::Json(v) => {
                // Only the start is needed: past 4 bytes a character of the
                // cap, the text is surely longer than the cap, and its first
                // cap characters are the preview. A long answer is not
                // written whole for each event that shows it.
                let (text, whole) = json::write_upto(v, 4 * TRACE_PAYLOAD_CAP);
                if !whole || text.chars().count() > TRACE_PAYLOAD_CAP {
                    Obj::new()
                        .str("type", "json")
                        .str("preview", cut_chars(&text, TRACE_PAYLOAD_CAP))
                        .set("truncated", Value::Bool(true))
                        .build()
                } else {
                    Obj::new().str("type", "json").set("data", v.clone()).build()
                }
            }
            PVal::Text(s) => {
                if s.chars().count() > TRACE_PAYLOAD_CAP {
                    Obj::new()
                        .str("type", "text")
                        .str("text", cut_chars(s, TRACE_PAYLOAD_CAP))
                        .set("truncated", Value::Bool(true))
                        .build()
                } else {
                    Obj::new().str("type", "text").str("text", s.clone()).build()
                }
            }
        }
    }

    /// The whole value, as the run's answers carry it (the trace cuts long
    /// payloads; the run prints the whole one, TRACE.md and 9.1).
    pub(crate) fn as_full(&self) -> Value {
        match self {
            PVal::Json(v) => v.clone(),
            PVal::Text(s) => Value::Str(s.clone()),
        }
    }

    /// The bare value a program receives (SPEC 3.1); a text payload arrives as
    /// a JSON string.
    fn as_json_raw(&self) -> Value {
        match self {
            PVal::Json(v) => v.clone(),
            PVal::Text(s) => Value::Str(s.clone()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WKind {
    Run,
    Serve,
    Human,
    Composed,
    /// An `http` neuron's one call: the request runs on a worker of the client's pool (3.3);
    /// the engine's timeout and staleness cancel it.
    Http,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WSt {
    Held,
    Queued,
    Running,
}

/// Work: one input at one neuron until its reply (SPEC 1); a held input is
/// work waiting. `done` waits for the bookkeeping too: a cut level 0 call is
/// finished when its process group is gone, a cut level 1 call when its slot is
/// free (SPEC 6.2 rule 6).
struct Work {
    node: usize,
    sig: u64,
    trace: u64,
    kind: WKind,
    st: WSt,
    done: bool,
    /// The drop of the staleness cut was already reported (a threshold call
    /// reports one drop, for the crossing input).
    cut: bool,
    /// For a threshold call: the consumed held works, in arrival order.
    inputs: Vec<usize>,
    /// Level 1: the `re` of the answer. Level 0: the group index.
    re: u64,
    l0: Option<usize>,
    /// The matched call entry, when the program has started.
    entry: Option<CallEntry>,
    /// Effects: a started call is marked, never cut (11.2).
    stale_marked: bool,
    /// The outcome's event is out: a further event of the same call (a real
    /// process dying after its timeout, say) reports nothing; the commit of
    /// such a call still waits for its program to be over (10.4).
    reported: bool,
    /// Budget: the pool this work reserved from.
    pool: Option<u64>,
    /// What the call's program says it used, judged and believed (10.4).
    used: Option<Units>,
    reserved: bool,
    committed: bool,
    reserve_at: u64,
    /// Level 1: when the call began to wait for a process or a slot.
    queued_at: u64,
    /// Composed call: the inner root signal, its failure flag, whether `exit`
    /// has replied.
    inner_root: Option<u64>,
    /// The instance a composed call runs in: the neuron's, or the call's own
    /// for a team (2.12).
    inner_inst: Option<u32>,
    fail_inner: bool,
    exit_replied: bool,
    /// Composed effect call (11.5): an effect inside it has started. From
    /// then on staleness marks the call and never cuts it, and its failures
    /// are `unknown`.
    effect_started: bool,
    /// Which attempt of its call this is, from 1 (`retry`, SPEC 2.4).
    attempt: u64,
    /// `http`: the request's index in the engine's `https`.
    http: Option<usize>,
    /// `human` on the real host: the desk item of the question.
    desk: Option<String>,
}

/// The commits of one pool.
#[derive(Default)]
struct Books {
    /// Calls that reserved and have not committed.
    open: usize,
    /// A commit took a claim, and one took a reservation that was not 0.
    measured: bool,
    estimated: bool,
    spent: Units,
}

/// What an object of units to whole numbers claims against `cost`: each unit of
/// the cost, a unit it leaves out at its reservation. `None` is no claim: not
/// such an object, an empty one, or one that names a unit the cost has not.
fn claim_of(said: &Value, cost: &Units) -> Option<Units> {
    let Value::Obj(fields) = said else { return None };
    let whole = |v: &Value| v.as_u64().filter(|n| *n < 1 << 53).map(|n| n as i64);
    let ok = |(u, v): &(String, Value)| whole(v).is_some() && cost.iter().any(|(cu, _)| cu == u);
    if fields.is_empty() || !fields.iter().all(ok) {
        return None;
    }
    let amount = |u: &str| fields.iter().find(|(f, _)| f == u).and_then(|(_, v)| whole(v));
    Some(cost.iter().map(|(u, held)| (u.clone(), amount(u).unwrap_or(*held))).collect())
}

impl Work {
    /// What a let-go record reads as: done, its trace forgotten, emptied.
    fn ghost() -> Work {
        Work {
            node: usize::MAX,
            sig: u64::MAX,
            trace: u64::MAX,
            kind: WKind::Run,
            st: WSt::Running,
            done: true,
            cut: false,
            inputs: Vec::new(),
            re: 0,
            l0: None,
            entry: None,
            stale_marked: false,
            reported: true,
            pool: None,
            used: None,
            reserved: false,
            committed: true,
            reserve_at: 0,
            queued_at: 0,
            inner_root: None,
            inner_inst: None,
            fail_inner: false,
            exit_replied: true,
            effect_started: false,
            attempt: 1,
            http: None,
            desk: None,
        }
    }
    fn running(&self) -> bool {
        self.st == WSt::Running && !self.done
    }
    fn open(&self) -> bool {
        !self.done
    }
}

/// The work records, named by their place in the list (a late wake-up, a held
/// list or another record may name one long after it is done). On the page
/// host (decision 0033), which runs until the page closes, and in a live run,
/// which runs until its producer is done, the front of the
/// list is let go once it is done and its traces forgotten (`drop_front`):
/// a dropped record reads as what it was by then, done and emptied, and a
/// write to one changes nothing (`ghost_writes` counts them; tests assert
/// none). A run whose inputs are all known keeps every record.
struct Records<T> {
    base: usize,
    list: std::collections::VecDeque<T>,
    ghost: T,
    /// What a let-go record reads as.
    ghost_of: fn() -> T,
    ghost_writes: u64,
}

/// The work records (see above).
type Works = Records<Work>;

impl<T> Records<T> {
    fn new(ghost_of: fn() -> T) -> Records<T> {
        Records {
            base: 0,
            list: std::collections::VecDeque::new(),
            ghost: ghost_of(),
            ghost_of,
            ghost_writes: 0,
        }
    }
    /// Every record ever made, dropped ones included: the next record's place.
    fn len(&self) -> usize {
        self.base + self.list.len()
    }
    fn push(&mut self, w: T) {
        self.list.push_back(w);
    }
    fn get(&self, ix: usize) -> Option<&T> {
        if ix < self.base {
            Some(&self.ghost)
        } else {
            self.list.get(ix - self.base)
        }
    }
    /// The records from `from` on, with their places.
    fn from(&self, from: usize) -> impl Iterator<Item = &T> {
        self.list.iter().skip(from.saturating_sub(self.base))
    }
    fn iter(&self) -> impl Iterator<Item = &T> {
        std::iter::repeat_n(&self.ghost, self.base).chain(self.list.iter())
    }
    /// The records still held (the let-go ones are no one's any more).
    fn held_iter(&self) -> impl Iterator<Item = &T> {
        self.list.iter()
    }
    /// Let the front go up to `upto`, while `gone` says nothing still needs it.
    fn drop_front(&mut self, upto: usize, gone: impl Fn(&T) -> bool) {
        while self.base < upto {
            match self.list.front() {
                Some(w) if gone(w) => {
                    self.list.pop_front();
                    self.base += 1;
                }
                _ => break,
            }
        }
        if self.list.capacity() > 64 && self.list.len() * 4 < self.list.capacity() {
            self.list.shrink_to(self.list.len() * 2);
        }
    }
    /// Records held now, not yet let go.
    fn held(&self) -> usize {
        self.list.len()
    }
}

impl<T> std::ops::Index<usize> for Records<T> {
    type Output = T;
    fn index(&self, ix: usize) -> &T {
        if ix < self.base {
            &self.ghost
        } else {
            &self.list[ix - self.base]
        }
    }
}

impl<T> std::ops::IndexMut<usize> for Records<T> {
    fn index_mut(&mut self, ix: usize) -> &mut T {
        if ix < self.base {
            self.ghost_writes += 1;
            self.ghost = (self.ghost_of)();
            &mut self.ghost
        } else {
            &mut self.list[ix - self.base]
        }
    }
}

/// A level 0 process group (SPEC 3.1, 5.4): the leader and whatever it left
/// running in the group. On the real host, `gid` is the process group; the
/// scripted host's flags are the script's word on the same facts.
struct L0Proc {
    /// Its work record's place. A let-go process record names place 0, a
    /// let-go work record (it is let go only after its work's).
    work: usize,
    /// The leader still lives (scripted: per the script; real: no exit seen).
    leader_alive: bool,
    survivor: bool,
    ignore_term: bool,
    /// The real process group (the leader's process group, its own pid).
    gid: Option<i32>,
    /// A real group whose over-long output was already killed at once.
    killed: bool,
    /// A call dispatched to a peer (decision 0013): no local process group,
    /// so `gid` stays `None` and the peer's outcome arrives as `L0Done`.
    remote: bool,
    /// A local process this engine started that is still on the machine: it
    /// holds one place under the engine's cap (decision 0021).
    holds: bool,
}

impl L0Proc {
    /// What a let-go process record reads as: over, nothing of it left.
    fn ghost() -> L0Proc {
        L0Proc {
            work: 0,
            leader_alive: false,
            survivor: false,
            ignore_term: false,
            gid: None,
            killed: true,
            remote: false,
            holds: false,
        }
    }
}

/// A level 1 slot: at most `maxInflight` run at once (SPEC 3.2).
#[derive(Clone, Copy)]
struct Slot {
    re: u64,
    work: usize,
    cancelled: bool,
}

/// What one `starts` entry scripted (CONFORMANCE 5.3).
struct StartSpec {
    ready: Option<u64>, // None: never says ready
    /// The first line the program writes: `first`, or the `ready` object
    /// built from `readyV` and `maxInflight`, each as the script wrote it.
    first_line: Value,
    pong: Option<u64>, // None: never pongs
    end: Option<(u64, String)>,
    ignore_term: bool,
    leaves: bool,
    stderr: Option<String>,
}

impl StartSpec {
    fn from(v: &Value) -> StartSpec {
        let ready = match v.get("ready") {
            Some(Value::Bool(false)) => None,
            Some(x) => Some(x.as_u64().unwrap_or(0)),
            None => Some(0),
        };
        let pong = match v.get("pong") {
            Some(Value::Bool(false)) => None,
            Some(x) => Some(x.as_u64().unwrap_or(0)),
            None => Some(0),
        };
        let end = v.get("end").map(|e| {
            (
                e.get("after").and_then(|x| x.as_u64()).unwrap_or(0),
                e.get("how").and_then(|x| x.as_str()).unwrap_or("exit").to_string(),
            )
        });
        StartSpec {
            ready,
            first_line: first_line_of(v),
            pong,
            end,
            ignore_term: v.get("ignoreTerm").and_then(|x| x.as_bool()).unwrap_or(false),
            leaves: v.get("leaves").and_then(|x| x.as_bool()).unwrap_or(false),
            stderr: v.get("stderr").and_then(|x| x.as_str()).map(|s| s.to_string()),
        }
    }
}

/// The first line a scripted start writes (CONFORMANCE 5.3): a `first`
/// object; a `first` string, read as the line it is; or the `ready` object of
/// `readyV` (1 unless it says) and `maxInflight` (absent unless it says).
fn first_line_of(start: &Value) -> Value {
    match start.get("first") {
        Some(Value::Str(text)) => json::parse(text).unwrap_or_else(|_| Value::Str(text.clone())),
        Some(line) => line.clone(),
        None => {
            let mut ready = vec![
                ("v".to_string(), start.get("readyV").cloned().unwrap_or(Value::Int(1))),
                ("type".to_string(), Value::Str("ready".to_string())),
            ];
            if let Some(limit) = start.get("maxInflight") {
                ready.push(("maxInflight".to_string(), limit.clone()));
            }
            Value::Obj(ready)
        }
    }
}

/// Why a scripted first line is not the `ready` the engine's `hello` (v 1)
/// asks for (SPEC 3.2), or None when it is.
fn ready_line_error(line: &Value) -> Option<String> {
    let kind = line.get("type").and_then(Value::as_str);
    // A program that says why it cannot start (an `error` of the process
    // itself, one without `re`) is quoted: nobody else knows.
    if kind == Some("error") && !line.has("re") {
        if let Some(why) = line.get("message").and_then(Value::as_str) {
            return Some(trim_500(why));
        }
    }
    if kind != Some("ready") {
        return Some("the first line is not a ready object".into());
    }
    if line.get("v").and_then(Value::as_i64) != Some(1) {
        return Some("ready.v differs from hello.v".into());
    }
    match line.get("maxInflight") {
        None => None,
        Some(x) => match x.as_u64() {
            Some(n) if n >= 1 => None,
            _ => Some("the ready's maxInflight is not an integer of at least 1".into()),
        },
    }
}

/// A level 1 process, one per serve neuron (per instance).
struct Proc {
    gen: usize, // 1-based: this process uses starts[gen - 1]
    spec: StartSpec,
    ready: bool,
    ready_at: u64,
    alive: bool,
    max_inflight: u64,
    next_re: u64,
    slots: Vec<Slot>,
    lines: u64,
    /// The real process group of this generation.
    gid: Option<i32>,
}

/// A terminated process group that is killed when its grace is over: whose it
/// was, and the real host's id of it.
struct Grace {
    gen: usize,
    gid: Option<i32>,
}

struct Serve {
    /// How long the process may leave the engine without an answer: to its
    /// start, a ping or a cancel (3.2). The neuron's `silence`, or its
    /// `timeout` when it has none.
    silence: u64,
    /// The neuron has a `silence` (2.4): it is pinged while it works too, and
    /// any message it writes says that it is alive.
    asked_while_busy: bool,
    /// When the process last wrote a message (3.2).
    heard: Option<u64>,
    procs: usize,
    down: bool,
    failed: bool, // five consecutive failed starts: the neuron is failed
    f: u64,
    /// The calls waiting for a slot, in arrival order: taken from the front.
    queue: std::collections::VecDeque<usize>,
    cur: Option<Proc>,
    ping_n: u64,
    ping_open: Option<u64>,
    /// When the last process that was ready went down.
    down_at: u64,
    /// A serve on a peer: the attempts in a row that did not reach the peer (0
    /// when the last one did), and which outage of the run that is.
    away: u64,
    outage: usize,
    /// The connection to the peer is what ended the process, and how many of
    /// them in a row it ended soon after the start.
    lost: bool,
    losses: u64,
    /// The kill graces under way, one for each terminated group somebody is
    /// left of (6.3). They live here, not on `cur`: the process record is gone
    /// by then, and the next process may be up, or have crashed as well.
    graces: Vec<Grace>,
}

/// A signal: the engine sets all of its fields (SPEC 1); the trace is the
/// root signal's id.
#[derive(Clone)]
struct SigRec {
    from: usize,
    to: Vec<usize>,
    payload: PVal,
    hops: u64,
    reply_to: Option<u64>,
    cause: Option<u64>,
    replaces: Option<String>,
    trace: u64,
    inst: u32,
    owner_call: Option<usize>,
}

struct StaleEnt {
    sig: u64,
    /// The emission the signal belongs to (SPEC 5.4): the answer that caused
    /// it, or itself. The forwards of one `each` answer share one, and none
    /// makes another stale.
    emission: u64,
    works: Vec<usize>,
}

struct TraceInfo {
    exhausted: bool,
    finished: bool,
}

/// Gather (SPEC 5.5, decision 0031): one answer of a gathering neuron,
/// forwarded, waiting for what the neurons it went to send back.
struct Gather {
    node: usize,
    trace: u64,
    /// Target works not yet ended: the gather closes when none is left.
    pending: usize,
    /// The returns held, in arrival order.
    held: Vec<usize>,
}

struct Inst {
    nodes: Vec<usize>,
    entry: Option<usize>,
    exit: Option<usize>,
    budget: Option<Units>,
}

#[derive(Clone)]
struct INode {
    inst: u32,
    /// The neuron whose places its calls take (SPEC 2.4): itself, or on a team
    /// the helper on the list, whose limit all of its teams share.
    places: usize,
    /// A copy of a counted entry (2.11): the entry's id.
    copy_of: Option<String>,
    kind: Kind,
    display: String,
    threshold: u64,
    within: u64,
    max_hops: Option<u64>,
    timeout: u64,
    /// `silence` (SPEC 2.4), of a `serve` neuron.
    silence: Option<u64>,
    /// The most calls of this neuron at once (SPEC 2.4): `None` is no limit.
    max_inflight: Option<u64>,
    effect: bool,
    /// `each` (SPEC 2.4): the answer is an array, forwarded one signal per
    /// item (4.4).
    each: bool,
    /// `retry` (SPEC 2.4): how many more attempts a failed call gets, and
    /// the wait before each, in ms.
    retry: Option<(u64, u64)>,
    /// `gather` (SPEC 2.4, 5.5): the returns of each of its answers are held
    /// and given to it as one call.
    gather: bool,
    cost: Option<Units>,
    /// Its program is believed about what a call used (10.4).
    claims: bool,
    out: Vec<usize>,
    prog: String,
    /// The program of a `run` or `serve` neuron, and the working directory it
    /// runs in: the `cwd` option, else the directory of the file that declares
    /// the neuron (SPEC 2.4), and the `env` names (2.4). The real host reads
    /// them; the scripted host ignores them. A placed neuron's directory is
    /// the one the peer is told (`cwd_on_a_peer`).
    cmd: crate::confine::Held,
    /// The neuron's `may`, for a peer to hold it to (decision 0047).
    may: Option<crate::net::May>,
    cwd: Option<PathBuf>,
    env: Vec<String>,
    /// The neuron's own settings (decision 0022, point 6): the values its
    /// settings file gives for names in `env`. Never reported.
    settings: Vec<(String, String)>,
    /// The peer that executes this neuron's calls (decision 0013): `None` is
    /// this machine. Read from the peers file at the plant; P0 carries only
    /// the outer file's `run` neurons.
    peer: Option<usize>,
    /// The node whose process runs this neuron's calls (SPEC 2.10, decision
    /// 0030 step 3): itself, or the first entry of its network that names the
    /// same `share` file. Every key of `serves` is such a node.
    serve: usize,
    /// A shared neuron's `args` (2.10): sent on each of its signal lines, with
    /// `as`. `None`: the neuron has a process of its own, and its lines say
    /// neither.
    share: Option<Vec<String>>,
}

/// What a script answers a call with (CONFORMANCE 5.2), with the reply's `to`
/// resolved to node indexes.
#[derive(Debug, Clone)]
enum Outcome {
    Answer {
        payload: PVal,
        to: Option<Vec<usize>>,
        replaces: KeyThree,
        /// A level 1 reply's `itemsTo` (3.2, decision 0034): a `to` for each
        /// item of an `each` answer, `None` where the item takes `to`.
        items_to: Option<Vec<Option<Vec<usize>>>>,
    },
    Quiet,
    Fail {
        code: &'static str,
        msg: String,
    },
}

/// A `replaces` key in a reply: absent inherits the incoming signal's key,
/// `null` clears it, and a string of at most 256 bytes sets it (SPEC 5.2).
type KeyThree = Option<Option<String>>;

/// One level 0 program's outcome, as both hosts report it (SPEC 3.1): the
/// scripted host's reply object and the real host's streams both land on one
/// of these.
enum L0Out {
    Answer {
        payload: PVal,
    },
    Quiet,
    /// stdout carried more than 1 MiB: the error, then the kill.
    Overlong,
    Fail {
        code: &'static str,
        msg: String,
    },
}

/// An observer injection waiting for its `after` (SPEC 9).
#[derive(Clone)]
struct ObsInject {
    source: String,
    payload: Value,
    replaces: Option<String>,
    trigger: u64,
}

/// The wake-ups, one queue: at one instant they run in the order they were
/// set (SPEC 6.2 rule 1).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Wake {
    Inject(usize),
    ObserverInject(usize),
    CallEnd {
        work: usize,
    },
    CallTimeout {
        work: usize,
    },
    GatherWithin {
        emission: u64,
    },
    Within {
        work: usize,
    },
    L1Reply {
        work: usize,
    },
    CancelReply {
        work: usize,
    },
    EndAt {
        server: usize,
        gen: usize,
    },
    StartDeadline {
        server: usize,
        gen: usize,
    },
    ReadyAt {
        server: usize,
        gen: usize,
    },
    L0Grace {
        proc: usize,
    },
    ServeGrace {
        server: usize,
        gen: usize,
    },
    RestartDue {
        server: usize,
    },
    /// A queued call has waited its `timeout` for a peer that is away.
    AwayLimit {
        work: usize,
        outage: usize,
    },
    PingTick {
        server: usize,
        gen: usize,
    },
    PongArrive {
        server: usize,
        gen: usize,
        n: u64,
    },
    PongDeadline {
        server: usize,
        gen: usize,
        n: u64,
    },
    SlotDeadline {
        server: usize,
        gen: usize,
        re: u64,
    },
    /// The wait before another attempt of a failed call is over (`retry`,
    /// SPEC 2.4).
    Retry {
        work: usize,
    },
}

pub struct RunOutcome {
    pub events: Vec<Value>,
    pub refused: Option<String>,
    pub harness: Option<String>,
    pub injected_traces: Vec<u64>,
    /// The whole answer payloads of the neurons with no outgoing links (a
    /// stale effect call's included), in the order they happened (the run
    /// prints these; the trace cuts long payloads). Read them through
    /// `printed_answers`; `PVal` is the engine's own shape.
    pub(crate) answers: Vec<(String, PVal)>,
    /// How many events the run reported. A live run keeps none of them
    /// (decision 0020), so `events` is empty there and this is the count.
    pub event_count: u64,
    /// What the engine still held of its traces when the run ended: signals,
    /// staleness entries, held inputs, pools. A run that is over has finished
    /// every trace, and a finished trace is forgotten (decision 0020), so
    /// this is 0; the conformance runner fails a fixture where it is not.
    pub kept: usize,
    /// The run reached its deadline (a caller's `timeout_ms`) with work still
    /// open: the loop broke there, the teardown followed, and these are the
    /// facts of the run up to the deadline. Only the real host sets it.
    pub timed_out: bool,
}

/// What one step of the real host did (`Engine::real_step`).
enum Step {
    /// A host event or a wake-up was processed.
    Advanced,
    /// The deadline is due, and nothing was processed.
    DeadlineDue,
    /// Nothing is due and nothing is running that could report.
    Idle,
}

/// One call to a peer-hosted graph (finding 3, 0014), the shape the worker's
/// connection reads as its `done` reply. The engine is planted once for the
/// worker process and the call enters its own composed boundary, so the
/// outcome is 2.6's per-call rules: the inside's `exit` replied, or the
/// inside was quiet, or it failed.
#[derive(Debug)]
pub enum GraphOut {
    /// The first reply of the file's `exit` (2.6 step 2): the boundary's
    /// answer, the whole payload.
    Answer(Value),
    /// The inside settled with nothing running, queued or held for the call
    /// and `exit` had not replied (2.6 step 3).
    Quiet,
    /// An inner failure (2.6 step 3): the wire says the boundary's fixed
    /// `inner` message whatever `why` says — `why` is the cause for the
    /// worker's stderr only (sealing keeps it out of anything reported).
    Failed(Option<String>),
    /// The call's timeout cut it (2.6 step 4): the caller reported the
    /// timeout at the same instant; the reply only releases the connection.
    TimedOut,
    /// The wire's cancel cut the call (5.4's cut): the driver owns the end.
    Cancelled,
}

impl RunOutcome {
    /// The answers as the run prints them (4.4): a text payload as its text,
    /// the rest as their JSON value.
    pub fn printed_answers(&self) -> Vec<String> {
        self.answers.iter().map(|(_, payload)| printed(payload)).collect()
    }

    /// The answers whole, each with its neuron, in the order they happened:
    /// for a run-level result (decision 0022).
    pub fn whole_answers(&self) -> Vec<(String, Value)> {
        self.answers
            .iter()
            .map(|(neuron, payload)| (neuron.clone(), payload.as_full()))
            .collect()
    }

    fn empty() -> RunOutcome {
        RunOutcome {
            events: Vec::new(),
            refused: None,
            harness: None,
            injected_traces: Vec::new(),
            answers: Vec::new(),
            event_count: 0,
            kept: 0,
            timed_out: false,
        }
    }
}

/// An answer as the run prints it (4.4): a text payload as its text, the
/// rest as its JSON value.
fn printed(payload: &PVal) -> String {
    match payload {
        PVal::Text(text) => text.clone(),
        other => json::write(&other.as_full()),
    }
}

/// Where a live run's answers go, one at a time, as they happen.
pub type AnswerSink = Box<dyn FnMut(&str) + Send>;

/// The programs of the page host (decision 0033): the scripted host of the
/// conformance fixtures with its script asked for, one call at a time, instead
/// of written down in advance. The engine is the same one: its clock is the
/// heap's, its order 6.2's, and a program's answer is a script entry made when
/// the call starts. `prog` is the neuron's path (its id at the top, `inner/id`
/// inside a composed neuron; a copy of a counted entry is `a-3`).
pub trait Programs: Send {
    /// A `serve` program's start number `gen` (from 1): a start entry of
    /// CONFORMANCE 5.1 (`{}`: ready at once, one call at a time).
    fn start(&mut self, prog: &str, gen: usize) -> Value;
    /// A call of a `run` or `serve` program: its input (the stdin value or the
    /// signal's payload), and the time of the call in ms of the run. A call
    /// entry of CONFORMANCE 5.1 without `when`: `{"after": ms, "reply": ...}`.
    fn call(&mut self, prog: &str, input: &Value, t: i64) -> Value;
}

/// The page host's journal: see `Engine::page_open_journal`.
struct PageJournal {
    base: Vec<Value>,
    appended: std::sync::Arc<std::sync::Mutex<Vec<Value>>>,
    keep: bool,
    sent: Option<usize>,
}

pub struct Engine {
    inputs: Vec<Input>,
    pending_obs: Vec<ObsInject>,
    script: HashMap<String, Prog>,
    person: HashMap<String, Prog>,
    used: HashMap<String, Vec<u32>>,
    ping_every: u64,
    observer: Vec<Rule>,
    obs_fired: Vec<bool>,

    insts: Vec<Inst>,
    nodes: Vec<INode>,
    inner_inst_of: HashMap<usize, u32>, // composed node -> inner instance
    /// The team neurons (2.12), each with its approved list as it was planted:
    /// an instance nothing runs in, whose neurons are what a plan's are made of.
    teams: HashMap<usize, u32>,
    serves: HashMap<usize, Serve>, // serve node -> the server state
    /// One record per level 0 call (issue #101): let go, like the work
    /// records, once its work record is gone and nothing of its process is.
    l0s: Records<L0Proc>,

    now: u64,
    t_zero: u64,
    seq: u64,
    heap: BinaryHeap<Reverse<(u64, u64, Wake)>>,
    next_id: u64,
    events: Vec<Value>,
    sigs: HashMap<u64, SigRec>,
    works: Works,
    groups: BTreeMap<(usize, u64), Vec<usize>>, // (node, trace) -> held works, arrival order
    /// Gather (SPEC 5.5): the open gathers, by emission (the answer whose
    /// forwards they wait on).
    gathers: HashMap<u64, Gather>,
    /// Each forward of a gathering neuron's answer -> its emission. Kept
    /// until the trace is forgotten: a late return is known by it.
    gather_of: HashMap<u64, u64>,
    /// A target's work (one delivery of an emission's forward) -> the emission.
    gather_target: HashMap<usize, u64>,
    /// Closed gathers, by emission: their neuron and trace. A return now is late.
    gather_closed: HashMap<u64, (usize, u64)>,
    /// Gathers whose every target's work has ended in this step: they close
    /// at the step's end, after the step's forwards are delivered.
    gather_due: Vec<u64>,
    pools: HashMap<u64, Units>, // trace -> the pool
    /// What was spent of each pool inside a composed call, for its commit (10.5).
    books: HashMap<u64, Books>,
    stale: BTreeMap<(ScopeKey, String, String), Vec<StaleEnt>>,
    /// The traces not yet finished, each with the order it began in (the
    /// order `finished` is announced in when several finish at once).
    traces: HashMap<u64, (u64, TraceInfo)>,
    /// The traces not yet finished that have no work open, by the order they
    /// began: the only ones that may finish, so the only ones `finish_check`
    /// looks at. Kept with `open_works`.
    quiet: BTreeMap<u64, u64>,
    /// The order the next trace begins in.
    trace_seq: u64,
    /// What the engine may forget (decision 0020). A trace that is finished
    /// (7.2) can be referred to by nothing again, so its signals, its pool
    /// and its bookkeeping go, and a run that does not end does not grow by
    /// what it has finished. `low` is the first work record that may still be
    /// open: every scan for open work starts there. The two maps say which
    /// signals and work records a trace has (a composed call's inside is a
    /// trace of its own, reached through the call); `forget_later` holds the
    /// traces that are finished but whose last work is still winding down.
    low: usize,
    /// The composed calls not yet seen done, in the order they were made:
    /// what `wake_composed_calls` looks at, so a step does not walk every
    /// work still in `works[low..]` (a broadcast keeps thousands there).
    composed_works: Vec<usize>,
    trace_sigs: HashMap<u64, Vec<u64>>,
    trace_works: HashMap<u64, Vec<usize>>,
    /// How many of each trace's work records are not done: `finish_check`
    /// asks this for every open trace, so it must not have to look at the
    /// work itself. Kept by `new_work` and `set_done`; a trace with none open
    /// has no entry.
    open_works: HashMap<u64, usize>,
    forget_later: Vec<u64>,
    injections: usize,
    obs_pending: usize,
    injected_roots: Vec<u64>,
    harness: Option<String>,
    refused: Option<String>,

    /// The world of the `run` command: real processes under `host.rs`. `None`
    /// is the scripted host of the conformance fixtures; every difference
    /// between the two hosts sits in one `is_real()` branch.
    real: Option<Host>,
    /// The first live-stream copy of each reported event (the `--stream` pipe
    /// or file; SPEC 9.1). Never holds the run up.
    stream: Option<crate::run::StreamSink>,
    /// The operator's inspection of composed neurons' insides (SPEC 2.6): the
    /// sink and the instances it takes, each with its instance path. `None`
    /// is the default, and then an inner event is dropped as ever.
    inspect: Option<(crate::run::StreamSink, HashMap<u32, String>)>,
    /// Every inner instance planted here, with its instance path (5.1), and the
    /// paths of the `network` nodes placed on a peer (their inside runs there).
    inst_paths: Vec<(u32, String)>,
    placed_nets: Vec<String>,
    /// False on the real host while its serve programs are still starting:
    /// nothing is reported before the engine's clock starts.
    reporting: bool,
    /// The directory of the network's own file: what a placed program's
    /// directory is told relative to.
    root: PathBuf,
    answers: Vec<(String, PVal)>,
    /// A live run (decision 0020): a producer outside may still inject, so
    /// the run is not over (6.2 rule 6) however quiet it is. Cleared when the
    /// producer says it is done.
    live_inputs: bool,
    /// A live run keeps no events and no answers: each event goes to the
    /// stream and each answer to this sink as it happens, so a run that does
    /// not end does not grow by what it has reported.
    answer_sink: Option<AnswerSink>,
    event_count: u64,
    /// The desk (decision 0008, Appendix D): some on a run whose network has
    /// `human` neurons; `None` when it has none, or on the scripted host.
    desk: Option<crate::desk::Desk>,
    /// The http requests, in start order; the engine cancels one by index.
    https: Vec<crate::http::Cancel>,
    /// A hard deadline for the run, on the real host's clock (`set_deadline_ms`
    /// of a caller's `timeout_ms`): at the instant with work still open the
    /// loop breaks, the outcome says `timed_out`, and the teardown that every
    /// real run ends with runs as usual. `None` is a run with no deadline.
    deadline: Option<u64>,
    /// Whether this route opens a desk when the network has `human` neurons
    /// (decision 0008). The `run` route does (default); an MCP route does not:
    /// the desk is the person's surface, and such a route refuses at plant.
    wants_desk: bool,
    /// The people at the desk (decision 0010), when the run names them.
    grants: Option<crate::desk::Grants>,
    /// Where the questions that need a signed answer go (decision 0040).
    asks: Option<crate::asks::Asks>,
    /// Where the desk puts its news (decision 0051).
    news: Option<std::sync::mpsc::Sender<crate::notify::News>>,
    /// What a neuron replies is nobody's, so it need not be JSON (a notifier).
    drops_replies: bool,
    /// The ground of the network that declared one, if any (SPEC 4.5,
    /// decision 0012): 4.5 refuses a ground in a composed file, so only the
    /// outer network's — instance 0 — can ever sit here.
    ground: Option<GroundState>,
    /// A carried ground waiting for the plant (4.5.1): the journal's lines
    /// and the run's start as a wall instant. The plant reads it into `ground`.
    carry_in: Option<(Vec<Value>, i64)>,
    /// The journal this run writes (4.5.2) and the wall instant of its time
    /// zero, ms since the epoch, which the `run` line says.
    journal: Option<(crate::journal::Journal, i64)>,
    /// The wall instant the carried entries' `at` are counted from.
    carry_start: i64,
    /// The page host's journal (decision 0036): the compacted lines the run
    /// started from, what it appends, and how many lines the page was last
    /// handed (`None`: never; `keep` false: nothing is kept).
    page_journal: Option<PageJournal>,
    /// The places the plant carried (the trace header's `carried`).
    carried: usize,
    /// The peers this run dispatches to (decision 0013), when `--peers` named
    /// any: the placement is read at the plant, the wire at each call.
    confine: Option<crate::confine::Confine>,
    peers: Option<crate::peers::Peers>,
    /// An inner failure's own wording, for a caller that runs ONE boundary
    /// over many calls (the peer's graph worker, finding 3, 0014): the wire
    /// says the boundary's fixed `inner` message; this is the cause for the
    /// worker's stderr only, and a diagnostic — nothing of the run's records
    /// reads it (sealing holds: inner events are never reported out). Kept
    /// by the composed call that failed, and only while hosting: calls
    /// overlap, and each logs its own cause.
    inner_why: HashMap<usize, String>,
    /// This engine hosts one boundary for callers outside (`serve_calls`,
    /// decision 0020): it keeps no events and no answers of its own.
    hosting: bool,
    /// The hosted calls still open, by their work record, and what each one's
    /// boundary replied once it has (an answer or a quiet).
    hosted_out: HashMap<usize, Option<GraphOut>>,
    /// The engine's cap (decision 0021, `--at-once`): at most this many level
    /// 0 programs of this engine on the machine at once. `None` is no cap.
    at_once: Option<u64>,
    /// The programs that hold a place under the cap now.
    cap_live: u64,
    /// The calls waiting for a place, in the order they arrived.
    cap_queue: std::collections::VecDeque<usize>,
    /// A neuron's own limit (SPEC 2.4 `maxInflight`, decision 0021): the
    /// calls that hold a place at each neuron that states one. A place is
    /// taken when the call passes its neuron's gate and given back at the end
    /// of the step in which the call's record became `done` (`place_drain`),
    /// never inside the step.
    places: BTreeMap<usize, Vec<usize>>,
    /// The calls waiting for a place at their own neuron, in the order they
    /// arrived: every neuron's in one list, so the order of starts is one
    /// order for the whole engine.
    waiting: std::collections::VecDeque<usize>,
    /// The traces whose answer is being forwarded item by item (`each`,
    /// SPEC 4.4): not finished while an item is still to come (7.2).
    fanning: Vec<u64>,
    /// Some composed file of the network has an effect neuron (11.5): only
    /// then can a trace be held open from inside a call that has replied.
    inner_effects: bool,
    /// The node a hosted file's callers enter through (`plant_hosted`).
    caller: Option<usize>,
    /// The page host's programs (decision 0033): `Some` makes the scripted
    /// host ask them for each call and each start instead of its script.
    programs: Option<Box<dyn Programs>>,
}

impl Engine {
    pub fn new(
        inputs: Vec<Input>,
        script: HashMap<String, Prog>,
        person: HashMap<String, Prog>,
        ping_every: u64,
        observer: Vec<Rule>,
    ) -> Engine {
        let mut used: HashMap<String, Vec<u32>> = HashMap::new();
        for (path, prog) in script.iter().chain(person.iter()) {
            used.insert(path.clone(), vec![0; prog.calls.len()]);
        }
        Engine {
            inputs,
            pending_obs: Vec::new(),
            script,
            person,
            used,
            ping_every,
            obs_fired: vec![false; observer.len()],
            observer,
            insts: Vec::new(),
            nodes: Vec::new(),
            inner_inst_of: HashMap::new(),
            teams: HashMap::new(),
            serves: HashMap::new(),
            l0s: Records::new(L0Proc::ghost),
            now: 0,
            t_zero: 0,
            seq: 1_000_000,
            heap: BinaryHeap::new(),
            next_id: 1,
            events: Vec::new(),
            sigs: HashMap::new(),
            works: Records::new(Work::ghost),
            groups: BTreeMap::new(),
            gathers: HashMap::new(),
            gather_of: HashMap::new(),
            gather_target: HashMap::new(),
            gather_closed: HashMap::new(),
            gather_due: Vec::new(),
            pools: HashMap::new(),
            books: HashMap::new(),
            stale: BTreeMap::new(),
            traces: HashMap::new(),
            quiet: BTreeMap::new(),
            trace_seq: 0,
            low: 0,
            composed_works: Vec::new(),
            trace_sigs: HashMap::new(),
            trace_works: HashMap::new(),
            open_works: HashMap::new(),
            forget_later: Vec::new(),
            injections: 0,
            obs_pending: 0,
            injected_roots: Vec::new(),
            harness: None,
            refused: None,
            real: None,
            stream: None,
            inspect: None,
            inst_paths: Vec::new(),
            placed_nets: Vec::new(),
            reporting: false,
            root: PathBuf::new(),
            answers: Vec::new(),
            live_inputs: false,
            answer_sink: None,
            event_count: 0,
            desk: None,
            https: Vec::new(),
            deadline: None,
            wants_desk: true,
            grants: None,
            asks: None,
            news: None,
            drops_replies: false,
            ground: None,
            carry_in: None,
            journal: None,
            carry_start: 0,
            page_journal: None,
            carried: 0,
            peers: None,
            confine: None,
            inner_why: HashMap::new(),
            hosting: false,
            hosted_out: HashMap::new(),
            at_once: None,
            cap_live: 0,
            cap_queue: std::collections::VecDeque::new(),
            places: BTreeMap::new(),
            waiting: std::collections::VecDeque::new(),
            fanning: Vec::new(),
            inner_effects: false,
            caller: None,
            programs: None,
        }
    }

    /// The page host (decision 0033): the scripted host of the fixtures, its
    /// programs asked as each call starts, run a step at a time by its caller
    /// (`advance`) and fed injections as they come (`page_inject`). Like a
    /// live run it is never over and keeps no events: each goes to the stream.
    /// Plant, then `start_serves_err`, then advance.
    /// The page's `pingEvery` (page.mjs), as `run --ping` takes it: whole
    /// ms, at least 1. A ping every 0 ms would be due again at the instant
    /// it fired, and the page would never get past it.
    pub fn page_ping_every(ms: f64) -> Result<u64, String> {
        if ms.is_finite() && ms >= 1.0 && ms <= u64::MAX as f64 {
            Ok(ms as u64)
        } else {
            Err(format!("pingEvery is a number of ms, at least 1, not {ms}"))
        }
    }

    /// The page host. `ping_every` is at least 1 (`page_ping_every`).
    pub fn paged(programs: Box<dyn Programs>, ping_every: u64) -> Engine {
        let mut eng = Engine::new(Vec::new(), HashMap::new(), HashMap::new(), ping_every.max(1), Vec::new());
        eng.programs = Some(programs);
        eng.live_inputs = true;
        eng.answer_sink = Some(Box::new(|_: &str| {}));
        eng
    }

    /// The page host's journal (decision 0036, SPEC 4.5.1, 4.5.2): `text` is the journal
    /// as the page stored it ('' is a new journal, whose house takes `id`), checked and
    /// compacted as `run --journal` does it, carried with the run's time zero at wall
    /// instant `start`. With `keep` the run's lines are kept for `page_journal_text`; without,
    /// the trail is carried and nothing is kept. Refused (nothing is stored by then) for
    /// what the lines or the network do not agree with. Before `plant`.
    pub fn page_open_journal(&mut self, net: &crate::net::Network, text: &str, id: &str, start: i64, keep: bool) -> Result<(), String> {
        let ground = net.ground.as_ref().ok_or("a journal, and the network declares no ground (4.5.2)")?;
        let base = crate::journal::compact_text(text, &net.name, ground.evaporate, || Ok(id.to_string()))?;
        self.carry(base.clone(), start);
        let appended = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        if keep {
            self.set_journal(crate::journal::Journal::memory(appended.clone()));
        }
        self.page_journal = Some(PageJournal {
            base,
            appended,
            keep,
            sent: None,
        });
        Ok(())
    }

    /// The journal as it stands now, the whole text for the page to store: the compacted
    /// lines, the `run` line, every line appended since. `None` when the page kept none or
    /// nothing changed since the last call; the first call after the open always answers.
    pub fn page_journal_text(&mut self) -> Option<String> {
        let pj = self.page_journal.as_mut()?;
        if !pj.keep {
            return None;
        }
        let appended = pj.appended.lock().unwrap_or_else(|e| e.into_inner());
        if pj.sent == Some(appended.len()) {
            return None;
        }
        pj.sent = Some(appended.len());
        let mut all = pj.base.clone();
        all.extend(appended.iter().cloned());
        Some(crate::journal::text_of(&all))
    }

    /// The page host's next wake-up, in ms of the run, if any.
    pub fn page_next(&self) -> Option<u64> {
        self.next_wake().map(|t| t.saturating_sub(self.t_zero))
    }

    /// Nothing is open on the page host: every call is done and nothing is
    /// held (6.2 rule 6 without its injections, which a page may always make).
    pub fn page_settled(&self) -> bool {
        self.obs_pending == 0
            && self.works.from(self.low).all(|w| w.done)
            && self.groups.values().all(|list| list.is_empty())
            && !self.serves.values().any(|s| !s.graces.is_empty())
    }

    /// The page host's time: ms since the run's time zero.
    pub fn page_now(&self) -> u64 {
        self.now.saturating_sub(self.t_zero)
    }

    /// Run the page host up to `t` ms of the run: every wake-up due before
    /// `t` fires, in 6.2's order, and the clock then stands at `t`. A wake-up
    /// due at `t` itself waits for the next advance, so an injection made now
    /// goes before it, as an injection does at a tie (CONFORMANCE 4.1).
    pub fn advance(&mut self, t: u64) {
        let to = self.t_zero.saturating_add(t);
        while self.harness.is_none() {
            self.tidy();
            match self.next_wake() {
                Some(at) if at < to => {
                    self.now = at;
                    let Some(w) = self.pop() else { break };
                    self.fire(w);
                    self.wake_composed_calls();
                    self.place_drain();
                    self.gather_drain();
                }
                _ => break,
            }
        }
        self.now = self.now.max(to);
    }

    /// An injection into the page host now (SPEC 4.1): `{source, payload,
    /// replaces?, budget?}`, as a live producer writes one. One the engine
    /// refuses is refused to the caller, and the run goes on.
    pub fn page_inject(&mut self, v: Value) -> Result<(), String> {
        let inp = crate::run::live_input_of(v)?;
        let Some(src) = self.find_source(&inp.source) else {
            return Err(format!("it names '{}', which is not a source of this network", inp.source));
        };
        if inp.replaces.as_ref().is_some_and(|k| k.len() > 256) {
            return Err("its replaces key is longer than 256 bytes".into());
        }
        if let Some(units) = &inp.budget {
            self.injection_budget_ok(units)?;
        }
        self.inject(src, inp);
        self.place_drain();
        self.gather_drain();
        // The page keeps no list of what it injected: a run that never ends
        // would grow it forever (its traces are on the stream).
        self.injected_roots.clear();
        Ok(())
    }

    /// What the page host, or a live run, holds now, to show it stays bounded
    /// however long it runs: the work records made and still held, the writes to a
    /// let-go record (none, or the dropping is wrong), and what decision 0020
    /// keeps for open traces.
    pub fn page_stats(&self) -> Value {
        crate::json::Obj::new()
            .int("works", self.works.len() as i64)
            .int("held", self.works.held() as i64)
            .int("ghostWrites", self.works.ghost_writes as i64)
            .int("procs", self.l0s.len() as i64)
            .int("procsHeld", self.l0s.held() as i64)
            .int("procGhostWrites", self.l0s.ghost_writes as i64)
            .int("wakes", self.heap.len() as i64)
            .int("signals", self.sigs.len() as i64)
            .int("traces", self.traces.len() as i64)
            .int("traceWorks", self.trace_works.len() as i64)
            .int("pending", self.forget_later.len() as i64)
            .build()
    }

    /// The real host: `run`'s engine. The clock is real time; the inputs are
    /// injected `at` ms after time zero (the last ready of the serve
    /// programs, CONFORMANCE 4.2's real analogue).
    pub fn new_real(inputs: Vec<Input>, ping_every: u64) -> Engine {
        let mut eng = Engine::new(inputs, HashMap::new(), HashMap::new(), ping_every, Vec::new());
        eng.real = Some(Host::new());
        eng.now = host::clock_ms();
        eng
    }

    /// Offer a copy of every reported event as it happens (9.1). The sink is
    /// the `run` command's; a slow or closed sink never changes the run.
    pub fn set_stream(&mut self, sink: crate::run::StreamSink) {
        self.stream = Some(sink);
    }

    /// Offer every event of the inside of the composed neurons at `paths`
    /// (instance paths, 5.1; the instances nested in them too), each tagged with
    /// the path of the network it belongs to. An operator's tool: nothing it
    /// writes is in the trace or the stream. Called after `plant`; a path that
    /// names no composed instance this engine runs is refused.
    pub fn set_inspect(&mut self, paths: &[String], sink: crate::run::StreamSink) -> Result<(), String> {
        let mut of = HashMap::new();
        for p in paths {
            if !self.inst_paths.iter().any(|(_, q)| q == p) {
                let placed = self.placed_nets.iter().any(|q| p == q || p.starts_with(&format!("{}/", q)));
                return Err(if placed {
                    format!(
                        "--inspect {}: that composed neuron is placed on a peer, and its inside runs there",
                        p
                    )
                } else {
                    format!("--inspect {}: no composed neuron has that instance path", p)
                });
            }
            let below = format!("{}/", p);
            for (inst, q) in &self.inst_paths {
                if q == p || q.starts_with(&below) {
                    of.insert(*inst, q.clone());
                }
            }
        }
        self.inspect = Some((sink, of));
        Ok(())
    }

    /// A hard deadline for the run, `ms` from now on the real host's clock: a
    /// run still open at the instant stops as timed out (see the field). The
    /// deadline covers the plant and the serve start too, so a route may give
    /// a whole run's budget to one call of it.
    pub fn set_deadline_ms(&mut self, ms: u64) {
        self.deadline = Some(host::clock_ms().saturating_add(ms));
    }

    /// The people the desk serves (decision 0010): their tokens, roles and
    /// the human neurons each may answer. Set before the plant.
    pub fn set_grants(&mut self, grants: crate::desk::Grants) {
        self.grants = Some(grants);
    }

    /// Who is told of the questions (decision 0051). Set before the plant.
    pub fn set_news(&mut self, news: std::sync::mpsc::Sender<crate::notify::News>) {
        self.news = Some(news);
    }

    pub fn drop_replies(&mut self) {
        self.drops_replies = true;
    }

    /// The folder for questions that need a signed answer (decision 0040). Set
    /// before the plant.
    pub fn set_asks(&mut self, asks: crate::asks::Asks) {
        self.asks = Some(asks);
    }

    /// A live run (decision 0020): the producer injects while the run is
    /// under way, through the handle this returns (`Ev::Inject`, then
    /// `Ev::InputsClosed` when it is done). The run keeps no events and no
    /// answers: the stream has the first, `answers` gets the second as each
    /// happens. Call it after the serve programs have started, so nothing
    /// that pumps the queue before the run sees an injection.
    pub fn go_live(&mut self, answers: AnswerSink) -> host::Post {
        self.live_inputs = true;
        self.answer_sink = Some(answers);
        self.host().post_handle()
    }

    /// A handle that posts into this engine's host queue (a hosted graph's
    /// connections wake its loop with it).
    pub(crate) fn post_handle(&mut self) -> host::Post {
        self.host().post_handle()
    }

    /// The peers (decision 0013): the machines that execute some of this
    /// run's neurons, and the wire to them. Set before the plant; absent is a
    /// run whose every call is local.
    pub fn set_peers(&mut self, peers: crate::peers::Peers) {
        self.peers = Some(peers);
    }

    /// Confinement (decision 0018): every `run` and `serve` program this
    /// engine plants starts under the sandbox, held to its neuron's `may`.
    /// Set before the plant; absent is a run that confines nothing.
    pub fn set_confine(&mut self, confine: crate::confine::Confine) {
        self.confine = Some(confine);
    }

    /// The engine's cap (decision 0021): at most `n` level 0 programs started
    /// by this engine are on the machine at once, across every neuron; a
    /// call over it is queued in arrival order, with level 1's meaning of
    /// queued (3.2). It is a fact about the machine, so it comes from the
    /// command line and never from a network file. A placed call is the
    /// peer's process and is counted by the peer's own cap.
    pub fn set_at_once(&mut self, n: u64) {
        self.at_once = Some(n.max(1));
    }

    /// No desk on this route: a network with `human` neurons is refused at
    /// plant (a person answers at a desk, and this route has none to offer).
    pub fn set_no_desk(&mut self) {
        self.wants_desk = false;
    }

    /// A run the engine refused at its start (a serve program that never said
    /// ready): the start spawned processes; they are stopped, silently.
    pub fn stop_after_refusal(&mut self) {
        self.desk_close();
        if let Some(peers) = self.peers.as_mut() {
            peers.abort_all();
        }
        if self.real.is_none() {
            return;
        }
        let gids: Vec<i32> = self
            .serves
            .values()
            .filter_map(|s| s.cur.as_ref())
            .filter_map(|p| p.gid)
            .chain(self.grace_gids())
            .filter(|g| host::group_alive(*g))
            .collect();
        self.host().end_refused(&gids);
    }

    /// The groups of crashed serves whose kill is still to come: a run that
    /// stops early stops them with the processes that are up.
    fn grace_gids(&self) -> Vec<i32> {
        self.serves.values().flat_map(|s| &s.graces).filter_map(|g| g.gid).collect()
    }

    fn is_real(&self) -> bool {
        self.real.is_some()
    }

    fn host(&mut self) -> &mut Host {
        self.real.as_mut().expect("the real host")
    }

    /// A harness failure (a call no script entry matches, say): the run
    /// unwinds and the runner reports the fixture as failed.
    fn harness_failure(&mut self, why: String) -> ! {
        if self.harness.is_none() {
            self.harness = Some(why);
        }
        panic!("harness failure: {}", self.harness.as_deref().unwrap_or_default());
    }

    /// Reported time: whole ms since the run started (CONFORMANCE 4.2).
    fn now_t(&self) -> i64 {
        self.now.saturating_sub(self.t_zero) as i64
    }

    /// Report an event of `inst`'s network; the inside of a composed neuron is
    /// never reported (sealing, SPEC 2.6). The observer (SPEC 9) reads the
    /// outer events as they are reported, and so does the run's stream. On the
    /// real host nothing is reported before the engine's clock starts (an
    /// engine reports from its run's time zero on; a pre-time-zero fact is a
    /// process fact of the start-up, and the run that follows never sees it).
    fn emit(&mut self, inst: u32, ev: Value) {
        if self.real.is_some() && !self.reporting {
            return;
        }
        if inst != 0 {
            // Sealed (2.6) except to an operator's inspection, which has a
            // sink of its own and is never in the trace, the stream or a tally.
            if let (Some((sink, of)), Value::Obj(mut members)) = (self.inspect.as_mut(), ev) {
                if let Some(path) = of.get(&inst) {
                    members.push(("instance".to_string(), Value::Str(path.clone())));
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| sink(Value::Obj(members))));
                }
            }
            return;
        }
        // The observer only reads the event, so it may go first; then the
        // event moves to the stream when nothing else keeps it (a copy of
        // every event was a good part of a call's cost on the page host).
        self.observer_sees(&ev);
        self.event_count += 1;
        let keep = self.answer_sink.is_none() && !self.hosting;
        match (&mut self.stream, keep) {
            (Some(stream), true) => {
                let copy = ev.clone();
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| stream(copy)));
                self.events.push(ev);
            }
            (Some(stream), false) => {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| stream(ev)));
            }
            (None, true) => self.events.push(ev),
            (None, false) => {}
        }
    }

    // -- The observer (SPEC 9) ----------------------------------------------

    /// A rule fires once, on the first event of the outer network that has an
    /// id (or is a `finished`) and whose fields the `when` covers. The
    /// injection is pending for its `after`; its `inject` note is written just
    /// before the injected signal.
    fn observer_sees(&mut self, ev: &Value) {
        if matches!(ev.get("type"), Some(Value::Str(t)) if t == "note") {
            return; // notes are not shown to an observer
        }
        for rule in 0..self.observer.len() {
            if self.obs_fired[rule] {
                continue;
            }
            if ev.covers(&self.observer[rule].when) {
                self.obs_fired[rule] = true;
                let id_str = ev
                    .get("id")
                    .and_then(|v| v.as_str())
                    .or_else(|| ev.get("trace").and_then(|v| v.as_str()))
                    .unwrap_or("0");
                let trigger: u64 = id_str.parse().unwrap_or(0);
                self.pending_obs.push(ObsInject {
                    source: self.observer[rule].inject.source.clone(),
                    payload: self.observer[rule].inject.payload.clone(),
                    replaces: self.observer[rule].inject.replaces.clone(),
                    trigger,
                });
                self.obs_pending += 1;
                let j = self.pending_obs.len() - 1;
                let after = self.observer[rule].inject.after;
                self.arm(self.now + after, Wake::ObserverInject(j));
            }
        }
    }

    // -----------------------------------------------------------------------
    // The forest of instances
    // -----------------------------------------------------------------------

    /// Give the run a carried ground, as the lines of a journal and the wall
    /// instant (ms since the epoch) the run starts at (4.5.1). Before `plant`,
    /// which refuses what the lines do not agree with.
    pub fn carry(&mut self, lines: Vec<Value>, start: i64) {
        self.carry_in = Some((lines, start));
        self.carry_start = start;
    }

    /// Start from a journal file and write to it (4.5.2): load it (checked,
    /// compacted) and carry what it holds, counted from the wall clock now.
    /// The plant refuses what the journal does not agree with.
    pub fn use_journal(&mut self, journal: &crate::journal::Journal) -> Result<(), String> {
        let lines = journal.load()?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64);
        self.carry(lines, now);
        self.set_journal(journal.clone());
        Ok(())
    }

    /// Write the run's ground to this journal (4.5.2): the `run` line at time
    /// zero, a `ground` line for each write. Set before the start.
    pub fn set_journal(&mut self, journal: crate::journal::Journal) {
        self.journal = Some((journal, 0));
    }

    /// How many places the plant carried (0 without a carried ground).
    pub fn carried(&self) -> usize {
        self.carried
    }

    /// Load the outer network and every composed file it names. On the virtual
    /// host (conformance) an `http` neuron refuses the run as before: the
    /// fixtures have no page for the network. On the real host the run
    /// performs http calls (M2), and an `https://` one needs the system's
    /// `curl` (decision 0044): without it the run is refused. A `human` neuron runs for real: the desk
    /// of decision 0008 is opened here, one page for the run, on 127.0.0.1
    /// only, and the run's stderr carries its address.
    pub fn plant(&mut self, outer: &Network, files: &NetFiles, base: Option<&PathBuf>) -> Result<(), String> {
        // The normalized lexical declaring directory governs default cwd too.
        // An absent or empty base means the current directory, as before.
        let base = base.map(PathBuf::from).unwrap_or_default();
        let base = crate::net::normalized_path(&base);
        self.root = base.clone();
        self.plant_net(outer, files, 0, None, "", base)?;
        // Placement, checked against the tree this engine planted (P2): a key
        // is a node path (`audit` at the top, `review/wrap` inside a composed
        // one), and only `run` neurons and whole networks travel. A composed
        // node's inside is not planted here, so a path into a placed one is a
        // mistake — that tree lives on the peer.
        if let Some(peers) = &self.peers {
            for team in self.teams.keys() {
                let below = format!("{}/", self.nodes[*team].prog);
                if let Some(path) = peers.placement.keys().find(|p| p.starts_with(&below)) {
                    self.refused = Some(format!(
                        "the peers file places '{path}', and a team's helpers run where the team does (2.12)"
                    ));
                    return Ok(());
                }
            }
            // The copies of each counted entry (2.11), by the entry's path:
            // a key may name the entry, or a range of its copies.
            let mut copies: HashMap<&str, (u64, usize)> = HashMap::new();
            for (i, n) in self.nodes.iter().enumerate() {
                if n.copy_of.is_some() {
                    if let Some((stem, _)) = n.prog.rsplit_once('-') {
                        let e = copies.entry(stem).or_insert((0, i));
                        e.0 += 1;
                    }
                }
            }
            let carries = |n: &INode| matches!(n.kind, Kind::Run(_) | Kind::Serve(_) | Kind::Network(_));
            let not_carried = |path: &str| {
                format!(
                    "the peers file places '{}', and this engine carries only `run` and `serve` neurons, and whole networks, to a peer",
                    path
                )
            };
            for r in peers.ranges.iter() {
                let key = format!("{}-{}..{}-{}", r.stem, r.from, r.stem, r.to);
                match copies.get(r.stem.as_str()) {
                    None => {
                        self.refused = Some(format!(
                            "the peers file places '{}', and '{}' is not a counted entry of this network",
                            key, r.stem
                        ));
                        return Ok(());
                    }
                    Some(&(count, _)) if r.to >= count => {
                        self.refused = Some(format!(
                            "the peers file places '{}', and '{}' has {} {} (0 to {})",
                            key,
                            r.stem,
                            count,
                            if count == 1 { "copy" } else { "copies" },
                            count - 1
                        ));
                        return Ok(());
                    }
                    Some(&(_, first)) if !carries(&self.nodes[first]) => {
                        self.refused = Some(not_carried(&key));
                        return Ok(());
                    }
                    Some(_) => {}
                }
            }
            for path in peers.placement.keys() {
                let found = self
                    .nodes
                    .iter()
                    .find(|n| n.prog == *path)
                    .or_else(|| copies.get(path.as_str()).map(|&(_, i)| &self.nodes[i]));
                match found {
                    None => {
                        self.refused = Some(format!("the peers file places '{}', which this network does not declare", path));
                        return Ok(());
                    }
                    Some(n) if !carries(n) => {
                        self.refused = Some(not_carried(path));
                        return Ok(());
                    }
                    Some(_) => {}
                }
            }
        }
        let https = |n: &INode| matches!(&n.kind, Kind::Http(url) if url.starts_with("https://"));
        let no_curl = (self.is_real() && self.nodes.iter().any(https))
            .then(crate::curl::ready)
            .and_then(Result::err);
        let bad: Option<String> = self.nodes.iter().find_map(|n| match &n.kind {
            Kind::Http(url) => {
                if !self.is_real() {
                    Some(format!(
                        "the network has an http neuron ('{}'), which this engine does not run",
                        n.display
                    ))
                } else {
                    let why = no_curl.as_ref().filter(|_| https(n))?;
                    Some(format!("the http neuron '{}' names '{url}', and {why}", n.display))
                }
            }
            _ => None,
        });
        if let Some(why) = bad {
            self.refused = Some(why);
            return Ok(());
        }
        if self.programs.is_some() {
            // The page host asks programs; a person, a composed file and a
            // shared process are not programs it can ask (decision 0033).
            let not = self.nodes.iter().find_map(|n| match &n.kind {
                Kind::Human => Some(format!(
                    "the network has a human neuron ('{}'), which the page host does not run",
                    n.display
                )),
                Kind::Network(_) | Kind::Team(_) => Some(format!(
                    "the network has a composed neuron ('{}'), which the page host does not run",
                    n.display
                )),
                _ if n.share.is_some() => Some(format!(
                    "the neuron '{}' shares a process, which the page host does not run",
                    n.display
                )),
                _ => None,
            });
            if let Some(why) = not {
                self.refused = Some(why);
                return Ok(());
            }
        }
        // Everything that can be refused for nothing was: from here on it may cost.
        if let Some(peers) = &mut self.peers {
            peers.start_machines()?;
        }
        // A confined run is confined on every machine it uses (2.9): asked now,
        // before the desk opens or anything starts.
        if let (Some(_), Some(peers)) = (&self.confine, &self.peers) {
            let mut meant: std::collections::BTreeMap<usize, Vec<crate::peers::Meant>> = Default::default();
            for n in &self.nodes {
                let Some(peer) = n.peer else { continue };
                let programs = meant.entry(peer).or_default();
                let Some(program) = n.cmd.cmd.first() else { continue };
                let one = crate::peers::Meant {
                    node: n.prog.clone(),
                    program: program.clone(),
                    cwd: n.cwd.clone(),
                    may: n.may.clone().unwrap_or_default(),
                };
                // Copies stand together and ask for the same.
                let same = |m: &crate::peers::Meant| m.program == one.program && m.cwd == one.cwd && m.may == one.may;
                if !programs.last().is_some_and(same) {
                    programs.push(one);
                }
            }
            peers.ask_to_hold(&meant.into_iter().collect::<Vec<_>>())?;
        }
        if self.is_real() && self.nodes.iter().any(|n| matches!(n.kind, Kind::Human)) {
            if !self.wants_desk {
                // SPEC 3.4 with the M3 reading: a person answers at a desk,
                // and this route is not the desk's surface — an MCP result
                // never holds a person's page. The engine refuses before the
                // run starts, as the M1 `no desk for a person` refusal did.
                let who = self
                    .nodes
                    .iter()
                    .find(|n| matches!(n.kind, Kind::Human))
                    .map(|n| n.display.clone())
                    .unwrap_or_default();
                self.refused = Some(format!(
                    "the network has a human neuron ('{who}'), and this route has no desk for a person \
                     (the desk is the person's surface, not an MCP surface; 3.4)"
                ));
                return Ok(());
            }
            // The desk binds before anything runs, so the address is on
            // stderr before the first answer could matter. Appendix D opens
            // the page "at the first question"; this engine opens it at the
            // plant; with no questions it closes again, unanswered.
            let post = self.host().post_handle();
            match crate::desk::Desk::open(
                std::sync::Arc::new(move || post.post(host::Ev::Desk)),
                self.grants.take(),
                self.asks.take(),
                self.news.take(),
            ) {
                Ok(desk) => self.desk = Some(desk),
                Err(why) => {
                    self.refused = Some(format!("the desk for the network's human neurons could not be opened ({why})"));
                }
            }
        }
        Ok(())
    }

    /// Plant a file this engine hosts for callers outside (decision 0020,
    /// S4c). The file is the engine's own outer network, instance 0: its
    /// sources are injected into, its events are the ones reported, and its
    /// traces finish as a run's do. A caller enters through one node the file
    /// does not declare, a composed neuron whose inside IS instance 0, alone
    /// in an instance of its own that is never reported: a call is 2.6's
    /// composed call (a new root at the file's `entry`, the first reply of
    /// `exit` the answer, the rest of that call's work cut), and what the
    /// caller is told stays sealed while the worker's own stream shows its
    /// file at work.
    pub fn plant_hosted(&mut self, net: &Network, files: &NetFiles, base: Option<&PathBuf>) -> Result<(), String> {
        self.plant(net, files, base)?;
        let inst = self.insts.len() as u32;
        let node = self.nodes.len();
        self.insts.push(Inst {
            nodes: vec![node],
            entry: None,
            exit: None,
            budget: None,
        });
        // An id no file can declare (the id rule bars a leading underscore).
        let id = "__call".to_string();
        self.nodes.push(INode {
            inst,
            places: node,
            copy_of: None,
            peer: None,
            serve: node,
            share: None,
            kind: Kind::Network(String::new()),
            display: id.clone(),
            threshold: 1,
            within: 10_000,
            max_hops: None,
            timeout: 30_000,
            silence: None,
            max_inflight: None,
            effect: false,
            each: false,
            retry: None,
            gather: false,
            cost: None,
            claims: false,
            out: Vec::new(),
            prog: id,
            cmd: crate::confine::Held::default(),
            may: None,
            cwd: None,
            env: Vec::new(),
            settings: Vec::new(),
        });
        self.inner_inst_of.insert(node, 0);
        self.caller = Some(node);
        self.hosting = true;
        Ok(())
    }

    /// Plants a judged plan as an instance of its own, for one call (2.12).
    /// Each neuron is its helper as the list planted it (its command already
    /// held, its settings already read), arranged as the plan says.
    fn plant_plan(&mut self, team: usize, plan: &crate::net::Plan) -> u32 {
        let list = self.teams[&team];
        let inst = self.insts.len() as u32;
        let first = self.nodes.len();
        for (n, &helper) in plan.net.nodes.iter().zip(&plan.helpers) {
            let from = self.insts[list as usize].nodes[helper];
            let node = self.nodes.len();
            self.nodes.push(INode {
                inst,
                places: from,
                serve: node,
                display: n.id.clone(),
                threshold: n.opts.threshold.unwrap_or(1),
                within: n.opts.within.unwrap_or(10_000),
                max_hops: n.opts.max_hops,
                gather: n.opts.gather,
                out: Vec::new(),
                ..self.nodes[from].clone()
            });
        }
        let ids: HashMap<&str, usize> = plan.net.nodes.iter().enumerate().map(|(i, n)| (n.id.as_str(), first + i)).collect();
        let at = |id: &str| ids.get(id).copied();
        for l in &plan.net.links {
            if let (Some(from), Some(to)) = (at(&l.from), at(&l.to)) {
                self.nodes[from].out.push(to);
            }
        }
        self.insts.push(Inst {
            nodes: (first..self.nodes.len()).collect(),
            entry: plan.net.entry.as_deref().and_then(at),
            exit: plan.net.exit.as_deref().and_then(at),
            budget: self.nodes[team].cost.clone(),
        });
        if let Some((_, of)) = self.inspect.as_mut() {
            if let Some(path) = of.get(&list).cloned() {
                of.insert(inst, path);
            }
        }
        inst
    }

    fn plant_net(
        &mut self,
        net: &Network,
        files: &NetFiles,
        inst: u32,
        _owner: Option<usize>,
        prefix: &str,
        dir: PathBuf,
    ) -> Result<(), String> {
        self.insts.push(Inst {
            nodes: Vec::new(),
            entry: None,
            exit: None,
            budget: net.budget.clone(),
        });
        let mut local: HashMap<String, usize> = HashMap::new();
        // The first entry of each shared neuron file at each place (this machine
        // or a peer): the others there run in its process (2.10).
        let mut shared: HashMap<(&str, Option<usize>), usize> = HashMap::new();
        if inst == 0 {
            // Only the outer network can carry a ground (4.5, which refuses a
            // composed one): its instance is 0 here, and the generator and
            // the per-place state start with the run.
            self.ground = net.ground.as_ref().map(GroundState::of);
            // A carried ground (4.5.1) is in place before the first event
            // and touches nothing else: not the generator, not an event.
            if let Some((lines, start)) = self.carry_in.take() {
                let ground = self
                    .ground
                    .as_mut()
                    .ok_or("a carried ground, and the network declares no ground (4.5.1)")?;
                ground.places = crate::journal::carry(&lines, &net.name, ground.evaporate, start)?;
                self.carried = ground.places.len();
            }
        }
        for n in net.nodes.iter() {
            let node = self.nodes.len();
            local.insert(n.id.clone(), node);
            // A placed neuron (decision 0013, P2): the key is the node's path
            // in the tree (`audit`, `review/wrap`), so a composed node inside a
            // hosted graph can be placed too — nesting all the way down.
            let prog = format!("{}{}", prefix, n.id);
            let peer = self.peers.as_ref().and_then(|p| p.place(&prog, n.copy_of.is_some()));
            let (cmd, env) = match &n.kind {
                Kind::Run(cmd) | Kind::Serve(cmd) => (cmd.clone(), n.opts.env.clone()),
                _ => (Vec::new(), Vec::new()),
            };
            // The neuron's own settings: read beside the file that declares
            // its program, for the names it lists (decision 0022, point 6).
            let settings = crate::settings::for_names(n.settings_dir.as_deref().unwrap_or(&dir), &env)
                .map_err(|bad| format!("neuron {}: its settings file {}", prog, bad))?;
            // cwd: the `cwd` option (a relative one is relative to the
            // declaring file's directory: a value in the file means what the
            // file means), else that directory itself (SPEC 2.4).
            let cwd = n
                .opts
                .cwd
                .clone()
                .map(|c| {
                    if PathBuf::from(&c).is_absolute() {
                        PathBuf::from(&c)
                    } else {
                        dir.join(&c)
                    }
                })
                .or_else(|| Some(dir.clone()));
            let cwd = match peer {
                Some(_) => crate::peers::cwd_on_a_peer(n, &dir, &self.root),
                None => cwd,
            };
            // Confined (decision 0018): the command becomes the sandbox's,
            // with a profile built from this neuron's `may`. An entry the
            // sandbox cannot hold refuses the plant, before anything starts.
            let cmd = match &self.confine {
                Some(confine) if !cmd.is_empty() && peer.is_none() => {
                    confine.wrap(&prog, &cmd, cwd.as_deref().unwrap_or(&dir), n.opts.may.as_ref())?
                }
                _ => crate::confine::Held::free(cmd),
            };
            let cmd = cmd.claiming(n.opts.claims && matches!(n.kind, Kind::Run(_)));
            if inst != 0 && n.opts.effect {
                self.inner_effects = true;
            }
            let serve = match n.share.as_ref().filter(|_| matches!(n.kind, Kind::Serve(_))) {
                Some(share) => *shared.entry((share.file.as_str(), peer)).or_insert(node),
                None => node,
            };
            self.nodes.push(INode {
                serve,
                share: n.share.as_ref().map(|s| s.args.clone()),
                inst,
                places: node,
                copy_of: n.copy_of.clone(),
                peer,
                kind: n.kind.clone(),
                display: n.id.clone(),
                threshold: n.opts.threshold.unwrap_or(1),
                within: n.opts.within.unwrap_or(10_000),
                max_hops: n.opts.max_hops,
                timeout: n.opts.timeout.unwrap_or(30_000),
                silence: n.opts.silence,
                max_inflight: n.opts.max_inflight,
                effect: n.opts.effect,
                each: n.opts.each,
                retry: n.opts.retry,
                gather: n.opts.gather,
                cost: n.opts.cost.clone(),
                claims: n.opts.claims,
                out: Vec::new(),
                prog,
                cmd,
                may: n.opts.may.clone().filter(|_| peer.is_some()),
                cwd,
                env,
                settings,
            });
        }
        for n in net.nodes.iter() {
            if let Kind::Team(team) = &n.kind {
                let node = local[&n.id];
                let list = self.insts.len() as u32;
                self.teams.insert(node, list);
                self.inst_paths.push((list, format!("{}{}", prefix, n.id)));
                let helpers = Network {
                    name: String::new(),
                    description: String::new(),
                    budget: None,
                    ground: None,
                    entry: None,
                    exit: None,
                    nodes: team.helpers.to_vec(),
                    links: Vec::new(),
                };
                self.plant_net(&helpers, files, list, Some(node), &format!("{}{}/", prefix, n.id), team.dir.clone())?;
            }
            if let Kind::Network(p) = &n.kind {
                let node = local[&n.id];
                if self.nodes[node].peer.is_some() {
                    // Hosted by a peer: this engine keeps no inner instance
                    // (0013). The peer holds the file tree and plants it.
                    self.placed_nets.push(format!("{}{}", prefix, n.id));
                    continue;
                }
                // Each entry gets the next vector slot immediately before its
                // depth-first plant, so a nested child cannot jump past an
                // unplanted sibling (SPEC 2.6: one instance per entry).
                let inner_inst = self.insts.len() as u32;
                self.inner_inst_of.insert(node, inner_inst);
                self.inst_paths.push((inner_inst, format!("{}{}", prefix, n.id)));
                let key = crate::net::composed_path(&dir, p);
                let file = files.get(&key).ok_or_else(|| format!("the composed file '{}' is not loaded", p))?;
                let (inner, inner_dir) = (file.net.clone(), file.dir.clone());
                self.plant_net(
                    &inner,
                    files,
                    inner_inst,
                    Some(node),
                    // The instance path joins the parent's: diag/mid/e (5.1).
                    &format!("{}{}/", prefix, n.id),
                    inner_dir,
                )?;
            }
        }
        for l in net.links.iter() {
            if let (Some(&from), Some(&to)) = (local.get(&l.from), local.get(&l.to)) {
                self.nodes[from].out.push(to);
            }
        }
        let this = &mut self.insts[inst as usize];
        this.nodes = net.nodes.iter().map(|n| local[&n.id]).collect();
        this.entry = net.entry.as_ref().and_then(|id| local.get(id).copied());
        this.exit = net.exit.as_ref().and_then(|id| local.get(id).copied());
        Ok(())
    }

    // -----------------------------------------------------------------------
    // The start-up phase (CONFORMANCE 4.2): every serve program in every
    // instance starts first, in the network's order; time zero is the instant
    // the last of them said ready.
    // -----------------------------------------------------------------------

    pub fn start_serves(&mut self) -> Result<(), String> {
        if self.refused.is_some() {
            return Ok(());
        }
        self.inputs_ok()?;
        for node in 0..self.nodes.len() {
            if matches!(self.nodes[node].kind, Kind::Serve(_)) && self.nodes[node].serve == node {
                if !self.serves.contains_key(&node) {
                    let s = self.new_serve(node);
                    self.serves.insert(node, s);
                }
                self.spawn_process(node, false);
            }
        }
        if self.is_real() {
            // The real start-up: wait for every serve program's first line.
            // The run's deadline (a caller's timeout_ms) covers the start-up
            // too (finding 5, 0014): no wait runs past it, and at the instant
            // the start is over for this caller — `run` stops there as timed
            // out, like any run still open at its deadline, after the
            // start's own cleanup.
            while self.harness.is_none() && self.refused.is_none() && self.any_serve_unready() {
                if self.deadline_due() {
                    break;
                }
                let next = self.next_wake();
                let cap = match (next, self.deadline) {
                    (Some(t), Some(d)) => Some(t.min(d)),
                    (t, d) => t.or(d),
                };
                if self.host_step(cap) {
                    continue;
                }
                match next {
                    Some(t) => {
                        self.now = t;
                        if self.deadline_due() {
                            break;
                        }
                        let Some(w) = self.pop() else { break };
                        self.fire(w);
                        self.wake_composed_calls();
                    }
                    None => {
                        // Only host events can arrive: wait for one, never
                        // past the run's deadline.
                        if !self.host_step(self.deadline) {
                            break;
                        }
                    }
                }
            }
        } else {
            while self.any_serve_unready() {
                let Some(Reverse((t, _, _))) = self.heap.peek().copied() else {
                    break;
                };
                self.now = t;
                let Some(w) = self.pop() else { break };
                self.fire(w);
                if self.harness.is_some() {
                    break;
                }
            }
        }
        if self.harness.is_none() && self.any_serve_unready() {
            if self.is_real() && self.refused.is_none() && self.deadline_due() {
                // The run's deadline covered the start-up (finding 5, 0014):
                // not a refusal — the caller's `run` stops as timed out at
                // once, after the start's cleanup, the way any run with work
                // still open at its deadline does.
            } else if let Some(why) = self.refused.clone() {
                return Err(why);
            } else {
                return Err("a serve program never became ready".into());
            }
        }
        self.t_zero = self
            .serves
            .values()
            .filter_map(|s| s.cur.as_ref())
            .filter(|p| p.ready)
            .map(|p| p.ready_at)
            .max()
            // With no serve, a real run starts after load and plant; a
            // virtual host stays on its virtual clock.
            .unwrap_or_else(|| if self.is_real() { host::clock_ms() } else { self.now });
        if self.is_real() && self.serves.values().any(|s| s.failed) {
            // A serve that failed for good was waited for as well, and may
            // have been the last: the run starts now, not at a `ready` that
            // can be seconds old, or its first calls would be late at once.
            self.t_zero = self.t_zero.max(self.now);
        }
        if self.is_real() {
            // The clock starts here (Appendix C): from now on, an event's
            // time is ms since time zero, and events are reported.
            self.reporting = true;
        }
        self.time_zero_known();
        Ok(())
    }

    /// Time zero is known (`t` = 0, 7.2). A carried entry dated after it
    /// reads as 0 there: an entry never grows younger (4.5.1). With a journal
    /// the `run` line says the instant (4.5.2): a virtual host's zero is the
    /// instant the carried entries were counted from (a fixture's is 0); a
    /// real one's is the wall clock at that moment, and entries carried before
    /// it (a hosted graph waits for its first call) are counted from it, so
    /// they age the time between too.
    fn time_zero_known(&mut self) {
        let mut shift = 0;
        if let Some((_, zero)) = &mut self.journal {
            *zero = self.carry_start;
            if self.real.is_some() {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_millis() as i64);
                *zero = now - (host::clock_ms().saturating_sub(self.t_zero)) as i64;
                shift = *zero - self.carry_start;
            }
        }
        if let Some(g) = self.ground.as_mut() {
            for (_, at) in g.places.values_mut() {
                *at = (*at - shift).min(0);
            }
        }
        if let Some((journal, zero)) = &self.journal {
            journal.append(&crate::journal::run_line(*zero));
        }
    }

    fn any_serve_unready(&self) -> bool {
        self.serves
            .iter()
            .any(|(_, s)| !s.failed && (s.cur.is_none() || !s.cur.as_ref().expect("cur").ready))
    }

    // -----------------------------------------------------------------------
    // The run
    // -----------------------------------------------------------------------

    pub fn run(&mut self) -> RunOutcome {
        if let Some(refused) = self.refused.take() {
            let mut outcome = RunOutcome::empty();
            outcome.refused = Some(refused);
            return outcome;
        }
        // Injections are set before the run starts, in listed order; at a tie
        // they go before every wake-up the run sets itself. The run's own arms
        // start at 1_000_000.
        for (i, inp) in self.inputs.iter().enumerate() {
            self.heap.push(Reverse((self.t_zero + inp.at, i as u64, Wake::Inject(i))));
            self.injections += 1;
        }
        let mut timed_out = false;
        if self.is_real() {
            // The one loop of the real host (decision 0020, S4d): a run is
            // that loop with no door of its own — its injections are already
            // on the heap, or arrive on the host's queue from a live producer
            // — and it ends when nothing is left, or at its deadline.
            timed_out = self.drive(&mut RunDoor);
        }
        // The scripted host of the conformance fixtures: no process and no
        // clock but the heap's.
        while !self.is_real() && self.harness.is_none() {
            if self.run_over() {
                break;
            }
            self.tidy();
            let Some(next) = self.next_wake() else { break };
            self.now = next;
            let Some(w) = self.pop() else { break };
            self.fire(w);
            self.wake_composed_calls();
            self.place_drain();
            self.gather_drain();
        }
        if self.is_real() {
            self.end_run_quietly();
        }
        // The last trace finished in the last step: forget it as the others.
        self.tidy();
        let kept = self.sigs.len()
            + self.stale.len()
            + self.pools.len()
            + self.books.len()
            + self.trace_sigs.len()
            + self.trace_works.len()
            + self.forget_later.len()
            + self.groups.values().filter(|held| !held.is_empty()).count()
            + self.gathers.len()
            + self.gather_of.len()
            + self.gather_closed.len();
        RunOutcome {
            events: std::mem::take(&mut self.events),
            refused: self.refused.take(),
            harness: self.harness.take(),
            injected_traces: std::mem::take(&mut self.injected_roots),
            answers: std::mem::take(&mut self.answers),
            event_count: self.event_count,
            kept,
            timed_out,
        }
    }

    /// The loop of the real host (decision 0020, S4d): one for a run and for
    /// a hosted file. What differs between them is the door: how work
    /// arrives from outside, which deadline caps a wait, and whether the loop
    /// ends when nothing is left. Returns whether it stopped at a deadline.
    fn drive(&mut self, door: &mut dyn Door) -> bool {
        loop {
            if !door.take(self) {
                return false;
            }
            if self.harness.is_some() {
                return false;
            }
            let ends = door.ends_when_over();
            self.deadline = door.deadline(self);
            if ends {
                if self.run_over() {
                    return false;
                }
                if self.deadline_due() {
                    return true;
                }
            }
            match self.real_step() {
                Step::DeadlineDue if ends => return true,
                // Quiet, with a live producer that may still inject: the
                // loop waits for it.
                Step::Idle if ends && !self.live_inputs => return false,
                Step::Advanced | Step::DeadlineDue | Step::Idle => {}
            }
        }
    }

    /// One step of the engine on the real host: `drive` is this step and
    /// what its door decides.
    ///
    /// A host event read before the next wake-up goes first; its time is when
    /// the host read it. At the wake-up's own instant only the outcome that
    /// wake-up ends the wait for goes first (6.2 rule 7, `ended_by`); anything
    /// else goes after it, for the wake-up was set before the event was read
    /// (rule 1; an injection, before the run). A deadline caps every wait:
    /// the pump never blocks past it. A process outcome may have emptied a
    /// composed call's inside, so 2.6 step 3's check follows every advance
    /// (only a wake-up used to make it, and the real host would otherwise
    /// wait for the composed call's timeout).
    fn real_step(&mut self) -> Step {
        self.tidy();
        let next = self.next_wake();
        let cap = match (next, self.deadline) {
            (Some(t), Some(d)) => Some(t.min(d)),
            (t, d) => t.or(d),
        };
        if self.host_step(cap) {
            self.place_drain();
            self.gather_drain();
            self.cap_drain();
            self.wake_composed_calls();
            return Step::Advanced;
        }
        // The wait ran to its cap. When the cap was the deadline and not the
        // next wake-up, the instant is the deadline's: the wake-up is not due
        // yet and must not fire early.
        if let Some(d) = self.deadline {
            if next.is_none_or(|t| d < t) {
                self.now = self.now.max(d);
            }
        }
        if self.deadline_due() {
            return Step::DeadlineDue;
        }
        self.now = next.unwrap_or_else(|| self.now + 65_536);
        let Some(w) = self.pop() else {
            // The heap is empty and nothing is due: only a process outcome
            // can move things on. The pump waits to the deadline when one is
            // set, and to nothing at all when none is.
            if self.host_step(self.deadline) {
                self.place_drain();
                self.gather_drain();
                self.cap_drain();
                self.wake_composed_calls();
                return Step::Advanced;
            }
            if self.deadline_due() {
                return Step::DeadlineDue;
            }
            return Step::Idle;
        };
        self.fire(w);
        self.place_drain();
        self.gather_drain();
        self.cap_drain();
        self.wake_composed_calls();
        Step::Advanced
    }

    /// Is the run's deadline due (set by a caller's `timeout_ms`)? Only the
    /// real host has one: the scripted host of the conformance run never sets
    /// a deadline, and its loop is never asked about one.
    fn deadline_due(&self) -> bool {
        matches!(self.deadline, Some(d) if self.now >= d)
    }

    /// A serve start the worker could not even take (decision 0013, P1): a
    /// start failure with the wire's own word, for a generation the engine
    /// still waits on; a late word about a generation already replaced is
    /// dropped, as its lines are (3.2's generation checks).
    fn host_serve_start_failed(&mut self, server: usize, gen: usize, why: String, away: bool) {
        let valid = self
            .serves
            .get(&server)
            .and_then(|s| s.cur.as_ref())
            .map(|p| p.gen == gen && !p.ready)
            .unwrap_or(false);
        if !valid {
            return;
        }
        self.start_failed(server, gen, why, away);
    }

    /// The groups of level 0 calls that still have a member. A call of long ago
    /// keeps its id here, which may be a stranger's by now: asked just before
    /// the groups are signalled.
    fn l0_groups(&self) -> Vec<i32> {
        self.l0s
            .held_iter()
            .filter_map(|p| p.gid)
            .filter(|g| host::group_alive(*g))
            .collect()
    }

    /// The end of a real run (SPEC 3.2's shutdown, Appendix C): stdin closed
    /// everywhere, then SIGTERM to what still lives after 2 s and SIGKILL 2 s
    /// later, silently; the run returns after the processes are gone. The
    /// groups of finished calls that left a member behind are stopped the
    /// same way (decision 0001: the engine kills a call's process group).
    fn end_run_quietly(&mut self) {
        self.desk_close();
        if let Some(peers) = self.peers.as_mut() {
            peers.abort_all();
        }
        let mut serve_gids: Vec<i32> = Vec::new();
        let mut close: Vec<(usize, usize)> = Vec::new();
        for (node, s) in self.serves.iter() {
            let Some(p) = s.cur.as_ref() else { continue };
            if let Some(g) = p.gid {
                close.push((*node, p.gen));
                serve_gids.push(g);
            }
        }
        for (node, gen) in &close {
            self.host().l1_close(*node, *gen);
        }
        serve_gids.extend(self.grace_gids());
        self.host().end_run(&serve_gids);
        let l0_gids = self.l0_groups();
        if !l0_gids.is_empty() {
            self.host().end_run(&l0_gids);
        }
    }

    /// The groups of a run that did not end politely (a harness failure
    /// unwinds): every serve program and every level 0 call's group stopped
    /// at once — term, then the kill for whatever stays. A group the run's
    /// own teardown ended is dead to this, the way `kill_group` reads dead
    /// ids.
    pub fn kill_leftovers(&mut self) {
        self.desk_close();
        if let Some(peers) = self.peers.as_mut() {
            peers.abort_all();
        }
        if self.real.is_none() {
            return;
        }
        let mut serve_gids: Vec<i32> = Vec::new();
        for s in self.serves.values() {
            let Some(p) = s.cur.as_ref() else { continue };
            if let Some(g) = p.gid {
                serve_gids.push(g);
            }
        }
        serve_gids.extend(self.grace_gids());
        self.host().end_refused(&serve_gids);
        let l0_gids = self.l0_groups();
        if !l0_gids.is_empty() {
            self.host().end_refused(&l0_gids);
        }
    }

    /// Is the run over (SPEC 6.2 rule 6): nothing running, queued or held, no
    /// injection still to come, and no cancelled work left behind (a cut
    /// level 0 group, a cancelled level 1 call's slot, a kill grace). A
    /// restart delay, an idle ping or a pong deadline is not work.
    fn run_over(&self) -> bool {
        !self.live_inputs
            && self.injections == 0
            && self.obs_pending == 0
            && self.works.from(self.low).all(|w| w.done)
            && self.groups.values().all(|list| list.is_empty())
            && !self.serves.values().any(|s| !s.graces.is_empty())
    }

    /// The run's next wake-up, or `None` when the heap is empty: the loop
    /// waits to that instant (or until a host event arrives first).
    fn next_wake(&self) -> Option<u64> {
        self.heap.peek().map(|Reverse((t, _, _))| *t)
    }

    fn arm(&mut self, t: u64, w: Wake) {
        self.seq += 1;
        self.heap.push(Reverse((t, self.seq, w)));
    }

    fn pop(&mut self) -> Option<Wake> {
        self.heap.pop().map(|Reverse((_, _, w))| w)
    }

    /// Is this wake-up the end of a wait still on for something outside: a
    /// call's outcome, a start's `ready`, a cancelled call's slot, a `pong`?
    /// (A wait that is over leaves its wake-up behind, which does nothing.)
    fn awaits(&self, w: Wake) -> bool {
        let up = |server: usize, gen: usize| self.serves.get(&server).and_then(|s| s.cur.as_ref()).filter(|p| p.gen == gen);
        match w {
            // A composed call's timeout was set before anything inside it
            // began, so what happens inside at its instant is too late
            // (`start_composed`); a placed one is no different.
            Wake::CallTimeout { work } => self
                .works
                .get(work)
                .is_some_and(|w| w.running() && !w.cut && !w.reported && w.kind != WKind::Composed),
            Wake::StartDeadline { server, gen } => up(server, gen).is_some_and(|p| !p.ready),
            Wake::SlotDeadline { server, gen, re } => up(server, gen).is_some_and(|p| p.slots.iter().any(|s| s.re == re)),
            Wake::PongDeadline { server, gen, n } => up(server, gen).is_some() && self.serves[&server].ping_open == Some(n),
            _ => false,
        }
    }

    /// Does this event end the wait that the wake-up `w` ends otherwise? Then
    /// it is in time at that very instant: a wait is too long only when it is
    /// strictly longer than its `timeout` (SPEC 6.2 rule 7).
    fn ended_by(&self, w: Wake, ev: &host::Ev) -> bool {
        use host::Ev;
        // A reply to the call `re`, or the word of a process that failed.
        let replies = |v: &Value, re: u64| match v.get("re") {
            Some(of) => of.as_u64() == Some(re),
            None => type_field(v) == Some("error"),
        };
        match (w, ev) {
            (Wake::CallTimeout { work }, Ev::L0Done { l0, .. }) => self.works[work].l0 == Some(*l0),
            (Wake::CallTimeout { work }, Ev::HttpDone { idx, .. }) => self.works[work].http == Some(*idx),
            // The desk's tick ends this call's wait only when an answer to
            // its own item is waiting (issue #73): one to another item goes
            // after this timeout, as another call's outcome does.
            (Wake::CallTimeout { work }, Ev::Desk) => {
                let w = &self.works[work];
                w.kind == WKind::Human
                    && w.desk
                        .as_deref()
                        .is_some_and(|item| self.desk.as_ref().is_some_and(|d| d.has_reply_for(item)))
            }
            (Wake::CallTimeout { work }, Ev::L1Line { server, line, .. }) => {
                let w = &self.works[work];
                // Junk fails a call only when exactly one holds a slot (3.2);
                // with more it is a note, which waits for the timeout (#73).
                let alone = || {
                    self.serves
                        .get(server)
                        .and_then(|s| s.cur.as_ref())
                        .is_some_and(|p| p.slots.len() == 1)
                };
                w.kind == WKind::Serve
                    && self.srv(w.node) == *server
                    && match line {
                        Line::Obj(v) if is_protocol_object(v) => replies(v, w.re),
                        Line::Obj(_) | Line::Text(_) => alone(),
                        Line::Overlong => true,
                    }
            }
            (Wake::CallTimeout { work }, Ev::L1Down { server, .. }) => {
                self.works[work].kind == WKind::Serve && self.srv(self.works[work].node) == *server
            }
            (Wake::StartDeadline { server, gen }, Ev::L1Line { server: s, gen: g, .. })
            | (Wake::StartDeadline { server, gen }, Ev::ServeStartFailed { server: s, gen: g, .. })
            | (
                Wake::StartDeadline { server, gen } | Wake::SlotDeadline { server, gen, .. } | Wake::PongDeadline { server, gen, .. },
                Ev::L1Down { server: s, gen: g, .. },
            ) => (server, gen) == (*s, *g),
            (Wake::SlotDeadline { server, gen, re }, Ev::L1Line { server: s, gen: g, line }) => {
                (server, gen) == (*s, *g)
                    && match line {
                        Line::Obj(v) => replies(v, re),
                        Line::Text(_) => false,
                        Line::Overlong => true,
                    }
            }
            (Wake::PongDeadline { server, gen, .. }, Ev::L1Line { server: s, gen: g, line }) => {
                // With a `silence` any message says that the process is alive.
                let any = self.serves.get(&server).is_some_and(|s| s.asked_while_busy);
                (server, gen) == (*s, *g) && matches!(line, Line::Obj(v) if type_field(v) == Some("pong") || (any && is_protocol_object(v)))
            }
            _ => false,
        }
    }

    /// One event from the real host, if one was read before the engine's next
    /// wake-up, or at it when it is what that wake-up waits for (or, with
    /// `None` for the cap, one at all): the time is when the host read it. `true` when an
    /// event was taken.
    ///
    /// The cap of the wait is a generous bound, not a promise: the heap is
    /// never empty while anything is open (every running call has a timeout
    /// armed), so the fallback keeps the run from hanging on a process the
    /// host can no longer report on.
    fn host_step(&mut self, cap: Option<u64>) -> bool {
        // What the engine started for the peers since it last waited leaves
        // together (decision 0030, step 4).
        if let Some(peers) = self.peers.as_mut() {
            peers.flush();
        }
        let cap = cap.or_else(|| Some(self.now + 65_536));
        // At the run's own deadline nothing more is taken.
        let wait = self
            .heap
            .peek()
            .filter(|Reverse((t, _, w))| Some(*t) == cap && self.deadline != cap && self.awaits(*w))
            .map(|Reverse((_, _, w))| *w);
        let eng: &Engine = self;
        let ends_it = wait.map(|w| move |ev: &host::Ev| eng.ended_by(w, ev));
        let host = self.real.as_ref().expect("the real host");
        let Some(m) = host.pump_to(cap, ends_it.as_ref().map(|f| f as &dyn Fn(&host::Ev) -> bool)) else {
            return false;
        };
        self.now = self.now.max(m.t);
        match m.ev {
            host::Ev::L0Done { l0, out, started, used } => self.host_l0_done(l0, out, started, used),
            host::Ev::L1Line { server, gen, line } => self.consume_line(server, gen, line),
            host::Ev::L1Down { server, gen, exited, lost } => self.host_l1_down(server, gen, exited, lost),
            host::Ev::ServeStartFailed { server, gen, why, away } => self.host_serve_start_failed(server, gen, why, away),
            host::Ev::HttpDone { idx, out } => self.host_http_done(idx, out),
            host::Ev::Desk => self.drain_desk(),
            host::Ev::Inject(inp) => self.live_inject(*inp),
            host::Ev::InputsClosed => self.live_inputs = false,
            // Something outside the queue wants the loop's attention (a call
            // or a cancel for a hosted graph): taking it is the whole effect.
            host::Ev::Nudge => {}
        }
        true
    }
}

/// A panic in the middle of a run unwinds past the run's own end; its programs
/// end all the same, before whoever catches the panic goes on.
impl Drop for Engine {
    fn drop(&mut self) {
        if std::thread::panicking() {
            // A second panic here would end the process on the spot.
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.kill_leftovers()));
        }
    }
}

// ---------------------------------------------------------------------------
// The wake-ups
// ---------------------------------------------------------------------------

impl Engine {
    fn fire(&mut self, w: Wake) {
        match w {
            Wake::Inject(i) => self.fire_inject(i),
            Wake::ObserverInject(j) => self.fire_obs_inject(j),
            Wake::CallEnd { work } => self.fire_call_end(work),
            Wake::CallTimeout { work } => self.fire_call_timeout(work),
            Wake::Within { work } => self.fire_within(work),
            Wake::GatherWithin { emission } => self.fire_gather_within(emission),
            Wake::L1Reply { work } => self.fire_l1_reply(work),
            Wake::CancelReply { work } => self.fire_cancel_reply(work),
            Wake::EndAt { server, gen } => self.fire_end_at(server, gen),
            Wake::StartDeadline { server, gen } => self.fire_start_deadline(server, gen),
            Wake::ReadyAt { server, gen } => self.fire_ready_at(server, gen),
            Wake::L0Grace { proc } => self.fire_l0_grace(proc),
            Wake::ServeGrace { server, gen } => self.fire_serve_grace(server, gen),
            Wake::RestartDue { server } => self.fire_restart_due(server),
            Wake::AwayLimit { work, outage } => self.fire_away_limit(work, outage),
            Wake::PingTick { server, gen } => self.fire_ping_tick(server, gen),
            Wake::PongArrive { server, gen, n } => self.fire_pong_arrive(server, gen, n),
            Wake::PongDeadline { server, gen, n } => self.fire_pong_deadline(server, gen, n),
            Wake::SlotDeadline { server, gen, re } => self.fire_slot_deadline(server, gen, re),
            Wake::Retry { work } => self.fire_retry(work),
        }
    }

    // -- The producer's injection (SPEC 4.1) --------------------------------

    fn fire_inject(&mut self, i: usize) {
        self.injections -= 1;
        let inp = self.inputs[i].clone();
        let Some(src) = self.find_source(&inp.source) else {
            self.harness_failure(format!("the injection names unknown source '{}'", inp.source));
        };
        self.inject(src, inp);
    }

    /// A live producer's injection (SPEC 4.1, decision 0020), taken from the
    /// host's queue: a root signal now. One the engine refuses is refused to
    /// the producer — a line on the run's stderr — and the run goes on: a
    /// producer's bad line does not end a run that others depend on.
    fn live_inject(&mut self, inp: Input) {
        let refusal = match self.find_source(&inp.source) {
            None => Some(format!("it names '{}', which is not a source of this network", inp.source)),
            Some(_) if inp.replaces.as_ref().is_some_and(|k| k.len() > 256) => {
                Some("its replaces key is longer than 256 bytes".to_string())
            }
            Some(_) => inp.budget.as_ref().and_then(|units| self.injection_budget_ok(units).err()),
        };
        if let Some(why) = refusal {
            use std::io::Write as _;
            let _ = writeln!(std::io::stderr(), "refused an injection: {}", why);
            return;
        }
        let src = self.find_source(&inp.source).expect("checked above");
        self.inject(src, inp);
    }

    /// One injection at the source `src` (SPEC 4.1): a root signal, its
    /// trace, and the trace's pool.
    fn inject(&mut self, src: usize, inp: Input) {
        // The trace and its pool: the budget's ceilings, lowered by the
        // injection's `budget` (10.2).
        let to: Vec<usize> = self.nodes[src].out.clone();
        let id = self.new_signal(
            src,
            to,
            payload_of(inp.payload.clone()),
            0,
            None,
            None,
            inp.replaces.clone(),
            None,
            0,
            None,
        );
        if let Some(pool) = self.outer_pool() {
            self.pools.insert(id, self.lowered(pool, inp.budget.as_ref()));
        }
        self.add_trace(id);
        // The producer's injections are both runs' common part: only the
        // observer's injections are the "traces that start at an injection"
        // of the two-run rule (CONFORMANCE 6).
        self.deliver_signal(id);
    }

    /// The observer's injection (SPEC 9): recorded as a note just before the
    /// injected signal, with the trigger of the event that fired the rule.
    fn fire_obs_inject(&mut self, j: usize) {
        self.obs_pending -= 1;
        let ObsInject {
            source,
            payload,
            replaces,
            trigger,
            ..
        } = self.pending_obs[j].clone();
        let Some(src) = self.find_source(&source) else {
            self.harness_failure(format!("the observer injects into unknown source '{}'", source));
        };
        self.emit(
            0,
            Obj::new()
                .str("type", "note")
                .int("t", self.now_t())
                .str("neuron", self.nodes[src].display.clone())
                .str("what", "inject")
                .str("trigger", trigger.to_string())
                .build(),
        );
        let to: Vec<usize> = self.nodes[src].out.clone();
        let id = self.new_signal(src, to, payload_of(payload), 0, None, None, replaces, None, 0, None);
        if let Some(pool) = self.outer_pool() {
            self.pools.insert(id, pool);
        }
        self.add_trace(id);
        self.injected_roots.push(id);
        self.deliver_signal(id);
    }

    fn find_source(&self, name: &str) -> Option<usize> {
        self.nodes
            .iter()
            .position(|n| n.inst == 0 && n.display == name && matches!(n.kind, Kind::Source))
    }

    // -- A level 0 program's outcome (or a scripted person's) ---------------

    fn fire_call_end(&mut self, work: usize) {
        let state = self.works.get(work).map(|w| (w.running(), w.cut));
        let Some((running, cut)) = state else { return };
        if !running || cut {
            return;
        }
        let kind = self.works[work].kind;
        match kind {
            WKind::Human => {
                let reply = self.works[work].entry.as_ref().map(|e| e.reply.clone()).unwrap_or(Value::Null);
                self.person_replied(work, &reply);
                self.finish_check(None);
            }
            WKind::Run => {
                let reply = self.works[work].entry.as_ref().map(|e| e.reply.clone()).unwrap_or(Value::Null);
                let get = |k: &str| match &reply {
                    Value::Obj(fields) => fields.iter().find(|(f, _)| f == k).map(|(_, v)| v),
                    _ => None,
                };
                let out = if get("quiet").map(|v| v == &Value::Bool(true)).unwrap_or(false) {
                    L0Out::Quiet
                } else if let Some(Value::Str(msg)) = get("error") {
                    L0Out::Fail {
                        code: "exit",
                        msg: format!("exit 1: {}", trim_500(msg)),
                    }
                } else if let Some(Value::Str(text)) = get("junk") {
                    L0Out::Fail {
                        code: "junk",
                        msg: format!("not JSON: {}", trim_2000(text)),
                    }
                } else if get("crash").is_some() {
                    let name = match get("crash") {
                        Some(Value::Str(s)) => s.clone(),
                        _ => "SIGKILL".to_string(),
                    };
                    L0Out::Fail {
                        code: "exit",
                        msg: format!("signal {name}: "),
                    }
                } else if get("overlong").map(|v| v == &Value::Bool(true)).unwrap_or(false) {
                    L0Out::Overlong
                } else if get("hang").map(|v| v == &Value::Bool(true)).unwrap_or(false) {
                    // Never ends by itself: only the run's other wake-ups
                    // reach it.
                    return;
                } else if let Some(p) = get("answer") {
                    L0Out::Answer {
                        payload: payload_of(p.clone()),
                    }
                } else {
                    self.harness_failure(format!("the reply of the level 0 call {} is not an outcome", work));
                };
                if !matches!(out, L0Out::Overlong) && get("crash").is_none() {
                    self.claim(work, get("used"));
                }
                self.l0_finished(work, out);
                self.finish_check(None);
            }
            _ => {}
        }
    }

    /// A level 0 program is over (SPEC 3.1): the commit just before the
    /// outcome event (10.4), then the event, and for an over-long output the
    /// kill that follows its error. `done` waits for the bookkeeping too: a
    /// cut level 0 call is finished when its process group is gone.
    fn l0_finished(&mut self, work: usize, out: L0Out) {
        let node = self.works[work].node;
        match out {
            L0Out::Quiet => self.call_replied(work, Outcome::Quiet),
            L0Out::Answer { payload } => {
                self.call_replied(
                    work,
                    Outcome::Answer {
                        payload,
                        to: None,
                        replaces: None,
                        items_to: None,
                    },
                );
            }
            L0Out::Fail { code, msg } => {
                self.fail_call(work, code, &msg);
            }
            L0Out::Overlong => {
                // The commit comes before the error (probe q2); the finished
                // event is due then the kill note, the step's last word (6.3).
                self.commit_call(work);
                self.emit_fail(work, "output", "output too large");
                self.set_done(work);
                self.finish_check(None);
                if let Some(l0) = self.works[work].l0 {
                    let killed = self.kill_l0_group_now(l0);
                    if killed {
                        self.emit(0, self.node_note(node, "kill"));
                    }
                }
                return;
            }
        }
        // The program is over (its output and exit arrived); with `leaves` a
        // member of the group survives, until the engine silently kills it
        // (the real host does right after this) or the run ends (5.4).
        if let Some(l0) = self.works[work].l0 {
            self.l0s[l0].leader_alive = false;
        }
        self.set_done(work);
        self.finish_check(None);
    }

    fn person_replied(&mut self, work: usize, reply: &Value) {
        let get = |k: &str| match reply {
            Value::Obj(fields) => fields.iter().find(|(f, _)| f == k).map(|(_, v)| v),
            _ => None,
        };
        if get("quiet").map(|v| v == &Value::Bool(true)).unwrap_or(false) {
            self.call_replied(work, Outcome::Quiet);
        } else if let Some(Value::Str(text)) = get("answer") {
            let payload = PVal::Text(text.clone());
            self.call_replied(
                work,
                Outcome::Answer {
                    payload,
                    to: None,
                    replaces: None,
                    items_to: None,
                },
            );
        } else if get("hang").map(|v| v == &Value::Bool(true)).unwrap_or(false) {
            // The person never answers; the timeout or staleness ends the call.
        } else {
            self.harness_failure(format!("the person of work {} answers something that is not text", work));
        }
        self.set_done(work);
    }

    // -- Timeouts -----------------------------------------------------------

    /// The call's timeout (SPEC 6.1, 6.3): the outcome event, then the cancel;
    /// for level 0 the commit follows the cancel and term notes.
    fn fire_call_timeout(&mut self, work: usize) {
        let running = self.works.get(work).map(|w| w.running() && !w.cut).unwrap_or(false);
        if !running {
            return;
        }
        self.timeout_call(work);
        self.finish_check(None);
    }

    fn timeout_call(&mut self, work: usize) {
        let node = self.works[work].node;
        let msg = format!("timed out after {} ms", self.nodes[node].timeout);
        self.emit_fail(work, "timeout", &msg);
        match self.works[work].kind {
            WKind::Run => {
                self.emit(0, self.node_note(node, "cancel"));
                self.terminate_l0(self.works[work].l0.expect("l0"));
            }
            WKind::Human => {
                self.desk_set_status_work(work, crate::desk::Status::TimedOut);
                self.emit(0, self.node_note(node, "cancel"));
                self.commit_call(work);
                self.set_done(work);
            }
            WKind::Http => {
                self.emit(0, self.node_note(node, "cancel"));
                self.cancel_http(work);
                self.commit_call(work);
                self.set_done(work);
            }
            WKind::Serve => {
                // The cancel line; the slot is kept until the neuron replies
                // for it or the deadline passes (3.2); a commit waits for the
                // slot to free.
                self.emit(0, self.node_note(node, "cancel"));
                self.arm_on_cancel(work);
                if let Some(p) = self.proc_of(node) {
                    for slot in p.slots.iter_mut() {
                        if slot.work == work {
                            slot.cancelled = true;
                        }
                    }
                }
                let re = self.works[work].re;
                self.send_cancel_line(node, re);
                // The deadline carries the process generation: a slot
                // deadline is a decision about ONE call on ONE process (the
                // process it began on), never about the neuron's next one
                // (finding 7, 0014).
                let gen = self.proc_of(node).map(|p| p.gen).unwrap_or(0);
                let server = self.srv(node);
                self.arm(self.now + self.silence_of(node), Wake::SlotDeadline { server, gen, re });
            }
            WKind::Composed => {
                self.emit(0, self.node_note(node, "cancel"));
                if let Some(l0) = self.works[work].l0 {
                    self.terminate_l0(l0);
                } else {
                    // The timeout of a composed effect call ends its started
                    // effects too (11.3, 11.5). A hosted file's caller is no
                    // effect neuron: its effects are the worker's own.
                    self.composed_cancel_inner(work, self.nodes[node].effect);
                    self.commit_call(work);
                    self.set_done(work);
                }
            }
        }
    }

    /// When the call's entry carries `onCancel`, the cancel line the engine
    /// sends is answered `after` ms later (5.1); the scheduled reply is
    /// abandoned.
    fn arm_on_cancel(&mut self, work: usize) {
        if let Some(entry) = self.works[work].entry.clone() {
            if let Some((after, _)) = entry.on_cancel {
                self.arm(self.now + after, Wake::CancelReply { work });
            }
        }
    }

    // -- The within expiry of a held input ----------------------------------

    fn fire_within(&mut self, work: usize) {
        let state = self.works.get(work).map(|w| (w.st, w.done));
        if state != Some((WSt::Held, false)) {
            return;
        }
        let sig = self.works[work].sig;
        let (node, trace) = (self.works[work].node, self.works[work].trace);
        self.emit_drop(sig, node, "expired", None);
        self.set_done(work);
        self.remove_from_group(node, trace, work);
        self.finish_check(None);
    }
}

impl Engine {
    // -- Events -------------------------------------------------------------

    fn note_ev_extra(&self, node: usize, what: &str, line: Option<u64>, text: Option<String>) -> Value {
        let mut o = Obj::new()
            .str("type", "note")
            .int("t", self.now_t())
            .str("neuron", self.nodes[node].display.clone())
            .str("what", what);
        if let Some(line) = line {
            o = o.int("line", line as i64);
        }
        if let Some(text) = text {
            o = o.str("text", text);
        }
        o.build()
    }

    /// A note about a neuron's process: the events of the inside of a composed
    /// neuron are sealed (2.6), so the note carries its instance.
    fn node_note(&self, node: usize, what: &str) -> Value {
        self.note_ev_extra(node, what, None, None)
    }

    fn emit_node_note(&mut self, node: usize, what: &str) {
        let inst = self.nodes[node].inst;
        let ev = self.note_ev_extra(node, what, None, None);
        self.emit(inst, ev);
    }

    /// A drop (SPEC 7.2): the signal the work was for, plus neuron, reason,
    /// and the phase on a `replaced` drop.
    fn emit_drop(&mut self, sig: u64, node: usize, reason: &str, phase: Option<&str>) {
        let sigrec = self.sigs[&sig].clone();
        self.emit(
            sigrec.inst,
            self.sig_event(sig, "drop")
                .set("neuron", Value::Str(self.nodes[node].display.clone()))
                .str("reason", reason)
                .set_if("phase", phase.map(|p| Value::Str(p.to_string())))
                .set("payload", sigrec.payload.shaped())
                .build(),
        );
    }

    /// An error or, for a started effect call whose outcome cannot be known,
    /// an `unknown` with the same fields and the same code (11.3). A failure
    /// inside a composed neuron marks its call failed (2.6 step 3).
    fn emit_fail(&mut self, work: usize, code: &str, msg: &str) {
        // For an effect neuron every failure of a started call but the
        // neuron's own is `unknown` (11.3); `budget`, `start` and `neuron`
        // mean the call never ran or the neuron says its own word.
        let unknown = !matches!(code, "budget" | "plan" | "start" | "neuron");
        self.emit_failure(work, code, msg, unknown);
    }

    /// A failure of a call that never started (a spawnFails, 5.2): never
    /// unknown, whatever the neuron's effect says.
    fn emit_fail_unstarted(&mut self, work: usize, code: &str, msg: &str) {
        self.emit_failure(work, code, msg, false);
    }

    fn emit_failure(&mut self, work: usize, code: &str, msg: &str, unknown: bool) {
        let node = self.works[work].node;
        // A composed effect call is an effect call once an effect inside it
        // has started (11.5): before that nothing happened, and its failure
        // is an error.
        let effect = self.nodes[node].effect && (self.works[work].kind != WKind::Composed || self.works[work].effect_started);
        let what = if effect && unknown { "unknown" } else { "error" };
        let drop_sig = self.fail_sig_of(work);
        let sigrec = self.sigs[&drop_sig].clone();
        self.emit(
            sigrec.inst,
            self.sig_event(drop_sig, what)
                .set("neuron", Value::Str(self.nodes[node].display.clone()))
                .str("message", msg)
                .str("code", code)
                .set("payload", sigrec.payload.shaped())
                .build(),
        );
        self.works[work].reported = true;
        if self.arrange_retry(work, code) {
            // Not the call's outcome yet (2.4): a composed call it is inside
            // has no failed neuron until the last attempt fails.
            return;
        }
        {
            if let Some(cw) = sigrec.owner_call {
                // The wording the peer's worker logs when this instance's
                // call fails: the wire says the boundary's fixed `inner`,
                // and sealing keeps this out of the run's records.
                // A composed call that failed for a cause of its own inside
                // hands that cause up: the first one is the one logged.
                if self.hosting {
                    let cause = self.inner_why.remove(&work).unwrap_or_else(|| msg.to_string());
                    self.inner_why.entry(cw).or_insert(cause);
                }
                self.works[cw].fail_inner = true;
            }
        }
    }

    /// `retry` (SPEC 2.4): after a failed attempt that leaves attempts, the
    /// `retry` note and a new attempt of the same call, waiting work until
    /// its wait is over. Never after a `budget` or `start` failure, and never
    /// for a call that went stale.
    fn arrange_retry(&mut self, work: usize, code: &str) -> bool {
        let node = self.works[work].node;
        let Some((times, wait)) = self.nodes[node].retry else {
            return false;
        };
        let w = &self.works[work];
        if matches!(code, "budget" | "plan" | "start") || w.stale_marked || w.cut || w.attempt > times {
            return false;
        }
        let (sig, inputs, attempt) = (w.sig, w.inputs.clone(), w.attempt + 1);
        let note = Obj::new()
            .str("type", "note")
            .int("t", self.now_t())
            .str("neuron", self.nodes[node].display.clone())
            .str("what", "retry")
            .str("trigger", self.fail_sig_of(work).to_string())
            .int("attempt", attempt as i64)
            .int("wait", wait as i64)
            .build();
        self.emit(self.nodes[node].inst, note);
        let next = self.make_call(node, sig, WSt::Queued);
        self.works[next].attempt = attempt;
        for &h in &inputs {
            // A threshold call: stale when any of its inputs is (5.4).
            let held = self.works[h].sig;
            let Some(skey) = self.stale_key_of(held) else { continue };
            if let Some(ent) = self.stale.get_mut(&skey).and_then(|list| list.iter_mut().find(|e| e.sig == held)) {
                ent.works.push(next);
            }
        }
        self.works[next].inputs = inputs;
        self.arm(self.now + wait, Wake::Retry { work: next });
        true
    }

    /// The wait is over: the attempt starts as any call does, behind the
    /// calls already waiting for a place (2.4). One dropped while it waited
    /// starts nothing.
    fn fire_retry(&mut self, work: usize) {
        if self.works.get(work).is_none_or(|w| w.done || w.st != WSt::Queued) {
            return;
        }
        self.works[work].st = WSt::Running;
        self.start_new_call(work);
        self.finish_check(None);
    }

    /// The signal an error or drop describes: for a threshold call, the
    /// crossing input (6.1, 5.4).
    fn fail_sig_of(&self, work: usize) -> u64 {
        if let Some(last) = self.works[work].inputs.last() {
            self.works[*last].sig
        } else {
            self.works[work].sig
        }
    }

    fn sig_event(&self, sig: u64, kind: &str) -> Obj {
        let rec = &self.sigs[&sig];
        let mut o = Obj::new()
            .str("type", kind)
            .int("t", self.now_t())
            .str("id", sig.to_string())
            .str("from", self.disp(rec.from))
            .set("to", Value::Arr(rec.to.iter().map(|&t| Value::Str(self.disp(t))).collect()))
            .str("trace", rec.trace.to_string());
        if let Some(rt) = rec.reply_to {
            o = o.str("replyTo", rt.to_string());
        }
        if let Some(c) = rec.cause {
            o = o.str("cause", c.to_string());
        }
        o.int("hops", rec.hops as i64)
    }

    fn emit_signal_event(&mut self, sig: u64) {
        let rec = self.sigs[&sig].clone();
        let mut ev = self.sig_event(sig, "signal").set("payload", rec.payload.shaped()).build();
        if let Some(key) = &rec.replaces {
            if let Value::Obj(fields) = &mut ev {
                fields.push(("replaces".into(), Value::Str(key.clone())));
            }
        }
        self.emit(rec.inst, ev);
    }

    fn finish_check(&mut self, excl: Option<u64>) {
        let held = self.held_by_inner_effects();
        // Which traces still hold inputs at a top-level group, read once; which
        // still have work open is a count kept as work starts and ends. Asking
        // the work itself, for every open trace, cost one times the other:
        // with thousands of calls queued (a burst into a neuron that takes one
        // at a time) every step was slower than the last.
        let grouped: HashSet<u64> = self
            .groups
            .iter()
            .filter(|((node, _), list)| !list.is_empty() && self.nodes[*node].inst == 0)
            .map(|((_, t), _)| *t)
            .collect();
        // Only a quiet trace (no work open) may finish; they are kept in the
        // order the traces began, which is the order they are announced in.
        let pending: Vec<(u64, u64, bool)> = self
            .quiet
            .iter()
            .filter_map(|(seq, trace)| self.traces.get(trace).map(|(_, info)| (*seq, *trace, info)))
            .filter(|(_, trace, info)| !info.finished && Some(*trace) != excl && !self.fanning.contains(trace) && !held.contains(trace))
            .filter(|(_, trace, _)| !self.open_works.contains_key(trace) && !grouped.contains(trace))
            .map(|(seq, trace, info)| (seq, trace, info.exhausted))
            .collect();
        // A finished trace leaves the lists: nothing asks about it again.
        for &(seq, trace, _) in &pending {
            self.traces.remove(&trace);
            self.quiet.remove(&seq);
        }
        for (_, trace, exhausted) in pending {
            self.forget_later.push(trace);
            let mut o = Obj::new()
                .str("type", "finished")
                .int("t", self.now_t())
                .str("trace", trace.to_string());
            o = o.str("status", if exhausted { "exhausted" } else { "done" });
            if let Some(units) = self.outer_pool() {
                if let Some(pool) = self.pools.get(&trace) {
                    o = o.set("remaining", remaining_value(&units, pool));
                }
            }
            self.emit(0, o.build());
        }
    }

    /// A trace begins: it is open until `finish_check` announces it, and quiet
    /// while it has no work open.
    fn add_trace(&mut self, id: u64) {
        self.trace_seq += 1;
        let info = TraceInfo {
            exhausted: false,
            finished: false,
        };
        self.traces.insert(id, (self.trace_seq, info));
        if !self.open_works.contains_key(&id) {
            self.quiet.insert(self.trace_seq, id);
        }
    }

    /// A work record is done: it counts no longer among its trace's open work.
    /// Every place that ends a call ends it here.
    fn set_done(&mut self, work: usize) {
        let w = &mut self.works[work];
        if w.done {
            return;
        }
        w.done = true;
        if let Some(em) = self.gather_target.remove(&work) {
            if let Some(g) = self.gathers.get_mut(&em) {
                g.pending -= 1;
                if g.pending == 0 {
                    self.gather_due.push(em);
                }
            }
        }
        let w = &mut self.works[work];
        if let Some(n) = self.open_works.get_mut(&w.trace) {
            *n -= 1;
            if *n == 0 {
                self.open_works.remove(&w.trace);
                if let Some((seq, _)) = self.traces.get(&w.trace) {
                    self.quiet.insert(*seq, w.trace);
                }
            }
        }
    }

    /// The first work record that may still be open moves up past the ones
    /// that are done, and the traces waiting to be forgotten are tried.
    /// Called once a step: cheap when nothing changed.
    fn tidy(&mut self) {
        while self.low < self.works.len() && self.works[self.low].done {
            self.low += 1;
        }
        if self.forget_later.is_empty() {
            self.drop_done_works();
            return;
        }
        let waiting = std::mem::take(&mut self.forget_later);
        for trace in waiting {
            if self.all_done(trace) {
                self.forget(trace);
            } else {
                self.forget_later.push(trace);
            }
        }
        self.drop_done_works();
    }

    /// The page host (decision 0033) and a live run (decision 0020) do not end
    /// while their producer may still inject, so the records of forgotten
    /// traces go: the front of the list that is done and whose trace is gone.
    /// A run whose inputs are all known keeps every record until it ends.
    fn drop_done_works(&mut self) {
        if self.programs.is_some() || self.live_inputs {
            let traces = &self.trace_works;
            self.works.drop_front(self.low, |w| w.done && !traces.contains_key(&w.trace));
            // A process record goes once its work record has (so a let-go
            // process names a let-go work, read as done) and nothing of the
            // process is left: no leader, no survivor, no place under the
            // cap, no group with a member. No late outcome can name it then.
            let works_base = self.works.base;
            let all = self.l0s.len();
            self.l0s.drop_front(all, |p| {
                p.work < works_base && !p.leader_alive && !p.survivor && !p.holds && p.gid.is_none_or(|g| !host::group_alive(g))
            });
        }
    }

    /// Is every work record of the trace done, the inside of its composed
    /// calls included? A finished trace may still have a cancelled program
    /// winding down (6.2 rule 6); it is forgotten when that is over.
    fn all_done(&self, trace: u64) -> bool {
        self.trace_works.get(&trace).is_none_or(|works| {
            works
                .iter()
                .all(|&w| self.works[w].done && self.works[w].inner_root.is_none_or(|inner| self.all_done(inner)))
        })
    }

    /// Forget a finished trace (decision 0020): its signals with their
    /// payloads, what its work records hold, its place in the staleness map
    /// and the threshold groups, and the same for the inside of each of its
    /// composed calls. The work records themselves stay, emptied: they are
    /// named by their place in the list, and a late wake-up may still name
    /// one (it finds it done, and does nothing).
    fn forget(&mut self, trace: u64) {
        let works = self.trace_works.remove(&trace).unwrap_or_default();
        for &w in &works {
            if let Some(inner) = self.works[w].inner_root {
                self.forget(inner);
            }
            self.inner_why.remove(&w);
            let work = &mut self.works[w];
            work.inputs = Vec::new();
            work.entry = None;
            work.desk = None;
        }
        let sigs: HashSet<u64> = self.trace_sigs.remove(&trace).unwrap_or_default().into_iter().collect();
        for sig in &sigs {
            self.sigs.remove(sig);
        }
        // Finished work is unaffected by staleness (5.4), so its entries were
        // only ever skipped; a threshold group that emptied has nothing held.
        self.stale.retain(|_, list| {
            list.retain(|ent| !sigs.contains(&ent.sig));
            !list.is_empty()
        });
        self.groups.retain(|(_, t), list| *t != trace || !list.is_empty());
        self.gather_of.retain(|sig, _| !sigs.contains(sig));
        self.gather_closed.retain(|_, (_, t)| *t != trace);
        self.pools.remove(&trace);
        self.books.remove(&trace);
    }

    fn disp(&self, node: usize) -> String {
        self.nodes[node].display.clone()
    }
}
// ---------------------------------------------------------------------------
// Signals, staleness, delivery, threshold, and starts
// ---------------------------------------------------------------------------

impl Engine {
    fn outer_pool(&self) -> Option<Units> {
        self.insts[0].budget.clone()
    }

    /// The trace's pool: the budget's ceilings, lowered by the injection's
    /// `budget`. A unit the injection leaves out keeps the ceiling.
    fn lowered(&self, ceiling: Units, units: Option<&Units>) -> Units {
        let mut out = ceiling;
        if let Some(units) = units {
            for (u, amt) in units {
                if let Some(entry) = out.iter_mut().find(|(bu, _)| bu == u) {
                    entry.1 = *amt;
                }
            }
        }
        out
    }

    /// An injection the engine refuses to the producer (SPEC 4.1, 10.2)
    /// refuses the run, before any program of it is started.
    fn inputs_ok(&self) -> Result<(), String> {
        for inp in &self.inputs {
            // (In a fixture an unknown source is the fixture's own mistake.)
            if self.is_real() && self.find_source(&inp.source).is_none() {
                return Err(format!(
                    "an injection names '{}', which is not a source of this network",
                    inp.source
                ));
            }
            if inp.replaces.as_ref().is_some_and(|k| k.len() > 256) {
                return Err("an injection carries a replaces key longer than 256 bytes".into());
            }
            if let Some(units) = &inp.budget {
                self.injection_budget_ok(units)
                    .map_err(|why| format!("an injection was refused to the producer: {}", why))?;
            }
        }
        Ok(())
    }

    fn injection_budget_ok(&self, units: &Units) -> Result<(), String> {
        let Some(ceiling) = self.outer_pool() else {
            return Err("the injection carries a budget but the file has none".into());
        };
        for (u, amt) in units {
            match ceiling.iter().find(|(bu, _)| bu == u) {
                None => return Err(format!("the injection names the unit '{}' which the file lacks", u)),
                Some((_, cap)) if *amt > *cap => {
                    return Err(format!("the injection raises '{}' above the ceiling of the file's budget", u))
                }
                Some(_) => {}
            }
        }
        Ok(())
    }

    /// Create a signal: record it, report it, then make every older signal of
    /// the same (sender, key) stale (SPEC 5.4) — its unfinished work drops in
    /// the order it was created (SPEC 6.2 rule 2a). `trace == None` makes the
    /// signal its own trace's root (an injection, a composed call's inside).
    #[allow(clippy::too_many_arguments)]
    fn new_signal(
        &mut self,
        from: usize,
        to: Vec<usize>,
        payload: PVal,
        hops: u64,
        reply_to: Option<u64>,
        cause: Option<u64>,
        replaces: Option<String>,
        trace: Option<u64>,
        inst: u32,
        owner_call: Option<usize>,
    ) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        let trace = trace.unwrap_or(id);
        let scope = ScopeKey(inst, owner_call.unwrap_or(0));
        self.trace_sigs.entry(trace).or_default().push(id);
        self.sigs.insert(
            id,
            SigRec {
                from,
                to,
                payload,
                hops,
                reply_to,
                cause,
                replaces: replaces.clone(),
                trace,
                inst,
                owner_call,
            },
        );
        self.emit_signal_event(id);
        if let Some(key) = &replaces {
            let sender = self.disp(from);
            let emission = cause.unwrap_or(id);
            let list = self.stale.entry((scope, sender, key.clone())).or_default();
            let doomed: Vec<usize> = list
                .iter()
                .filter(|e| e.emission != emission)
                .flat_map(|e| e.works.clone())
                .collect();
            list.push(StaleEnt {
                sig: id,
                emission,
                works: Vec::new(),
            });
            for work in doomed {
                // One gather's returns do not make each other stale (5.5).
                if self.held_in_gather_of(work, id) {
                    continue;
                }
                self.cut_work(work);
            }
        }
        id
    }

    /// The (scope, sender display, key) a signal lives under, when it has a key.
    fn stale_key_of(&self, sig: u64) -> Option<(ScopeKey, String, String)> {
        let rec = &self.sigs[&sig];
        let key = rec.replaces.as_ref()?;
        Some((ScopeKey(rec.inst, rec.owner_call.unwrap_or(0)), self.disp(rec.from), key.clone()))
    }

    /// The staleness part of a signal's own step: the drops of the work the
    /// signal made stale, in the order that work was created. Called after the
    /// signal's own entry was appended.
    fn stale_and_cut(&mut self, sig: u64) {
        let Some((scope, sender, key)) = self.stale_key_of(sig) else {
            return;
        };
        // Every entry of another emission is older: the forwards of one
        // `each` answer are one emission, and none makes another stale (5.4).
        let doomed: Vec<usize> = match self.stale.get(&(scope, sender, key)) {
            Some(list) => {
                let emission = list.iter().find(|e| e.sig == sig).map(|e| e.emission);
                list.iter()
                    .filter(|e| Some(e.emission) != emission)
                    .flat_map(|e| e.works.clone())
                    .collect()
            }
            None => Vec::new(),
        };
        for work in doomed {
            // The returns of one gather are its inputs together, not newer
            // versions of each other: none makes another stale (5.5).
            if self.held_in_gather_of(work, sig) {
                continue;
            }
            self.cut_work(work);
        }
    }

    /// Is `work` held in the gather that `sig` is also a return of (5.5)?
    fn held_in_gather_of(&self, work: usize, sig: u64) -> bool {
        let node = self.works[work].node;
        if !self.nodes[node].gather || self.works[work].st != WSt::Held {
            return false;
        }
        self.return_of(node, sig)
            .and_then(|em| self.gathers.get(&em))
            .is_some_and(|g| g.held.contains(&work))
    }

    /// Register a work under its signal's (sender, key) entry, so a later
    /// signal of the same key cuts it.
    fn register_work(&mut self, sig: u64, work: usize) {
        let Some(skey) = self.stale_key_of(sig) else { return };
        if let Some(list) = self.stale.get_mut(&skey) {
            if let Some(ent) = list.iter_mut().find(|e| e.sig == sig) {
                ent.works.push(work);
            }
        }
    }

    /// The signal a drop or an error describes: for a threshold call, the
    /// crossing input (SPEC 5.4, 6.1).
    fn drop_sig_of(&self, work: usize) -> u64 {
        if let Some(last) = self.works[work].inputs.last() {
            self.works[*last].sig
        } else {
            self.works[work].sig
        }
    }

    /// A staleness cut (SPEC 5.4): the drop, then, for running work, the
    /// cancel. An effect call is marked, never cut (11.2). A threshold call
    /// reports one drop, for the crossing input.
    fn cut_work(&mut self, work: usize) {
        self.cut_work_how(work, false);
    }

    /// `force` is the timeout of a composed call reaching its inside (11.5):
    /// a started effect call is cut too, as its own timeout would cut it
    /// (11.3).
    fn cut_work_how(&mut self, work: usize, force: bool) {
        // Finished work is unaffected (5.4), and so is a call whose outcome is
        // already out (its timeout's `error`) while its program is still being
        // stopped: one call, one outcome (issue #79).
        if self.works[work].done || self.works[work].cut || self.works[work].reported {
            return;
        }
        match self.works[work].st {
            WSt::Held => {
                let sig = self.works[work].sig;
                let (node, trace) = (self.works[work].node, self.works[work].trace);
                self.emit_drop(sig, node, "replaced", Some("waiting"));
                self.set_done(work);
                self.remove_from_group(node, trace, work);
            }
            WSt::Queued => {
                let sig = self.works[work].sig;
                let node = self.works[work].node;
                self.emit_drop(sig, node, "replaced", Some("waiting"));
                self.set_done(work);
                let server = self.srv(node);
                if let Some(s) = self.serves.get_mut(&server) {
                    s.queue.retain(|&w| w != work);
                }
                self.cap_queue.retain(|&w| w != work);
                self.waiting.retain(|&w| w != work);
            }
            WSt::Running => {
                let node = self.works[work].node;
                // A composed effect call with no effect started inside is cut
                // as any composed call is (11.5).
                let started = self.works[work].kind != WKind::Composed || self.works[work].effect_started;
                if self.nodes[node].effect && started && !force {
                    // No drop, no cancel: the call is marked and runs to its
                    // own end (11.2). Never `cut`: its reply is delivered and
                    // the forward alone is suppressed.
                    self.works[work].stale_marked = true;
                    return;
                }
                let drop_sig = self.drop_sig_of(work);
                let kind = self.works[work].kind;
                self.emit_drop(drop_sig, node, "replaced", Some("running"));
                self.works[work].cut = true;
                self.emit_node_note(node, "cancel");
                match kind {
                    WKind::Run => {
                        self.terminate_l0(self.works[work].l0.expect("level 0 group"));
                    }
                    WKind::Serve => {
                        if let Some(re) = self.slot_re_of(work) {
                            if let Some(p) = self.proc_of(node) {
                                for slot in p.slots.iter_mut() {
                                    if slot.re == re {
                                        slot.cancelled = true;
                                    }
                                }
                                // The generation rides with the slot: the
                                // armed deadline belongs to this process only
                                // (finding 7, 0014).
                                let gen = p.gen;
                                let silence = self.silence_of(node);
                                let server = self.srv(node);
                                self.arm(self.now + silence, Wake::SlotDeadline { server, gen, re });
                            }
                        }
                        // The cancel line is answered as the entry's
                        // `onCancel` writes it, after `after` ms (5.1): the
                        // slot frees then, as with a timeout's cancel.
                        self.arm_on_cancel(work);
                        if let Some(re) = self.slot_re_of(work) {
                            self.send_cancel_line(node, re);
                        }
                    }
                    WKind::Human => {
                        // The question is withdrawn; a late answer finds the
                        // work cut and is discarded.
                        self.desk_set_status_work(work, crate::desk::Status::Withdrawn);
                        self.commit_call(work);
                        self.set_done(work);
                    }
                    WKind::Http => {
                        // The request's socket is shut down both ways; a late
                        // reply is discarded and frees nothing (3.3, 5.4).
                        self.cancel_http(work);
                        self.commit_call(work);
                        self.set_done(work);
                    }
                    WKind::Composed => {
                        // A composed instance on a peer has a level 0 entry for
                        // its cancel (0013); one planted here has none.
                        if let Some(l0) = self.works[work].l0 {
                            self.terminate_l0(l0);
                        } else {
                            self.composed_cancel_inner(work, force);
                            self.commit_call(work);
                            self.set_done(work);
                        }
                    }
                }
            }
        }
    }

    /// An effect call has started (11.2): every composed call it is inside
    /// has an effect started (11.5), outwards to the outer network.
    fn effect_begun(&mut self, work: usize) {
        let node = self.works[work].node;
        if !self.nodes[node].effect {
            return;
        }
        let mut sig = self.works[work].sig;
        while let Some(cw) = self.sigs.get(&sig).and_then(|rec| rec.owner_call) {
            if self.works[cw].effect_started {
                break;
            }
            self.works[cw].effect_started = true;
            sig = self.works[cw].sig;
        }
    }

    /// The traces a started effect call still holds open from inside a
    /// composed call that has replied (11.5): the call's own trace and those
    /// of the composed calls around it.
    fn held_by_inner_effects(&self) -> HashSet<u64> {
        let mut held = HashSet::new();
        if !self.inner_effects {
            return held;
        }
        for w in self.works.from(self.low) {
            if w.done || w.cut || w.st != WSt::Running || !self.nodes[w.node].effect || self.nodes[w.node].inst == 0 {
                continue;
            }
            let mut sig = w.sig;
            while let Some(cw) = self.sigs.get(&sig).and_then(|rec| rec.owner_call) {
                if !held.insert(self.works[cw].trace) {
                    break;
                }
                sig = self.works[cw].sig;
            }
        }
        held
    }

    fn remove_from_group(&mut self, node: usize, trace: u64, work: usize) {
        if let Some(list) = self.groups.get_mut(&(node, trace)) {
            list.retain(|&w| w != work);
        }
    }

    // -- Delivery -----------------------------------------------------------

    /// A signal is delivered to each neuron in `to`, in order (SPEC 4.2), with
    /// the finished checks of 6.2 rules 2 and 8 around it: after the drops the
    /// signal caused (rule 2a), before its own delivery effects (the trace it
    /// carries is not finished meanwhile, 7.2), and again after the delivery.
    fn deliver_signal(&mut self, sig: u64) {
        self.stale_and_cut(sig);
        let trace = self.sigs[&sig].trace;
        self.finish_check(Some(trace));
        let targets = self.sigs[&sig].to.clone();
        for node in targets {
            self.deliver_to(node, sig);
        }
        self.finish_check(None);
    }

    fn deliver_to(&mut self, node: usize, sig: u64) {
        // The hops check comes first (SPEC 5.1).
        let hops = self.sigs[&sig].hops;
        if self.nodes[node].max_hops.map(|max| hops > max).unwrap_or(false) {
            self.emit_drop(sig, node, "hops", None);
            return;
        }
        if self.nodes[node].gather {
            if let Some(em) = self.return_of(node, sig) {
                if self.gathers.contains_key(&em) {
                    let work = self.make_call(node, sig, WSt::Held);
                    self.gathers.get_mut(&em).expect("open").held.push(work);
                } else {
                    // Its gather has closed: late (5.5).
                    self.emit_drop(sig, node, "late", Some("waiting"));
                }
                return;
            }
        }
        if self.nodes[node].threshold > 1 {
            self.hold_or_cross(node, sig);
            return;
        }
        self.start_call(node, sig);
    }

    /// Gather (5.5): the emission whose return to `node` this signal is: a
    /// forward caused by an answer to one of `node`'s own gathered forwards.
    fn return_of(&self, node: usize, sig: u64) -> Option<u64> {
        let answer = self.sigs.get(&sig)?.cause?;
        let input = self.sigs.get(&answer)?.reply_to?;
        let em = *self.gather_of.get(&input)?;
        let owner = match self.gathers.get(&em) {
            Some(g) => g.node,
            None => self.gather_closed.get(&em)?.0,
        };
        (owner == node).then_some(em)
    }

    /// Gather (5.5): an emission's forward is on its way; its deliveries'
    /// works are counted as they are made (`make_call`).
    fn gather_register(&mut self, node: usize, emission: u64, fsig: u64) {
        self.gather_of.insert(fsig, emission);
        if !self.gathers.contains_key(&emission) {
            let trace = self.sigs[&fsig].trace;
            self.gathers.insert(
                emission,
                Gather {
                    node,
                    trace,
                    pending: 0,
                    held: Vec::new(),
                },
            );
            self.arm(self.now + self.nodes[node].within, Wake::GatherWithin { emission });
        }
    }

    /// The gathers whose targets have all ended close, now that the step's
    /// forwards are delivered.
    fn gather_drain(&mut self) {
        if self.gather_due.is_empty() {
            return;
        }
        // A gathered call that ends at once (a budget refusal, say) may be a
        // target call of another gather: loop until none is due.
        while !self.gather_due.is_empty() {
            let due = std::mem::take(&mut self.gather_due);
            for em in due {
                if self.gathers.get(&em).is_some_and(|g| g.pending == 0) {
                    self.gather_close(em);
                }
            }
        }
        self.finish_check(None);
    }

    fn fire_gather_within(&mut self, emission: u64) {
        if self.gathers.contains_key(&emission) {
            self.gather_close(emission);
            self.finish_check(None);
        }
    }

    /// A gather closes: what it holds is one call, in arrival order, which
    /// answers the input that came last (as a threshold call, 5.2). With
    /// nothing held, nothing starts.
    fn gather_close(&mut self, emission: u64) {
        let Some(g) = self.gathers.remove(&emission) else { return };
        self.gather_closed.insert(emission, (g.node, g.trace));
        let held: Vec<usize> = g.held.into_iter().filter(|&h| !self.works[h].done).collect();
        let Some(&crossing) = held.last() else { return };
        let work = self.make_call(g.node, self.works[crossing].sig, WSt::Running);
        self.works[work].inputs = held.clone();
        self.consume_held(work, &held);
        self.start_new_call(work);
    }

    /// Threshold: inputs are grouped by (neuron, trace); a sender counts once:
    /// its newer input on the trace replaces its older held one (SPEC 5.2).
    fn hold_or_cross(&mut self, node: usize, sig: u64) {
        let trace = self.sigs[&sig].trace;
        let sender = self.sigs[&sig].from;
        let held: Vec<usize> = self.groups.get(&(node, trace)).cloned().unwrap_or_default();
        for h in held {
            if self.works[h].done || self.sigs[&self.works[h].sig].from != sender {
                continue;
            }
            if self.works[h].sig == sig {
                continue; // one signal is delivered once
            }
            let old_sig = self.works[h].sig;
            self.emit_drop(old_sig, node, "replaced", Some("waiting"));
            self.set_done(h);
            if let Some(group) = self.groups.get_mut(&(node, trace)) {
                group.retain(|&w| w != h);
            }
        }
        // Hold the input; its `within` wake-up is set when it is held.
        let work = self.make_call(node, sig, WSt::Held);
        self.arm(self.now + self.nodes[node].within, Wake::Within { work });
        let reached = {
            let list = self.groups.entry((node, trace)).or_default();
            list.push(work);
            list.len() as u64 >= self.nodes[node].threshold
        };
        if reached {
            self.threshold_act(node, trace);
        }
    }

    /// The threshold is met: the inputs leave the group and one call starts
    /// with all of them, in arrival order; the call answers the one that
    /// crossed (SPEC 5.2).
    fn threshold_act(&mut self, node: usize, trace: u64) {
        let inputs = self.groups.remove(&(node, trace)).unwrap_or_default();
        let crossing = *inputs.last().expect("the crossing input");
        let work = self.make_call(node, self.works[crossing].sig, WSt::Running);
        self.works[work].inputs = inputs.clone();
        self.consume_held(work, &inputs);
        self.start_new_call(work);
    }

    /// Held inputs become one call's: they never expire (5.2) and report
    /// nothing, and any of them going stale cuts the call.
    fn consume_held(&mut self, work: usize, inputs: &[usize]) {
        for &h in inputs {
            // The consumed inputs never expire (5.2) and report nothing.
            self.set_done(h);
            // Any input it was built from going stale cuts the call: the call
            // is registered under every entry its inputs are registered under.
            let sig = self.works[h].sig;
            let Some(skey) = self.stale_key_of(sig) else { continue };
            if let Some(list) = self.stale.get_mut(&skey) {
                if let Some(ent) = list.iter_mut().find(|e| e.sig == sig) {
                    ent.works.push(work);
                }
            }
        }
    }

    /// A call work: registered under its input's (sender, key) entry.
    fn make_call(&mut self, node: usize, sig: u64, st: WSt) -> usize {
        let rec = self.sigs[&sig].clone();
        let pool = if self.pools.contains_key(&rec.trace) {
            Some(rec.trace)
        } else {
            None
        };
        let work = Work {
            node,
            sig,
            trace: rec.trace,
            kind: match self.nodes[node].kind {
                Kind::Run(_) => WKind::Run,
                Kind::Serve(_) => WKind::Serve,
                Kind::Human => WKind::Human,
                Kind::Http(_) => WKind::Http,
                _ => WKind::Composed,
            },
            st,
            done: false,
            cut: false,
            inputs: Vec::new(),
            re: 0,
            l0: None,
            entry: None,
            stale_marked: false,
            reported: false,
            pool,
            used: None,
            reserved: false,
            committed: false,
            reserve_at: 0,
            queued_at: 0,
            inner_root: None,
            inner_inst: None,
            fail_inner: false,
            exit_replied: false,
            effect_started: false,
            attempt: 1,
            http: None,
            desk: None,
        };
        let ix = self.works.len();
        self.trace_works.entry(work.trace).or_default().push(ix);
        let open = self.open_works.entry(work.trace).or_default();
        *open += 1;
        if *open == 1 {
            if let Some((seq, _)) = self.traces.get(&work.trace) {
                self.quiet.remove(seq);
            }
        }
        if work.kind == WKind::Composed {
            self.composed_works.push(ix);
        }
        self.works.push(work);
        self.register_work(sig, ix);
        // A delivery of a gathering neuron's forward (5.5): its gather waits
        // until this work has ended.
        if let Some(&em) = self.gather_of.get(&sig) {
            if let Some(g) = self.gathers.get_mut(&em) {
                g.pending += 1;
                self.gather_target.insert(ix, em);
            }
        }
        ix
    }
}
// ---------------------------------------------------------------------------
// Starts, replies, level 1, composed, budgets
// ---------------------------------------------------------------------------

impl Engine {
    /// A call may start (SPEC 5.1). A neuron with `maxInflight` (2.4) whose
    /// places are all taken keeps it waiting: queued with level 1's meaning,
    /// so no check, no reserve and no timeout until `place_drain` starts it.
    fn start_new_call(&mut self, work: usize) {
        let node = self.works[work].node;
        if let Some(limit) = self.nodes[node].max_inflight {
            let held = self.places.entry(self.nodes[node].places).or_default();
            if held.len() as u64 >= limit {
                self.works[work].st = WSt::Queued;
                self.waiting.push_back(work);
                return;
            }
            held.push(work);
        }
        self.start_placed(work);
    }

    /// The end of a step (decision 0021): the places of the calls that ended
    /// in it are free, and the call that has waited longest among those whose
    /// neuron has a free place starts, one at a time, until none can. The
    /// step's own events come first, as under the engine's cap; a call that
    /// ends as it starts (a budget refusal, say) gives its place to the next.
    fn place_drain(&mut self) {
        if self.places.is_empty() {
            return;
        }
        // The step's own last word first (2.6 step 3): the real host's loop
        // makes this check after its drains, the scripted one before.
        self.wake_composed_calls();
        loop {
            let works = &self.works;
            for held in self.places.values_mut() {
                held.retain(|&w| !works[w].done);
            }
            let next = self.waiting.iter().position(|&w| {
                let node = works[w].node;
                let limit = self.nodes[node].max_inflight.unwrap_or(u64::MAX);
                (self.places.get(&self.nodes[node].places).map(|held| held.len()).unwrap_or(0) as u64) < limit
            });
            let Some(work) = next.and_then(|ix| self.waiting.remove(ix)) else {
                break;
            };
            let node = self.works[work].node;
            self.places.entry(self.nodes[node].places).or_default().push(work);
            self.works[work].st = WSt::Running;
            self.start_placed(work);
            self.finish_check(None);
            self.wake_composed_calls();
        }
    }

    /// A call starts (SPEC 5.1): the reserve check comes first, then the
    /// matched entry, the reserve, and the program.
    fn start_placed(&mut self, work: usize) {
        let node = self.works[work].node;
        let kind = self.works[work].kind;
        // A team's plan is judged before anything is reserved, used up or
        // started (2.12).
        let mut plan = None;
        if let Kind::Team(team) = &self.nodes[node].kind {
            match crate::net::plan(team, &self.sigs[&self.works[work].sig].payload.as_json_raw()) {
                Ok(p) => plan = Some(p),
                Err(why) => {
                    self.emit_fail_unstarted(work, "plan", &why);
                    self.set_done(work);
                    return;
                }
            }
        }
        // The approvals that led here are used up before anything happens
        // (decision 0046), so a run started again does not do it on them twice.
        if self.nodes[node].effect && !self.spend_approvals(work) {
            return;
        }
        match kind {
            WKind::Run => self.start_l0(work),
            WKind::Serve => {
                // A failed neuron refuses its inputs right away (3.2); a
                // process that is restarting keeps the call queued; a free
                // slot runs it, the rest queue in order.
                let server = self.srv(node);
                let failed = self.serves.get(&server).map(|s| s.failed).unwrap_or(false);
                if failed {
                    self.emit_fail(work, "start", "neuron failed to start");
                    self.set_done(work);
                    return;
                }
                if self.free_slot_of(node) {
                    self.signal_line(work);
                } else {
                    self.works[work].st = WSt::Queued;
                    if !self.serves.contains_key(&server) {
                        let s = self.new_serve(server);
                        self.serves.insert(server, s);
                    }
                    self.works[work].queued_at = self.now;
                    if let Some(s) = self.serves.get_mut(&server) {
                        s.queue.push_back(work);
                        if s.away > 0 {
                            let (limit, outage) = (self.now + s.silence, s.outage);
                            self.arm(limit, Wake::AwayLimit { work, outage });
                        }
                    }
                }
            }
            WKind::Human => self.start_human(work),
            WKind::Http => self.start_http(work),
            WKind::Composed => self.start_composed(work, plan),
        }
    }

    /// Notes the approvals `work`'s neuron uses up. When that cannot be written
    /// the call fails and nothing has happened.
    fn spend_approvals(&mut self, work: usize) -> bool {
        let Some(desk) = &self.desk else { return true };
        let Err(why) = desk.spend(&self.nodes[self.works[work].node].prog) else {
            return true;
        };
        self.emit_fail_unstarted(work, "start", &format!("the approval it needs cannot be noted as used: {why}"));
        self.set_done(work);
        false
    }

    fn start_call(&mut self, node: usize, sig: u64) {
        let work = self.make_call(node, sig, WSt::Running);
        self.start_new_call(work);
    }

    /// How long the process of a `serve` neuron may leave the engine without
    /// an answer (2.4, 3.2): its `silence`, or its `timeout` without one.
    fn silence_of(&self, node: usize) -> u64 {
        let n = &self.nodes[node];
        n.silence.unwrap_or(n.timeout)
    }

    fn new_serve(&mut self, node: usize) -> Serve {
        Serve {
            silence: self.silence_of(node),
            asked_while_busy: self.nodes[node].silence.is_some(),
            heard: None,
            procs: 0,
            down: true,
            failed: false,
            f: 0,
            queue: std::collections::VecDeque::new(),
            cur: None,
            ping_n: 0,
            ping_open: None,
            down_at: 0,
            away: 0,
            outage: 0,
            lost: false,
            losses: 0,
            graces: Vec::new(),
        }
    }

    // -- Budgets (SPEC 10) --------------------------------------------------

    /// Can the pool cover every unit of the cost? If not, the reason is a
    /// `budget:` message naming the amount, the unit and what the pool has.
    fn check_cost(&mut self, work: usize) -> Result<(), String> {
        let node = self.works[work].node;
        let Some(cost) = self.nodes[node].cost.clone() else { return Ok(()) };
        let Some(trace) = self.works[work].pool else {
            return Ok(()); // the file has no budget: nothing is metered (10.7)
        };
        let Some(pool) = self.pools.get(&trace) else { return Ok(()) };
        for (u, amt) in &cost {
            let left = pool.iter().find(|(bu, _)| bu == u).map(|(_, v)| *v).unwrap_or(0).max(0);
            if left < *amt {
                return Err(format!("budget: needs {} {}, {} left", amt, u, left));
            }
        }
        Ok(())
    }

    /// Reserve the cost from the trace's pool (10.3), before anything else the
    /// call causes. A cost of 0 in every unit still reserves and commits.
    fn reserve_call(&mut self, work: usize) {
        let node = self.works[work].node;
        if self.works[work].committed {
            return;
        }
        if let Some(cost) = self.nodes[node].cost.clone() {
            if let Some(trace) = self.works[work].pool {
                if let Some(pool) = self.pools.get_mut(&trace) {
                    for (u, amt) in &cost {
                        if let Some(entry) = pool.iter_mut().find(|(bu, _)| bu == u) {
                            entry.1 -= amt;
                        }
                    }
                }
                self.works[work].reserved = true;
                self.books.entry(trace).or_default().open += 1;
                self.works[work].reserve_at = self.now;
                let inst = self.nodes[node].inst;
                let mut o = Obj::new()
                    .str("type", "note")
                    .int("t", self.now_t())
                    .str("neuron", self.nodes[node].display.clone())
                    .str("what", "reserve");
                o = o.set("units", units_value(&cost));
                self.emit(inst, o.build());
            }
        }
    }

    /// The cost is committed when the program is over (10.4), just before the
    /// event that reports the outcome; a cut call's commit comes after its
    /// cancel and term and kill notes.
    fn commit_call(&mut self, work: usize) {
        if !self.works[work].reserved || self.works[work].committed {
            return;
        }
        let node = self.works[work].node;
        if let Some(cost) = self.nodes[node].cost.clone() {
            let used = self.works[work].used.take().or_else(|| self.used_inside(work, &cost));
            let measured = used.is_some();
            let spent = used.unwrap_or_else(|| cost.clone());
            if let Some(trace) = self.works[work].pool {
                // What was reserved and not used goes back; what was used
                // beyond it comes out too. A pool below 0 is one that owes:
                // everybody reads it as 0, and what comes back pays first (10.4).
                if let Some(pool) = self.pools.get_mut(&trace) {
                    for ((u, held), (_, amt)) in cost.iter().zip(&spent) {
                        if let Some(entry) = pool.iter_mut().find(|(bu, _)| bu == u) {
                            entry.1 = (entry.1 + held).saturating_sub(*amt);
                        }
                    }
                }
                if let Some(books) = self.books.get_mut(&trace) {
                    books.open = books.open.saturating_sub(1);
                    books.measured |= measured;
                    books.estimated |= !measured && cost.iter().any(|(_, held)| *held > 0);
                    for (u, amt) in &spent {
                        match books.spent.iter_mut().find(|(bu, _)| bu == u) {
                            Some(entry) => entry.1 = entry.1.saturating_add(*amt),
                            None => books.spent.push((u.clone(), *amt)),
                        }
                    }
                }
            }
            let ms = self.now.saturating_sub(self.works[work].reserve_at) as i64;
            let inst = self.nodes[node].inst;
            let o = Obj::new()
                .str("type", "note")
                .int("t", self.now_t())
                .str("neuron", self.nodes[node].display.clone())
                .str("what", "commit")
                .set("units", units_value(&spent))
                .int("ms", ms)
                .str("basis", if measured { "measured" } else { "estimated" })
                .build();
            self.emit(inst, o);
        }
        self.works[work].committed = true;
    }

    /// What a composed call used, when its inside's own books say (10.5): every
    /// call in it is over, one at least said what it used, and none that cost
    /// anything did not. A unit the inner budget lacks stands as reserved.
    fn used_inside(&self, work: usize, cost: &Units) -> Option<Units> {
        let books = self.books.get(&self.works[work].inner_root?)?;
        if books.open > 0 || !books.measured || books.estimated {
            return None;
        }
        let inner = self.insts[self.works[work].inner_inst? as usize].budget.as_ref()?;
        let of = |units: &Units, u: &str| units.iter().find(|(bu, _)| bu == u).map(|(_, v)| *v);
        let amount = |u: &str, held: i64| match of(inner, u) {
            Some(_) => of(&books.spent, u).unwrap_or(0),
            None => held,
        };
        Some(cost.iter().map(|(u, held)| (u.clone(), amount(u, *held))).collect())
    }

    /// What a program says a call used. Believed only of a neuron whose entry
    /// says `claims`, and only when it is an object 10.4 allows.
    fn claim(&mut self, work: usize, said: Option<&Value>) {
        let node = &self.nodes[self.works[work].node];
        if let (true, Some(said), Some(cost)) = (node.claims, said, &node.cost) {
            self.works[work].used = claim_of(said, cost);
        }
    }

    // -- Level 0 (SPEC 3.1) -------------------------------------------------

    fn start_l0(&mut self, work: usize) {
        let node = self.works[work].node;
        // The engine's cap (decision 0021): with every place taken the call
        // is queued, and it has not started: no check, no reserve, no timeout
        // (3.2's queued, 10.3). `cap_drain` starts it when a program ends.
        if self.is_real() && self.nodes[node].peer.is_none() && self.at_once.is_some_and(|cap| self.cap_live >= cap) {
            self.works[work].st = WSt::Queued;
            self.cap_queue.push_back(work);
            return;
        }
        if let Err(why) = self.check_cost(work) {
            self.emit_fail(work, "budget", &why);
            self.mark_trace_refused(self.works[work].trace);
            self.set_done(work);
            return;
        }
        if self.is_real() {
            // The program starts now (10.3): the check, the reserve, the
            // spawn, and only the timeout wake-up. The outcome arrives from
            // the host, with the exit and the whole stdout read.
            self.reserve_call(work);
            let cmd = self.nodes[node].cmd.clone();
            let env = self.nodes[node].env.clone();
            let settings = self.nodes[node].settings.clone();
            let cwd = self.nodes[node].cwd.clone();
            let input = json::write(&self.input_value_of(work));
            let peer = self.nodes[node].peer;
            let l0 = self.l0s.len();
            self.l0s.push(L0Proc {
                work,
                leader_alive: true,
                survivor: false,
                ignore_term: false,
                gid: None,
                killed: false,
                remote: peer.is_some(),
                holds: false,
            });
            self.works[work].l0 = Some(l0);
            self.works[work].st = WSt::Running;
            let started = match peer {
                // The call leaves this machine (decision 0013, P0): the peer
                // runs the same level 0 contract and classifies its outcome
                // the same way, and that outcome arrives as `L0Done`, stamped
                // by the queue like any program's.
                Some(peer) => {
                    let req = crate::peers::CallReq {
                        node: self.nodes[node].display.clone(),
                        argv: cmd.cmd.clone(),
                        cwd: cwd.clone(),
                        env: env.clone(),
                        input: input.clone(),
                        timeout: self.nodes[node].timeout,
                        graph: false,
                        claims: self.nodes[node].claims,
                        may: self.nodes[node].may.clone(),
                        confined: self.confine.is_some(),
                    };
                    let post = self.host().post_handle();
                    match self.peers.as_mut() {
                        Some(peers) => peers.start(post, l0, peer, req),
                        None => Err("no peers table for a placed neuron".into()),
                    }
                }
                None => self
                    .host()
                    .l0_begin(l0, &cmd, cwd.as_deref(), &env, &settings, input.as_bytes())
                    .map(|gid| {
                        self.l0s[l0].gid = Some(gid);
                        self.l0s[l0].holds = true;
                        self.cap_live += 1;
                    }),
            };
            if let Err(why) = started {
                // The program never ran: an error even for an effect neuron
                // (11.3 is for calls that started). A peer that cannot be
                // reached fails the call the same way a missing executable
                // does (Appendix C's `exit 127`).
                self.commit_call(work);
                self.emit_fail_unstarted(work, "exit", &format!("exit 127: {}", why));
                self.l0s[l0].leader_alive = false;
                self.set_done(work);
                self.finish_check(None);
            }
            if !self.works[work].done && (self.l0s[l0].gid.is_some() || self.l0s[l0].remote) {
                self.effect_begun(work);
                self.arm(self.now + self.nodes[node].timeout, Wake::CallTimeout { work });
            }
            return;
        }
        let prog = self.nodes[node].prog.clone();
        let entry = self.match_call_entry(&prog, work, false);
        self.works[work].entry = Some(entry.clone());
        self.reserve_call(work);
        let l0 = self.l0s.len();
        let ignore_term = entry.ignore_term;
        self.l0s.push(L0Proc {
            work,
            leader_alive: true,
            survivor: entry.leaves,
            ignore_term,
            gid: None,
            killed: false,
            // The scripted host has no wire: a call is either scripted here or
            // carried by a peer, never both.
            remote: false,
            holds: false,
        });
        self.works[work].l0 = Some(l0);
        self.works[work].st = WSt::Running;
        // A program that cannot be started (spawnFails) fails at once (5.2).
        if let Some(spawn) = match &entry.reply {
            Value::Obj(fields) => fields.iter().find(|(f, _)| f == "spawnFails").map(|(_, v)| v.clone()),
            _ => None,
        } {
            let _ = spawn;
            self.commit_call(work);
            // The program never ran: an error even for an effect neuron
            // (11.3 is for calls that started).
            self.emit_fail_unstarted(work, "exit", "exit 127: no such executable");
            self.l0s[l0].leader_alive = false;
            self.set_done(work);
            return;
        }
        self.effect_begun(work);
        // The program's reply wake-up is armed before the call's timeout (6.2
        // rule 7); a `hang` never answers by itself.
        let hangs = reply_is_hang(&entry.reply);
        if !hangs {
            self.arm(self.now + entry.after, Wake::CallEnd { work });
        }
        self.arm(self.now + self.nodes[node].timeout, Wake::CallTimeout { work });
    }

    /// A local program is off the machine (its group is gone, or was just
    /// killed): its place under the cap is free. Nothing starts here: the
    /// step's own events come first, and `cap_drain` runs at the step's end.
    fn cap_release(&mut self, l0: usize) {
        if std::mem::replace(&mut self.l0s[l0].holds, false) {
            self.cap_live -= 1;
        }
    }

    /// The free places take the waiting calls, in the order they arrived
    /// (decision 0021). A call that was dropped while it waited never starts.
    fn cap_drain(&mut self) {
        let Some(cap) = self.at_once else { return };
        while self.cap_live < cap {
            let Some(work) = self.cap_queue.pop_front() else { break };
            if self.works[work].done || self.works[work].st != WSt::Queued {
                continue;
            }
            self.start_l0(work);
            // A call refused as it starts (its budget) may have been the last
            // work of its trace (6.2 rule 8).
            self.finish_check(None);
        }
    }

    /// The level 0 group is terminated (SIGTERM): a `term` note when the group
    /// still had a live member, then the kill 2000 ms later if anything
    /// remains (6.3). On the real host the group is the OS's: a probe says
    /// who is still in it, and SIGTERM goes to the group now.
    fn terminate_l0(&mut self, l0: usize) {
        if self.is_real() {
            if self.l0s[l0].remote {
                // The peer's program is asked to stop the way a local group is
                // signalled: the request, a `term` note when the call had not
                // already reported, and the same 2 s grace before the kill
                // (6.3). The peer's confirmation is the group's death (6.2
                // rule 6).
                let node = self.works[self.l0s[l0].work].node;
                let open = self.peers.as_mut().map(|p| p.cancel(l0)).unwrap_or(false);
                if open {
                    self.emit_node_note(node, "term");
                    self.arm(self.now + host::GRACE_MS, Wake::L0Grace { proc: l0 });
                } else {
                    let work = self.l0s[l0].work;
                    self.commit_call(work);
                    self.set_done(work);
                }
                return;
            }
            let Some(gid) = self.l0s[l0].gid else {
                // Never spawned (a spawn failure): the call is over.
                let work = self.l0s[l0].work;
                self.commit_call(work);
                self.set_done(work);
                return;
            };
            let alive = host::group_alive(gid);
            if alive {
                let node = self.works[self.l0s[l0].work].node;
                self.emit_node_note(node, "term");
                host::term_group(gid);
                self.arm(self.now + host::GRACE_MS, Wake::L0Grace { proc: l0 });
            } else {
                // The program is gone: the cut call commits now (10.4).
                self.host().l0_forget(l0);
                self.cap_release(l0);
                let work = self.l0s[l0].work;
                self.commit_call(work);
                self.set_done(work);
            }
            return;
        }
        let alive = self.l0s[l0].leader_alive || self.l0s[l0].survivor;
        if alive {
            let node = self.works[self.l0s[l0].work].node;
            self.emit_node_note(node, "term");
        }
        if self.l0s[l0].leader_alive && !self.l0s[l0].ignore_term {
            self.l0s[l0].leader_alive = false;
        }
        let still = self.l0s[l0].leader_alive || self.l0s[l0].survivor;
        if still {
            self.arm(self.now + 2000, Wake::L0Grace { proc: l0 });
        } else {
            // The program is gone: the cut call commits now (10.4).
            let work = self.l0s[l0].work;
            self.commit_call(work);
            self.set_done(work);
        }
    }

    /// The SIGKILL of a level 0 group that ignored SIGTERM: the group is gone,
    /// the cut call commits (its ms include the grace). Real: the group is
    /// still alive by the OS's word; the scripted host's word is its flags.
    fn fire_l0_grace(&mut self, l0: usize) {
        let work = self.l0s[l0].work;
        if self.works[work].done {
            return;
        }
        let node = self.works[work].node;
        let killed: bool = if self.is_real() {
            if self.l0s[l0].remote {
                self.peers.as_mut().map(|p| p.abort(l0)).unwrap_or(false)
            } else {
                match self.l0s[l0].gid {
                    Some(gid) => {
                        let alive = host::group_alive(gid);
                        if alive {
                            host::kill_group(gid);
                        }
                        self.host().l0_forget(l0);
                        self.cap_release(l0);
                        alive
                    }
                    None => false,
                }
            }
        } else {
            std::mem::replace(&mut self.l0s[l0].survivor, false) || std::mem::replace(&mut self.l0s[l0].leader_alive, false)
        };
        if killed {
            self.emit_node_note(node, "kill");
        }
        self.l0s[l0].leader_alive = false;
        self.commit_call(work);
        self.set_done(work);
        self.finish_check(None);
    }

    /// SIGKILL to a level 0 group at once (an over-long output, 6.3): `true`
    /// when the group still had a member, so the `kill` note follows the
    /// error. The script's word is its flags; the real host probes and kills.
    fn kill_l0_group_now(&mut self, l0: usize) -> bool {
        if self.is_real() {
            if self.l0s[l0].remote {
                let open = self.peers.as_mut().map(|p| p.abort(l0)).unwrap_or(false);
                self.l0s[l0].leader_alive = false;
                self.l0s[l0].killed = true;
                return open;
            }
            let Some(gid) = self.l0s[l0].gid else { return false };
            let alive = host::group_alive(gid);
            if alive {
                host::kill_group(gid);
            }
            self.host().l0_forget(l0);
            self.cap_release(l0);
            self.l0s[l0].leader_alive = false;
            self.l0s[l0].killed = true;
            return alive;
        }
        let alive = self.l0s[l0].leader_alive || self.l0s[l0].survivor;
        self.l0s[l0].leader_alive = false;
        self.l0s[l0].survivor = false;
        self.l0s[l0].killed = true;
        alive
    }

    /// A level 0 program's whole outcome arriving from the real host: the
    /// exit and the stdout head were read, the settle happened. A call whose
    /// outcome is not yet out takes it; one already reported (its timeout, an
    /// earlier error) commits only when its group is gone (10.4, 6.2 rule 6).
    /// A remote outcome that the peer never ran is a failure of a call that
    /// never started: `emit_fail_unstarted` keeps it an error even for an
    /// effect neuron, and the ambiguity of started work stays `unknown`
    /// (finding 8, 0014).
    fn host_l0_done(&mut self, l0: usize, out: host::L0Out, started: bool, used: Option<Value>) {
        self.host_l0_over(l0, out, started, used);
        // The program's exit arrived and its call is over: nothing of it is
        // left on the machine. A cut call whose group outlives its leader
        // keeps its place until the grace's kill.
        if self.l0s.get(l0).is_some_and(|p| self.works[p.work].done) {
            self.cap_release(l0);
        }
    }

    fn host_l0_over(&mut self, l0: usize, out: host::L0Out, started: bool, used: Option<Value>) {
        let Some(p) = self.l0s.get(l0) else { return };
        let work = p.work;
        let kind = self.works[work].kind;
        let still_running = self.works[work].running() && !self.works[work].cut && !self.works[work].reported;
        let gid = p.gid;
        let remote = p.remote;
        if remote {
            // The peer's call is over when its outcome arrives: the entry that
            // let a cancel reach the socket goes now (a long run must not hold
            // one per finished call).
            if let Some(peers) = self.peers.as_mut() {
                peers.forget(l0);
            }
        }
        self.l0s[l0].leader_alive = false;
        if kind == WKind::Composed {
            // A whole network answered from a peer (0013): the reply is the
            // composed neuron's own (2.6 step 2), not a program's outcome —
            // but only while the call is still eligible: one outcome per
            // call, and a late remote outcome after its timeout or cut is
            // cleanup only, like any other late program outcome (finding 4,
            // 0014).
            if still_running && !self.works[work].done {
                if !started {
                    // The peer was never reached: nothing ran there (11.3).
                    self.works[work].effect_started = false;
                }
                self.composed_remote_done(work, out);
                return;
            }
        }
        if still_running && !self.works[work].done {
            let killed = matches!(out, host::L0Out::Signal { .. });
            let out = match out {
                host::L0Out::Junk(_) if self.drops_replies => L0Out::Quiet,
                out => l0_out_of(out),
            };
            // The peer was never reached, the handshake was refused, or the
            // peer refused the program's own start: nothing ran there, and
            // the failure is an error whatever the effect says (11.3's
            // unstarted case).
            if let (L0Out::Fail { code, msg }, true) = (&out, remote && !started) {
                self.commit_call(work);
                self.emit_fail_unstarted(work, code, msg);
                self.set_done(work);
                self.finish_check(None);
                return;
            }
            // A program that was killed or wrote too much claims nothing, here
            // or on a peer (10.4).
            if started && !matches!(out, L0Out::Overlong) && !killed {
                self.claim(work, used.as_ref());
            }
            self.l0_finished(work, out);
            // The call ended by itself, and what its program left in the group
            // does not outlive it (decision 0001). Nothing is reported: the
            // notes are for a call the engine ended (6.3).
            if let Some(gid) = gid {
                host::kill_group(gid);
            }
            self.finish_check(None);
            return;
        }
        if !self.works[work].done {
            let alive = gid.map(host::group_alive).unwrap_or(false);
            if !alive {
                self.host().l0_forget(l0);
                self.commit_call(work);
                self.set_done(work);
                self.finish_check(None);
            }
        }
    }

    /// One http request's outcome arriving from the host's queue (3.3): the
    /// response was read whole by the thread. A call whose outcome is already
    /// out (its timeout, a staleness cut) discards it: a late reply is
    /// discarded and frees nothing.
    fn host_http_done(&mut self, idx: usize, out: crate::http::HttpOut) {
        let Some(work) = (self.low..self.works.len()).find(|&ix| self.works[ix].http == Some(idx)) else {
            return;
        };
        let running = self.works[work].running() && !self.works[work].cut && !self.works[work].reported;
        if !running {
            return;
        }
        self.works[work].http = None;
        let out = match out {
            crate::http::HttpOut::Answer(v) => L0Out::Answer { payload: payload_of(v) },
            crate::http::HttpOut::Quiet => L0Out::Quiet,
            crate::http::HttpOut::OverCap => L0Out::Overlong,
            crate::http::HttpOut::NotJson(_) if self.drops_replies => L0Out::Quiet,
            crate::http::HttpOut::NotJson(msg) | crate::http::HttpOut::Err(msg) => L0Out::Fail { code: "http", msg },
        };
        self.l0_finished(work, out);
        self.finish_check(None);
    }

    /// One of the run's desk items takes a status (answered, withdrawn, timed
    /// out), when the work carried one.
    fn desk_set_status_work(&self, work: usize, status: crate::desk::Status) {
        if let Some(id) = self.works[work].desk.as_deref() {
            if let Some(desk) = self.desk.as_ref() {
                desk.set_status(id, status);
            }
        }
    }

    // -- Humans (SPEC 3.4, CONFORMANCE 5.5) ---------------------------------

    fn start_human(&mut self, work: usize) {
        let node = self.works[work].node;
        if let Err(why) = self.check_cost(work) {
            self.emit_fail(work, "budget", &why);
            self.mark_trace_refused(self.works[work].trace);
            self.set_done(work);
            return;
        }
        if self.is_real() {
            // The person's question goes on the desk (Appendix D); the
            // engine's timeout and staleness end it as any call's.
            let item = self.desk_item_of(work);
            let Some(desk) = self.desk.as_ref() else {
                self.harness_failure("the run has a human neuron but no desk".into());
            };
            let neuron = item.neuron.clone();
            let title = item.title.clone();
            let (id, waits) = desk.register(item);
            // One line per item, as it opens (decision 0024): a host watching
            // the stderr learns of every question, not only the first, since
            // the desk's address line is printed once per run.
            let note = json::Obj::new()
                .str("item", &id)
                .str("neuron", neuron)
                .set_if("title", title.map(Value::Str))
                .int("timeout", waits as i64)
                .build();
            host::say(&format!("desk item: {}", json::write(&note)));
            self.works[work].desk = Some(id);
            self.reserve_call(work);
            self.works[work].st = WSt::Running;
            self.effect_begun(work);
            self.arm(self.now + waits, Wake::CallTimeout { work });
            return;
        }
        let prog = self.nodes[node].prog.clone();
        let entry = self.match_call_entry(&prog, work, true);
        self.works[work].entry = Some(entry.clone());
        self.reserve_call(work);
        self.works[work].st = WSt::Running;
        self.effect_begun(work);
        let hangs = reply_is_hang(&entry.reply);
        if !hangs {
            self.arm(self.now + entry.after, Wake::CallEnd { work });
        }
        self.arm(self.now + self.nodes[node].timeout, Wake::CallTimeout { work });
    }

    /// An `http` call (3.3): the check, the reserve, the request starting on a
    /// worker of the client's pool, then only the timeout wake-up. The outcome arrives
    /// from the host's queue (3.3, 6.1); the timeout and staleness cancel it.
    fn start_http(&mut self, work: usize) {
        let node = self.works[work].node;
        if let Err(why) = self.check_cost(work) {
            self.emit_fail(work, "budget", &why);
            self.mark_trace_refused(self.works[work].trace);
            self.set_done(work);
            return;
        }
        if !self.is_real() {
            self.harness_failure("an http neuron runs only on the real host".into());
        }
        let url = match &self.nodes[node].kind {
            Kind::Http(url) => url.clone(),
            _ => unreachable!("an http call's kind"),
        };
        let timeout = self.nodes[node].timeout;
        let input = json::write(&self.input_value_of(work));
        let idx = self.https.len();
        let post = self.host().post_handle();
        self.reserve_call(work);
        self.works[work].st = WSt::Running;
        self.effect_begun(work);
        // An effect call is never sent twice (SPEC 11.3): the client may resend
        // only a call with no effect, on a kept connection the server closed.
        let resend = !self.nodes[node].effect;
        let cancel = crate::http::begin(post, idx, &url, input.as_bytes(), Duration::from_millis(timeout), resend);
        self.https.push(cancel);
        self.works[work].http = Some(idx);
        self.arm(self.now + timeout, Wake::CallTimeout { work });
    }

    /// Shut a request's socket down both ways (a staleness cut or the
    /// call's timeout): what the thread saw after is discarded when it
    /// arrives, and frees nothing (5.4, 6.2 rule 6).
    fn cancel_http(&mut self, work: usize) {
        if let Some(idx) = self.works[work].http.take() {
            if let Some(cancel) = self.https.get(idx) {
                cancel.cancel();
            }
        }
    }

    // -- The desk (decision 0008, Appendix D) --------------------------------

    /// The question of a `human` call, as the desk shows it. The neuron is
    /// named by its instance path (a human inside a composed instance is its
    /// own item: "outer/inner").
    fn desk_item_of(&self, work: usize) -> crate::desk::NewItem {
        let node = &self.nodes[self.works[work].node];
        crate::desk::NewItem::of(node.prog.clone(), self.input_value_of(work).clone(), self.now, node.timeout)
    }

    /// The desk's accepted answers, taken and settled; each at its own now.
    fn drain_desk(&mut self) {
        while let Some(reply) = self.desk.as_ref().and_then(|d| d.try_take()) {
            self.desk_settle(reply);
        }
    }

    /// One answer the desk accepted (Appendix D): Approve sends the proposal,
    /// else the input if it is a string, else the input as JSON text; Edit
    /// sends the person's text (never empty: the desk refuses an empty one);
    /// No answers empty, which is quiet. An answer whose call was cut, or
    /// whose outcome is already out, is discarded (5.4, 4.3). The desk's POST
    /// handler reads the item's stored `payload` with the same
    /// `approve_text_of` rule, so what settled here is what `/state` reads
    /// back.
    fn desk_settle(&mut self, reply: crate::desk::Reply) {
        let Some(work) = (self.low..self.works.len()).find(|&ix| self.works[ix].desk.as_deref() == Some(reply.item.as_str())) else {
            return;
        };
        let running = self.works[work].running() && !self.works[work].cut && !self.works[work].reported;
        if !running {
            return;
        }
        // Nothing follows this person: the answer leaves the run.
        if self.nodes[self.works[work].node].out.is_empty() && !self.spend_approvals(work) {
            self.finish_check(None);
            return;
        }
        let outcome = match reply.kind {
            crate::desk::Kind::Approve => {
                let input = self.input_value_of(work);
                Outcome::Answer {
                    payload: PVal::Text(crate::desk::approve_text_of(&input)),
                    to: None,
                    replaces: None,
                    items_to: None,
                }
            }
            crate::desk::Kind::Edit | crate::desk::Kind::Choose => Outcome::Answer {
                payload: PVal::Text(reply.text),
                to: None,
                replaces: None,
                items_to: None,
            },
            crate::desk::Kind::No => Outcome::Quiet,
        };
        self.call_replied(work, outcome);
        self.finish_check(None);
    }

    /// The run is over (or the engine refused): the page says it is, and the
    /// desk closes.
    fn desk_close(&mut self) {
        if let Some(desk) = self.desk.take() {
            desk.mark_over();
            desk.close();
        }
    }

    /// The desk's address line, for the run's stderr: `desk: <url>`.
    pub fn desk_line(&self) -> Option<String> {
        self.desk.as_ref().map(|d| format!("desk: {}", d.url()))
    }

    /// One line per person of the grants: `desk person: {id, name, roles, url}`.
    pub fn desk_people_lines(&self) -> Vec<String> {
        self.desk.as_ref().map(|d| d.people_lines()).unwrap_or_default()
    }

    /// The people whom the grants let nobody answer for: `desk owner: {neurons}`.
    /// Only the run's own address answers their questions.
    pub fn desk_owner_line(&self) -> Option<String> {
        let desk = self.desk.as_ref()?;
        let mut left: Vec<&str> = Vec::new();
        for n in self
            .nodes
            .iter()
            .filter(|n| matches!(n.kind, Kind::Human) && !desk.granted(&n.prog))
        {
            if !left.contains(&n.prog.as_str()) {
                left.push(&n.prog);
            }
        }
        let names = left.iter().map(|n| Value::Str(n.to_string())).collect();
        (!left.is_empty()).then(|| {
            format!(
                "desk owner: {}",
                json::write(&json::Obj::new().set("neurons", Value::Arr(names)).build())
            )
        })
    }

    // -- The reply step (SPEC 4.3, 4.4) -------------------------------------

    /// A call that ends in a reply: the commit just before the outcome event,
    /// the outcome, its forward, then the slot of a level 1 call is freed and
    /// the queue drains. A reply of a composed neuron's `exit` completes its
    /// composed call instead (2.6 step 2): the first reply wins.
    fn call_replied(&mut self, work: usize, outcome: Outcome) {
        // `each` (SPEC 2.4): the answer MUST be a JSON array; one that is not
        // is a failure of the call, code `output` (6.1).
        let outcome = match outcome {
            Outcome::Answer { payload, .. } if self.nodes[self.works[work].node].each && !matches!(&payload, PVal::Json(Value::Arr(_))) => {
                let shown = match &payload {
                    PVal::Json(v) => json::write(v),
                    PVal::Text(t) => json::write(&Value::Str(t.clone())),
                };
                Outcome::Fail {
                    code: "output",
                    msg: format!("not an array: {}", cut_chars(&shown, 80)),
                }
            }
            other => other,
        };
        if let Some(cw) = self.exit_owner_of(work) {
            // An error is not 2.6 step 2's reply. Let the ordinary failure path
            // report it and arrange the exit neuron's own retry; the composed
            // call settles under step 3 when no inner work remains.
            if !matches!(&outcome, Outcome::Fail { .. }) {
                self.composed_exit_replied(work, cw, outcome);
                return;
            }
        }
        let node = self.works[work].node;
        let sig = self.works[work].sig;
        // Of the call's signal only its instance is needed (a gathered call's
        // payload is every input: not copied).
        let inst = self.sigs[&sig].inst;
        self.commit_call(work);
        // The call is over: its wake-ups (timeout, a late reply) are no-ops
        // from here, and its own forward can no longer cut it.
        self.set_done(work);
        self.works[work].reported = true;
        if let Some(slot) = self.hosted_out.get_mut(&work) {
            // A hosted call's own reply (2.6 steps 2 and 3): what its caller
            // is answered with. A failure is read off the record when the
            // call is closed.
            match &outcome {
                Outcome::Answer { payload, .. } => *slot = Some(GraphOut::Answer(payload.as_full())),
                Outcome::Quiet => *slot = Some(GraphOut::Quiet),
                Outcome::Fail { .. } => {}
            }
        }
        match outcome {
            Outcome::Fail { code, msg } => {
                self.emit_fail(work, code, &msg);
            }
            Outcome::Quiet => {
                let reply = self.reply_signal(work, sig);
                self.emit(inst, self.sig_event(reply, "quiet").build());
            }
            Outcome::Answer {
                payload,
                to,
                replaces,
                items_to,
            } => {
                let marked = self.works[work].stale_marked;
                let reply = self.reply_signal(work, sig);
                let mut ev = self.sig_event(reply, "answer").set("payload", payload.shaped()).build();
                if marked {
                    if let Value::Obj(entries) = &mut ev {
                        entries.push(("forwarded".into(), Value::Bool(false)));
                    }
                }
                // The run prints the answers of the neurons with no outgoing
                // links (SPEC 4.4); the whole payload, the trace cuts long
                // ones (TRACE.md).
                // Only of the outer network: an inner neuron's answer is
                // sealed (2.6), also when it is not `exit` and links nowhere.
                if self.nodes[node].out.is_empty() && !self.hosting && inst == 0 {
                    match &mut self.answer_sink {
                        Some(sink) => sink(&printed(&payload)),
                        None => self.answers.push((self.disp(node), payload.clone())),
                    }
                }
                self.emit(inst, ev);
                // The ground's deposit (4.5): the engine reads the reply's
                // payload for the named record fields — its own bookkeeping,
                // never a routing read — and a write is one `ground` event,
                // emitted immediately after its answer's event.
                self.ground_deposit(inst, node, reply, &payload);
                // The forward is a signal on the same key and must not cut
                // the call that made it; the slot of a level 1 call frees
                // after the forward (6.2).
                if !marked {
                    // A stale effect answer is recorded but not forwarded
                    // (11.2); anything else is forwarded right after (4.4).
                    self.forward_answer(work, reply, &to, items_to.as_deref(), &replaces, payload);
                }
            }
        }
        if self.works[work].kind == WKind::Serve {
            self.free_slot(work);
            self.drain_serve(node);
        }
        self.finish_check(None);
    }

    /// The reply signal: from the neuron to the input's sender (4.3).
    fn reply_signal(&mut self, work: usize, sig: u64) -> u64 {
        let rec = &self.sigs[&sig];
        let id = self.next_id;
        self.next_id += 1;
        self.trace_sigs.entry(rec.trace).or_default().push(id);
        self.sigs.insert(
            id,
            SigRec {
                from: self.works[work].node,
                to: vec![rec.from],
                payload: PVal::Json(Value::Null),
                hops: rec.hops + 1,
                reply_to: Some(sig),
                cause: None,
                replaces: None,
                trace: rec.trace,
                inst: rec.inst,
                owner_call: rec.owner_call,
            },
        );
        id
    }

    /// The forward: right after an answer that is not stale (4.4), the answer's
    /// key or the input's, along the outgoing links in declaration order (or
    /// the subset the reply names).
    fn forward_answer(
        &mut self,
        work: usize,
        reply: u64,
        to: &Option<Vec<usize>>,
        items_to: Option<&[Option<Vec<usize>>]>,
        replaces: &KeyThree,
        payload: PVal,
    ) {
        let node = self.works[work].node;
        // `each` (2.4, 4.4): one forward per item of the answer, in the
        // array's order, each a signal of its own caused by the answer. The
        // trace is not finished while an item is still to come.
        let items: Vec<PVal> = match (payload, self.nodes[node].each) {
            (PVal::Json(Value::Arr(items)), true) => items.into_iter().map(payload_of).collect(),
            (payload, _) => {
                self.forward_one(work, reply, to, replaces, payload);
                return;
            }
        };
        let trace = self.sigs[&reply].trace;
        let count = items.len();
        self.fanning.push(trace);
        for (i, item) in items.into_iter().enumerate() {
            if i + 1 == count {
                self.unfan(trace);
            }
            // `itemsTo` (3.2, decision 0034): the item's own `to`, or, where
            // it gives `null`, the reply's.
            match items_to.and_then(|list| list.get(i)) {
                Some(Some(own)) => self.forward_one(work, reply, &Some(own.clone()), replaces, item),
                _ => self.forward_one(work, reply, to, replaces, item),
            }
        }
        self.unfan(trace); // an empty array
    }

    fn unfan(&mut self, trace: u64) {
        if let Some(ix) = self.fanning.iter().rposition(|t| *t == trace) {
            self.fanning.remove(ix);
        }
    }

    /// One forward (4.4). With `each` it is one item's: the draw of 4.5 is
    /// per forward, and the forwards of one answer are one emission (5.4,
    /// `new_signal`).
    fn forward_one(&mut self, work: usize, reply: u64, to: &Option<Vec<usize>>, replaces: &KeyThree, payload: PVal) {
        let node = self.works[work].node;
        let incoming_key = self.sigs[&self.works[work].sig].replaces.clone();
        // The answer's own fields this needs, not a copy of it: an `each`
        // answer's payload is every item, and a copy for each item would cost
        // the square of their number.
        let (hops, trace, inst, owner_call) = {
            let rec = &self.sigs[&reply];
            (rec.hops, rec.trace, rec.inst, rec.owner_call)
        };
        let targets = match to {
            // Outgoing links already, each once, in link order (resolve_to).
            Some(subset) => subset.clone(),
            None => {
                // 4.4 and 4.5: an omitted `to` routes by the draw of 4.5 when
                // the network declares `select`, and along every link as at
                // v0.1 otherwise. A reply that names a `to` never draws.
                let select = self.nodes[node].inst == 0 && self.ground.as_ref().is_some_and(|g| g.select);
                if select {
                    match self.ground_draw(node) {
                        Some(link) => vec![link],
                        None => return, // an empty out-list or a total weight of 0
                    }
                } else {
                    self.nodes[node].out.clone()
                }
            }
        };
        if targets.is_empty() {
            return;
        }
        let key = match replaces {
            None => incoming_key,             // absent: inherit the input's key
            Some(None) => None,               // null: clear it
            Some(Some(s)) => Some(s.clone()), // a string: set it
        };
        let fsig = self.new_signal(
            node,
            targets,
            payload,
            hops + 1,
            None,
            Some(reply),
            key,
            Some(trace),
            inst,
            owner_call,
        );
        if self.nodes[node].gather {
            // The forwards of one answer are one emission (5.4): one gather.
            self.gather_register(node, reply, fsig);
        }
        self.deliver_signal(fsig);
        if self.gathers.get(&reply).is_some_and(|g| g.pending == 0) {
            // Nothing made a work (every delivery dropped): it may close at the step's end.
            self.gather_due.push(reply);
        }
    }

    /// A reply's deposit (4.5, decision 0012): the engine checks every
    /// reply's payload for the record fields `deposit.on` (a string) and
    /// `deposit.add` (a finite number), and, with `deposit.by`, the replying
    /// neuron must be the one named — the engine's own bookkeeping, as
    /// staleness is keyed by `replaces`; nothing routes by it and nothing a
    /// program sees changes. A write ages the old value to the reply's
    /// instant before it adds, and is one `ground` event (7.2) with no
    /// signal fields, emitted right after its answer's event — `cause` is
    /// that answer's id. A reply without both fields, a `by` that is not the
    /// replying neuron, a `quiet`, or a failure: no deposit at all.
    fn ground_deposit(&mut self, inst: u32, node: usize, cause: u64, payload: &PVal) {
        if inst != 0 {
            return; // the ground is the outer network's (4.5)
        }
        let (on, add, by) = match self.ground.as_ref().and_then(|g| g.deposit.clone()) {
            Some(d) => (d.on, d.add, d.by),
            None => return,
        };
        let fields = match payload {
            PVal::Json(Value::Obj(entries)) => entries.clone(),
            _ => return,
        };
        let place = match fields.iter().find(|(k, _)| *k == on).map(|(_, v)| v) {
            Some(Value::Str(s)) => s.clone(),
            _ => return,
        };
        let amount = match fields.iter().find(|(k, _)| *k == add).map(|(_, v)| v) {
            Some(Value::Int(n)) => *n as f64,
            Some(Value::Float(f)) => f.get(),
            _ => return,
        };
        if by.is_some_and(|b| b != self.nodes[node].display) {
            return;
        }
        let t = self.now_t();
        let ground = self.ground.as_mut().expect("a ground above");
        let value = match ground.places.get(&place) {
            Some(&ent) => ground.effective(ent, t) + amount,
            None => amount,
        };
        // Finite inputs can still overflow when aged and added. Such a write
        // deposits nothing (4.5), leaving the last finite value untouched.
        let Some(value) = FiniteFloat::new(value) else { return };
        ground.places.insert(place.clone(), (value.get(), t));
        if let Some((journal, zero)) = &self.journal {
            journal.append(&crate::journal::ground_line(&place, value, zero + t));
        }
        let ev = Obj::new()
            .str("type", "ground")
            .int("t", t)
            .str("place", place.clone())
            .set("v", Value::Float(value))
            .str("cause", cause.to_string())
            .build();
        self.emit(inst, ev);
    }

    /// The draw of 4.5 (selection, opt-in): one word of the pinned
    /// generator — spent whatever the outcome, however few the links — and
    /// the link it picks: weights `max(0, base + effectiveValue)^power` from
    /// the values aged to the reply's instant, weights taken in the
    /// declaration order, the first cumulative weight above `u·total`
    /// winning, the last link when the rounding leaves none. `None` — an
    /// empty out-list, or a total weight of 0 (every trail dead) — forwards
    /// nothing, reported like a `to` of `[]` (4.4).
    fn ground_draw(&mut self, node: usize) -> Option<usize> {
        // The generator, one word (4.5): 32-bit wrap add and multiply,
        // zero-fill right shifts, the division by 2^32 unsigned.
        let word = {
            let ground = self.ground.as_mut().expect("a ground above");
            let s = ground.rng.wrapping_add(0x6D2B79F5);
            ground.rng = s;
            let t = (s ^ (s >> 15)).wrapping_mul(s | 1);
            let t = t ^ t.wrapping_add((t ^ (t >> 7)).wrapping_mul(t | 61));
            t ^ (t >> 14)
        };
        let u = word as f64 / 4294967296.0;
        let out = self.nodes[node].out.clone();
        if out.is_empty() {
            return None;
        }
        let t = self.now_t();
        let (weights, total) = {
            let ground = self.ground.as_ref().expect("a ground above");
            let mut weights = Vec::with_capacity(out.len());
            let mut total = 0.0;
            for &link in &out {
                let eff = ground
                    .places
                    .get(&self.nodes[link].display)
                    .copied()
                    .map(|ent| ground.effective(ent, t))
                    .unwrap_or(0.0);
                let w = (ground.base + eff).max(0.0).powf(ground.power);
                weights.push(w);
                total += w;
            }
            (weights, total)
        };
        if total == 0.0 {
            return None;
        }
        let bound = u * total;
        let mut cum = 0.0;
        for (i, w) in weights.iter().enumerate() {
            cum += *w;
            if cum > bound {
                return Some(out[i]);
            }
        }
        Some(out[out.len() - 1]) // the rounding left none: the last link
    }

    /// A failing call (SPEC 6.1): an error for the signal the call answers,
    /// nothing forwarded, nothing else affected.
    fn fail_call(&mut self, work: usize, code: &str, msg: &str) {
        self.commit_call(work);
        self.emit_fail(work, code, msg);
    }

    fn mark_trace_refused(&mut self, trace: u64) {
        if let Some((_, info)) = self.traces.get_mut(&trace) {
            info.exhausted = true;
        }
    }
}
// ---------------------------------------------------------------------------
// Level 1 (SPEC 3.2): the engine's side of the protocol
// ---------------------------------------------------------------------------

/// The lines of one scripted reply, with the direct outcomes: nothing for a
/// `hang`, and the process's exit for a `crash`. (The real host's lines come
/// from its processes as `host::Line` events.)
fn script_lines(reply: &Value, re: u64) -> (Vec<Line>, bool, bool) {
    let mut lines: Vec<Line> = Vec::new();
    let mut crash = false;
    let mut hang = false;
    let fields = match reply {
        Value::Obj(fields) => fields,
        _ => return (lines, crash, hang),
    };
    let get = |k: &str| fields.iter().find(|(f, _)| f == k).map(|(_, v)| v);
    if let Some(Value::Arr(also)) = get("also") {
        for item in also {
            match item {
                Value::Obj(obj) => lines.push(Line::Obj(merge_obj(obj.clone(), re))),
                Value::Str(s) => lines.push(Line::Text(s.clone())),
                _ => {}
            }
        }
    }
    if let Some(Value::Str(t)) = get("junk") {
        lines.push(Line::Text(t.clone()));
    }
    if get("overlong").map(|v| v == &Value::Bool(true)).unwrap_or(false) {
        lines.push(Line::Overlong);
    }
    if let Some(Value::Obj(obj)) = get("send") {
        lines.push(Line::Obj(merge_obj(obj.clone(), re)));
    }
    if let Some(p) = get("answer") {
        let mut line = Obj::new().str("type", "answer").int("re", re as i64).set("payload", p.clone());
        if let Some(rv) = get("replaces") {
            // `false` scripts an explicit `null`; anything else is written as
            // given, so a bad shape is the protocol error of 3.2.
            match rv {
                Value::Str(s) => line = line.str("replaces", s.clone()),
                Value::Bool(false) => line = line.set("replaces", Value::Null),
                _ => line = line.set("replaces", rv.clone()),
            }
        }
        if let Some(Value::Arr(items)) = get("to") {
            line = line.set("to", Value::Arr(items.clone()));
        }
        // `itemsTo` (3.2, decision 0034) is written as given, so a bad shape is
        // the protocol error of 3.2.
        if let Some(v) = get("itemsTo") {
            line = line.set("itemsTo", v.clone());
        }
        lines.push(Line::Obj(line.build()));
    }
    if get("quiet").map(|v| v == &Value::Bool(true)).unwrap_or(false) {
        lines.push(Line::Obj(Obj::new().str("type", "quiet").int("re", re as i64).build()));
    }
    if let Some(Value::Str(msg)) = get("error") {
        lines.push(Line::Obj(
            Obj::new()
                .str("type", "error")
                .int("re", re as i64)
                .str("message", msg.clone())
                .build(),
        ));
    }
    // Written as given on the reply's own line, so a bad shape is no claim (10.4).
    if let (Some(used), Some(Line::Obj(Value::Obj(line)))) = (get("used"), lines.last_mut()) {
        line.push(("used".to_string(), used.clone()));
    }
    if get("crash").is_some() {
        crash = true;
    }
    if get("hang").map(|v| v == &Value::Bool(true)).unwrap_or(false) {
        hang = true;
    }
    (lines, crash, hang)
}

/// `{"re": R, ...obj}`: the object's fields, with `re` if the object leaves it
/// out. The object may override `re` (CONFORMANCE 5.2).
fn merge_obj(entries: Vec<(String, Value)>, re: u64) -> Value {
    if !entries.iter().any(|(k, _)| k == "re") {
        let mut with_re = vec![("re".to_string(), Value::Int(re as i64))];
        with_re.extend(entries);
        Value::Obj(with_re)
    } else {
        Value::Obj(entries)
    }
}

fn type_field(v: &Value) -> Option<&str> {
    v.get("type").and_then(|t| t.as_str())
}

fn is_protocol_object(v: &Value) -> bool {
    v.is_obj() && v.get("type").map(|t| t.as_str().is_some()).unwrap_or(false)
}

fn json_text(v: &Value) -> String {
    crate::json::write(v)
}

/// The trace event's payload cap (TRACE.md): a longer one is cut to its first
/// characters, marked `truncated`; the run's answers keep the whole value.
const TRACE_PAYLOAD_CAP: usize = 2000;

/// The first `n` characters of a string.
fn cut_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// A payload as the engine carries it: a JSON string is a text payload.
fn payload_of(v: Value) -> PVal {
    match v {
        Value::Str(s) => PVal::Text(s),
        other => PVal::Json(other),
    }
}

fn trim_500(s: &str) -> String {
    s.chars().take(500).collect()
}

/// The engine's level 0 outcome of the host's reading of a process (SPEC 3.1,
/// 6.1): the message shape is the one the 6.1 table starts (`exit N:`,
/// `signal S:`, `not JSON:`), with the head's whitespace trimmed (3.1's
/// "trimmed").
fn l0_out_of(out: host::L0Out) -> L0Out {
    match out {
        host::L0Out::Overlong => L0Out::Overlong,
        host::L0Out::Quiet => L0Out::Quiet,
        host::L0Out::Answer(v) => L0Out::Answer { payload: payload_of(v) },
        host::L0Out::Junk(text) => L0Out::Fail {
            code: "junk",
            msg: format!("not JSON: {}", trim_2000(text.trim())),
        },
        host::L0Out::Exit { code, stderr } => L0Out::Fail {
            code: "exit",
            msg: format!("exit {}: {}", code, trim_500(stderr.trim())),
        },
        host::L0Out::Signal { num, stderr } => L0Out::Fail {
            code: "exit",
            msg: format!("signal {}: {}", host::signal_name(num), trim_500(stderr.trim())),
        },
        host::L0Out::Inner(msg) => L0Out::Fail { code: "inner", msg },
    }
}

fn trim_2000(s: &str) -> String {
    s.chars().take(2000).collect()
}

fn units_value(units: &Units) -> Value {
    Value::Obj(units.iter().map(|(u, amt)| (u.clone(), Value::Int(*amt))).collect())
}

fn remaining_value(ceiling: &Units, pool: &Units) -> Value {
    let mut entries = Vec::new();
    for (u, _) in ceiling {
        let amt = pool.iter().find(|(bu, _)| bu == u).map(|(_, v)| *v).unwrap_or(0).max(0);
        entries.push((u.clone(), Value::Int(amt)));
    }
    Value::Obj(entries)
}

/// The longest pause between two attempts to reach a peer that is away: short,
/// for a call may be waiting and an attempt costs one connection.
const AWAY_RETRY_MS: u64 = 2000;

fn backoff(f: u64) -> u64 {
    100u64.saturating_mul(1u64 << f.min(16)).min(5000)
}

fn reply_is_hang(reply: &Value) -> bool {
    matches!(reply, Value::Obj(fields) if fields.iter().any(|(f, v)| f == "hang" && v == &Value::Bool(true)))
}

impl Engine {
    // -- Level 1 slots and the queue ----------------------------------------

    /// The node whose process runs a neuron's calls (2.10): the neuron itself
    /// unless it shares one. Idempotent: a server maps to itself.
    fn srv(&self, node: usize) -> usize {
        self.nodes[node].serve
    }

    fn free_slot_of(&self, node: usize) -> bool {
        match self.serves.get(&self.srv(node)) {
            Some(s) => match &s.cur {
                Some(p) => p.ready && (p.slots.len() as u64) < p.max_inflight,
                None => false,
            },
            None => false,
        }
    }

    fn proc_of(&mut self, node: usize) -> Option<&mut Proc> {
        let node = self.srv(node);
        self.serves.get_mut(&node).and_then(|s| s.cur.as_mut())
    }

    /// One line into a serve process's stdin (3.2): a local process's writer
    /// thread, a hosted one's wire queue — neither ever blocks the decision
    /// thread, and a process that cannot take the line loses it the same way.
    fn l1_write(&mut self, node: usize, gen: usize, line: String) {
        let node = self.srv(node);
        if self.nodes[node].peer.is_some() {
            if let Some(peers) = self.peers.as_mut() {
                peers.serve_send(node, gen, line);
            }
        } else {
            self.host().l1_send(node, gen, line);
        }
    }

    fn slot_index_of(&self, work: usize) -> Option<usize> {
        let node = self.srv(self.works[work].node);
        let s = self.serves.get(&node)?;
        let p = s.cur.as_ref()?;
        p.slots.iter().position(|slot| slot.work == work)
    }

    fn slot_re_of(&self, work: usize) -> Option<u64> {
        let node = self.srv(self.works[work].node);
        self.serves
            .get(&node)
            .and_then(|s| s.cur.as_ref())
            .and_then(|p| p.slots.iter().find(|s| s.work == work).map(|s| s.re))
    }

    fn slot_cancelled(&self, node: usize, work: usize) -> bool {
        self.serves
            .get(&self.srv(node))
            .and_then(|s| s.cur.as_ref())
            .and_then(|p| p.slots.iter().find(|s| s.work == work))
            .map(|s| s.cancelled)
            .unwrap_or(false)
    }

    /// The level 1 call starts when its signal line is written (SPEC 10.3):
    /// the reserve check, then the entry, the reserve note, the line, and the
    /// reply and timeout wake-ups (the reply armed first, 6.2 rule 7). The
    /// real host writes the line through its writer thread and arms only the
    /// timeout: the reply arrives as a line, when the program sends it.
    fn signal_line(&mut self, work: usize) {
        let node = self.works[work].node;
        if let Err(why) = self.check_cost(work) {
            self.emit_fail(work, "budget", &why);
            self.mark_trace_refused(self.works[work].trace);
            self.set_done(work);
            let server = self.srv(node);
            if let Some(s) = self.serves.get_mut(&server) {
                s.queue.retain(|&w| w != work);
            }
            return;
        }
        let re;
        if self.is_real() {
            self.reserve_call(work);
            self.works[work].st = WSt::Running;
            let l1 = {
                let p = self.proc_of(node).expect("the process is up");
                let r = p.next_re;
                p.next_re += 1;
                p.slots.push(Slot {
                    re: r,
                    work,
                    cancelled: false,
                });
                (r, p.gen)
            };
            re = l1.0;
            self.works[work].re = re;
            // The envelope of 3.2: `type`, `re`, and the input as 3.1 (a
            // threshold's wrapper rides as its `payload` and `inputs` fields).
            let threshold = self.nodes[node].threshold;
            let input_value = self.input_value_of(work);
            let mut fields: Vec<(String, Value)> = Vec::new();
            match &input_value {
                // A gathered call (5.5) has the same wrapper, with `from`.
                Value::Obj(entries) if threshold > 1 || (self.nodes[node].gather && !self.works[work].inputs.is_empty()) => {
                    fields.extend(entries.iter().cloned())
                }
                other => fields.push(("payload".to_string(), other.clone())),
            }
            // A shared process (2.10): which entry the call is for, and the
            // entry's own arguments.
            let mut entry = None;
            let mut args_value = None;
            if let Some(args) = &self.nodes[node].share {
                entry = Some(self.nodes[node].display.clone());
                if !args.is_empty() {
                    args_value = Some(Value::Arr(args.iter().cloned().map(Value::Str).collect()));
                }
            }
            let gen = l1.1;
            // A process on a peer gets the signal in parts, so the signals of
            // one forward cross the wire together (decision 0030, step 4).
            let srv = self.srv(node);
            if self.nodes[srv].peer.is_some() {
                if let Some(peers) = self.peers.as_mut() {
                    let common: std::sync::Arc<str> = json::write(&Value::Obj(fields)).into();
                    peers.serve_signal(
                        srv,
                        gen,
                        crate::peers::Sig {
                            re,
                            entry,
                            args: args_value,
                            common,
                        },
                    );
                }
                self.effect_begun(work);
                self.arm(self.now + self.nodes[node].timeout, Wake::CallTimeout { work });
                return;
            }
            let mut all: Vec<(String, Value)> = vec![
                ("type".to_string(), Value::Str("signal".into())),
                ("re".to_string(), Value::Int(re as i64)),
            ];
            all.extend(fields);
            if let Some(entry) = entry {
                all.push(("as".to_string(), Value::Str(entry)));
            }
            if let Some(args) = args_value {
                all.push(("args".to_string(), args));
            }
            let line = json::write(&Value::Obj(all));
            self.l1_write(node, gen, line);
            self.effect_begun(work);
            self.arm(self.now + self.nodes[node].timeout, Wake::CallTimeout { work });
            return;
        }
        let prog = self.nodes[self.srv(node)].prog.clone();
        let entry = self.match_call_entry(&prog, work, false);
        let after = entry.after;
        self.works[work].entry = Some(entry);
        self.reserve_call(work);
        self.works[work].st = WSt::Running;
        re = {
            let p = self.proc_of(node).expect("the process is up");
            let r = p.next_re;
            p.next_re += 1;
            p.slots.push(Slot {
                re: r,
                work,
                cancelled: false,
            });
            r
        };
        self.works[work].re = re;
        self.effect_begun(work);
        self.arm(self.now + after, Wake::L1Reply { work });
        self.arm(self.now + self.nodes[node].timeout, Wake::CallTimeout { work });
    }

    /// The `cancel` line (3.2): the neuron SHOULD stop and MUST reply, which
    /// frees its slot. The real host sends it through the writer; the
    /// scripted host sends the line its entry's `onCancel` promises.
    fn send_cancel_line(&mut self, node: usize, re: u64) {
        let node = self.srv(node);
        if !self.is_real() {
            return;
        }
        let gen = self.proc_of(node).map(|p| p.gen).unwrap_or(0);
        if gen == 0 {
            return;
        }
        let line = json::write(&Obj::new().str("type", "cancel").int("re", re as i64).build());
        self.l1_write(node, gen, line);
    }

    /// A free slot takes the next waiting call, in the order it queued (3.2).
    fn drain_serve(&mut self, node: usize) {
        let node = self.srv(node);
        while self.free_slot_of(node) {
            let Some(s) = self.serves.get_mut(&node) else { break };
            let Some(next_index) = s.queue.iter().position(|&w| !self.works[w].done) else {
                break;
            };
            let Some(next) = s.queue.remove(next_index) else { break };
            // What ended before this start reports its `finished` first (6.2
            // rule 8): a queued call refused for its budget, and the call that
            // freed the slot, which every caller has marked done and reported.
            self.finish_check(None);
            self.signal_line(next);
        }
    }

    fn free_slot(&mut self, work: usize) {
        let node = self.works[work].node;
        if let Some(p) = self.proc_of(node) {
            p.slots.retain(|slot| slot.work != work);
        }
    }

    // -- A reply the script scheduled ----------------------------------------

    /// The wake-up armed at the signal write: the reply's lines (5.2). A
    /// `crash` is the process's exit at that instant; a `hang` never answers.
    fn fire_l1_reply(&mut self, work: usize) {
        // The process writes its scheduled lines whatever the engine did to
        // the call, unless it was cancelled and has `onCancel` (below): a cut
        // call's answers arrive and are discarded by their `re`; a work that
        // is done no longer has a program to answer.
        let running = self.works.get(work).map(|w| w.running()).unwrap_or(false);
        if !running {
            return;
        }
        let node = self.srv(self.works[work].node);
        // A cancelled `re` without `onCancel` writes its line all the same,
        // for that program ignores the cancel: `reply_line` discards it and
        // frees the slot (3.2), which commits the cut call.
        let gen = self.proc_of(node).map(|p| p.gen).unwrap_or(0);
        let entry = self.works[work].entry.as_ref().expect("the call has an entry");
        // A program with `onCancel` abandons its scheduled reply once the
        // cancel arrives: only the cancel's reply answers it (CONFORMANCE 5.1).
        if entry.on_cancel.is_some() && self.slot_cancelled(node, work) {
            return;
        }
        let (lines, crash, hang) = script_lines(&entry.reply, self.works[work].re);
        if crash {
            // The process exits with status 1: nothing; the crash follows.
            self.process_down(node, true, false);
            return;
        }
        if hang {
            return;
        }
        for line in lines {
            self.consume_line(node, gen, line);
        }
    }

    /// The reply the script's `onCancel` promised (5.1): the reply for the
    /// cancelled `re` is discarded, but the slot frees, which commits the cut
    /// call and starts the next one in the queue.
    fn fire_cancel_reply(&mut self, work: usize) {
        if self.works[work].done {
            return; // its record may be let go, and names no neuron
        }
        let node = self.srv(self.works[work].node);
        let Some(slot_ix) = self.slot_index_of(work) else { return };
        if !self.slot_index_cancelled(node, slot_ix) {
            return;
        }
        let Some(entry) = self.works[work].entry.clone() else { return };
        let Some((_, reply)) = entry.on_cancel else { return };
        let (lines, crash, _hang) = script_lines(&reply, self.works[work].re);
        let gen = self.proc_of(node).map(|p| p.gen).unwrap_or(0);
        if crash {
            self.process_down(node, true, false);
            return;
        }
        for line in lines {
            self.consume_line(node, gen, line);
        }
    }

    // -- One stdout line -----------------------------------------------------

    /// One line arrives at the engine: framing, junk, protocol errors, and the
    /// reply types of SPEC 3.2. On the real host every line before the
    /// process's `ready` is a first line: a valid one starts the process, and
    /// anything else is a failed start (Appendix C). A pong of a ping is the
    /// engine's own message (3.2).
    fn consume_line(&mut self, node: usize, gen: usize, line: Line) {
        let valid = self
            .serves
            .get(&node)
            .and_then(|s| s.cur.as_ref())
            .map(|p| p.gen == gen)
            .unwrap_or(false);
        if !valid {
            return; // a line of an older process, or no such process
        }
        // A new scope ends the process's borrow before the engine's own
        // fields are used again. (The line number counts every line, ready
        // included, from 1 per process, 3.2.)
        let line_no = {
            let p = self.proc_of(node).expect("the process is up");
            p.lines += 1;
            p.lines
        };
        let ready = self.proc_of(node).map(|p| p.ready).unwrap_or(false);
        if !ready && self.is_real() {
            match line {
                Line::Obj(v) => match ready_line_error(&v) {
                    None => self.ready_ok(node, gen, v.get("maxInflight").and_then(|x| x.as_u64())),
                    Some(why) => self.start_failed(node, gen, why, false),
                },
                Line::Text(_) | Line::Overlong => {
                    self.start_failed(node, gen, "the first line is not a ready object".into(), false);
                }
            }
            return;
        }
        match line {
            Line::Text(t) => {
                self.junk_line(node, line_no, t);
            }
            Line::Overlong => {
                self.overlong_line(node);
            }
            Line::Obj(v) => {
                if !is_protocol_object(&v) {
                    self.junk_line(node, line_no, json_text(&v));
                    return;
                }
                let now = self.now;
                if let Some(s) = self.serves.get_mut(&node) {
                    s.heard = Some(now);
                }
                match type_field(&v).unwrap_or_default() {
                    "answer" | "quiet" | "error" => self.reply_line(node, v),
                    "pong" => self.pong_line(node, v),
                    _ => {} // an unknown message type is ignored
                }
            }
        }
    }

    /// A junk line (3.2): a note with the line number (from 1, ready included)
    /// and the first 2000 characters, then the failure when exactly one call
    /// is running at the neuron.
    fn junk_line(&mut self, node: usize, line_no: u64, text: String) {
        let inst = self.nodes[node].inst;
        self.emit(
            inst,
            self.note_ev_extra(node, "junk", Some(line_no), Some(text.chars().take(2000).collect())),
        );
        // "Running" counts every call that holds a slot, a cancelled one
        // included; a cancelled call is never failed. The failure's message
        // carries the line's first characters (probe p4).
        let running = self
            .serves
            .get(&node)
            .and_then(|s| s.cur.as_ref())
            .map(|p| p.slots.len())
            .unwrap_or(0);
        if running == 1 {
            let work = self
                .serves
                .get(&node)
                .and_then(|s| s.cur.as_ref())
                .and_then(|p| p.slots.first())
                .map(|s| s.work)
                .expect("one slot");
            if !self.slot_cancelled(node, work) && self.works[work].running() && !self.works[work].cut {
                self.commit_call(work);
                self.emit_fail(work, "junk", &format!("junk on stdout: {}", trim_2000(&text)));
                let node = self.works[work].node;
                self.set_done(work);
                self.free_slot(work);
                self.drain_serve(node);
                self.finish_check(None);
            }
        }
    }

    /// A line over 1 MiB (3.2): `output` with exactly one call running, else
    /// every running call fails with `crash`; the process is killed and the
    /// neuron restarted either way.
    fn overlong_line(&mut self, node: usize) {
        let slots = self
            .serves
            .get(&node)
            .and_then(|s| s.cur.as_ref())
            .map(|p| p.slots.clone())
            .unwrap_or_default();
        if slots.len() == 1 && !slots[0].cancelled {
            let work = slots[0].work;
            self.commit_call(work);
            self.emit_fail(work, "output", "output too large");
            self.set_done(work);
        } else {
            for slot in &slots {
                if slot.cancelled || !self.works[slot.work].running() || self.works[slot.work].cut {
                    continue;
                }
                self.commit_call(slot.work);
                self.emit_fail(slot.work, "crash", &self.crash_msg(node));
                self.set_done(slot.work);
            }
        }
        self.process_down(node, true, false);
    }

    fn crash_msg(&self, node: usize) -> String {
        let stderr = self
            .serves
            .get(&node)
            .and_then(|s| s.cur.as_ref())
            .and_then(|p| p.spec.stderr.clone())
            .unwrap_or_default();
        if stderr.is_empty() {
            "process failed".to_string()
        } else {
            format!("process failed: {}", trim_500(&stderr))
        }
    }

    /// Would this line be a reply, and no protocol error, if the call still ran?
    fn is_reply(&self, work: usize, value: &Value) -> bool {
        match value.get("type").and_then(Value::as_str) {
            Some("answer") => self.validate_reply(value, self.works[work].node).is_ok(),
            Some("error") => value.get("message").and_then(Value::as_str).is_some(),
            _ => true,
        }
    }

    /// An `answer`, `quiet` or `error` line: the reply for its `re`, a
    /// protocol error (6.1), or a crash when an `error` has no `re`.
    fn reply_line(&mut self, node: usize, value: Value) {
        if value.get("type").and_then(|v| v.as_str()) != Some("error") && value.get("re").and_then(|v| v.as_u64()).is_none() {
            return; // an answer or quiet without a usable re: discarded
        }
        if value.get("type").and_then(|v| v.as_str()) == Some("error") && value.get("re").is_none() {
            // Error without re: the process itself failed (crash).
            self.process_down(node, true, false);
            return;
        }
        let Some(re) = value.get("re").and_then(|v| v.as_u64()) else {
            return;
        };
        let slot = self
            .serves
            .get(&node)
            .and_then(|s| s.cur.as_ref())
            .and_then(|p| p.slots.iter().find(|s| s.re == re))
            .cloned();
        let Some(slot) = slot else { return }; // cancelled, finished or unknown re
        let work = slot.work;
        if slot.cancelled {
            // A reply for an re that was cancelled: discarded, but the slot
            // frees (3.2), which commits the cut call, at what it says it used
            // if it is a reply at all.
            if self.is_reply(work, &value) {
                self.claim(work, value.get("used"));
            }
            self.commit_call(work);
            self.finish_check(None);
            self.set_done(work);
            self.free_slot(work);
            self.drain_serve(node);
            self.finish_check(None);
            return;
        }
        self.claim(work, value.get("used"));
        match value.get("type").and_then(|v| v.as_str()).unwrap_or_default() {
            "answer" => match self.validate_reply(&value, self.works[work].node) {
                Ok((to, replaces, items_to)) => {
                    // The line is the engine's now: its payload moves out.
                    let payload = match value {
                        Value::Obj(mut fields) => {
                            let at = fields.iter().position(|(k, _)| k == "payload").expect("validated");
                            fields.swap_remove(at).1
                        }
                        _ => unreachable!("an answer line is an object"),
                    };
                    let payload = payload_of(payload);
                    self.call_replied(
                        work,
                        Outcome::Answer {
                            payload,
                            to,
                            replaces,
                            items_to,
                        },
                    );
                }
                Err(cause) => self.protocol_error(work, &cause),
            },
            "quiet" => self.call_replied(work, Outcome::Quiet),
            "error" => match value.get("message").and_then(|v| v.as_str()) {
                Some(msg) => self.call_replied(
                    work,
                    Outcome::Fail {
                        code: "neuron",
                        msg: msg.to_string(),
                    },
                ),
                None => self.protocol_error(work, "the error has no message"),
            },
            _ => {}
        }
    }

    fn protocol_error(&mut self, work: usize, cause: &str) {
        let node = self.works[work].node;
        // Not a reply, and what it says of its cost is no better.
        self.works[work].used = None;
        self.commit_call(work);
        self.emit_fail(work, "protocol", &format!("protocol: {}", cause));
        self.set_done(work);
        self.free_slot(work);
        self.drain_serve(node);
        self.finish_check(None);
    }

    /// The validity of a reply: `payload` present, `replaces` a string or
    /// null of at most 256 bytes, `to` naming only outgoing links (3.2).
    /// The result's three states (5.2): absent inherits, `null` clears, and a
    /// string sets.
    #[allow(clippy::type_complexity)]
    fn validate_reply(
        &self,
        value: &Value,
        node: usize,
    ) -> Result<(Option<Vec<usize>>, KeyThree, Option<Vec<Option<Vec<usize>>>>), String> {
        let Some(payload) = value.get("payload") else {
            return Err("the answer has no payload".into());
        };
        let replaces: KeyThree = match value.get("replaces") {
            None => None, // inherited later, when the forward is built
            Some(Value::Null) => Some(None),
            Some(Value::Str(s)) => {
                if s.len() > 256 {
                    return Err("the replaces key is longer than 256 bytes".into());
                }
                Some(Some(s.clone()))
            }
            Some(_) => return Err("replaces is neither a string nor null".into()),
        };
        // The neuron's outgoing links by id, made once: an `itemsTo` of n
        // items looks n ids up, and a scan of the links for each would make a
        // reply of n items to n links cost n squared.
        let links = if value.get("to").is_some() || value.get("itemsTo").is_some() {
            self.out_by_id(node)
        } else {
            HashMap::new()
        };
        let to = match value.get("to") {
            None => None,
            Some(v) => Some(Self::resolve_to(&links, v, "to")?),
        };
        // `itemsTo` (3.2, decision 0034): one `to` or `null` per item of an
        // `each` answer.
        let items_to = match value.get("itemsTo") {
            None => None,
            Some(_) if !self.nodes[node].each => return Err("itemsTo is only for a neuron with each".into()),
            Some(Value::Arr(entries)) => {
                let items = match payload {
                    Value::Arr(items) => items.len(),
                    _ => return Err("itemsTo needs an array payload".into()),
                };
                if entries.len() != items {
                    return Err(format!("itemsTo has {} entries for {} items", entries.len(), items));
                }
                let mut out = Vec::with_capacity(entries.len());
                for entry in entries {
                    out.push(match entry {
                        Value::Null => None,
                        v => Some(Self::resolve_to(&links, v, "itemsTo")?),
                    });
                }
                Some(out)
            }
            Some(_) => return Err("itemsTo is an array of tos".into()),
        };
        Ok((to, replaces, items_to))
    }

    /// A reply's `to`, or one entry of its `itemsTo` (3.2): neuron ids, each
    /// an outgoing link of the neuron or a counted entry (2.11) naming every
    /// copy of it that is one, each once.
    /// The links named, each once, in the neuron's link order (4.4: a
    /// forward goes along its links in their order, whatever order `to`
    /// names them in).
    fn resolve_to(links: &HashMap<&str, Vec<(usize, usize)>>, v: &Value, what: &str) -> Result<Vec<usize>, String> {
        let Value::Arr(items) = v else {
            return Err(format!("{what} is an array of neuron ids"));
        };
        let mut named: Vec<(usize, usize)> = Vec::new();
        for item in items {
            let Some(id) = item.as_str() else {
                return Err(format!("{what} is an array of neuron ids"));
            };
            let Some(ts) = links.get(id) else {
                return Err(format!("{what} names '{}', which is not an outgoing link", id));
            };
            named.extend_from_slice(ts);
        }
        named.sort_unstable();
        named.dedup();
        Ok(named.into_iter().map(|(_, t)| t).collect())
    }

    /// A neuron's outgoing links by id: each link under its own id, and each
    /// copy of a counted entry under the entry's id too (2.11), in link order.
    /// Each is (its place in the neuron's links, the neuron).
    fn out_by_id(&self, node: usize) -> HashMap<&str, Vec<(usize, usize)>> {
        let mut links: HashMap<&str, Vec<(usize, usize)>> = HashMap::new();
        for (pos, &t) in self.nodes[node].out.iter().enumerate() {
            let n = &self.nodes[t];
            links.entry(n.display.as_str()).or_default().push((pos, t));
            if let Some(entry) = n.copy_of.as_deref() {
                links.entry(entry).or_default().push((pos, t));
            }
        }
        links
    }

    fn slot_index_cancelled(&self, node: usize, slot_ix: usize) -> bool {
        self.serves
            .get(&self.srv(node))
            .and_then(|s| s.cur.as_ref())
            .and_then(|p| p.slots.get(slot_ix))
            .map(|s| s.cancelled)
            .unwrap_or(false)
    }
}
// ---------------------------------------------------------------------------
// The level 1 process lifecycle, and the composed neurons
// ---------------------------------------------------------------------------

impl Engine {
    /// Start a level 1 process: write the `hello` line, arm the start
    /// deadline, and on the scripted host arm the instant the program would
    /// say `ready` (5.3). A restart is preceded by a note (6.3). The real
    /// host spawns a process and writes `hello` to it; its ready line arrives
    /// through the stream, and only its start deadline is armed here.
    fn spawn_process(&mut self, node: usize, restart_note: bool) {
        let (silence, gen) = {
            let s = self.serves.get_mut(&node).expect("the server");
            s.procs += 1;
            s.down = false;
            s.ping_open = None;
            s.heard = None;
            (s.silence, s.procs)
        };
        let prog = self.nodes[node].prog.clone();
        let spec = if self.is_real() {
            Value::Obj(Vec::new())
        } else if let Some(programs) = self.programs.as_mut() {
            programs.start(&prog, gen)
        } else {
            self.script
                .get(&self.nodes[node].prog)
                .and_then(|p| p.starts.get(gen - 1))
                .cloned()
                .unwrap_or(Value::Obj(Vec::new()))
        };
        let spec = StartSpec::from(&spec);
        if restart_note {
            self.emit_node_note(node, "restart");
        }
        let ready = spec.ready;
        {
            let s = self.serves.get_mut(&node).expect("the server");
            s.cur = Some(Proc {
                gen,
                spec,
                ready: false,
                ready_at: 0,
                alive: true,
                max_inflight: 1,
                next_re: 1,
                slots: Vec::new(),
                lines: 0,
                gid: None,
            });
        }
        if self.is_real() {
            let display = self.nodes[node].display.clone();
            let cmd = self.nodes[node].cmd.clone();
            let env = self.nodes[node].env.clone();
            let settings = self.nodes[node].settings.clone();
            let cwd = self.nodes[node].cwd.clone();
            let hello = json::write(&Obj::new().int("v", 1).str("type", "hello").str("neuron", &display).build());
            // The serve starts where the placement put it (decision 0013, P1):
            // one `serve_start` on the wire, the peer spawns and owns the
            // process for its life, and its lines and death come back through
            // the same queue a local process's do. What fails before a process
            // could exist arrives as a start failure with the wire's word.
            let spawn: Result<Option<i32>, String> = if let Some(peer) = self.nodes[node].peer {
                let req = crate::peers::ServeReq {
                    node: display.clone(),
                    hello: hello.clone(),
                    argv: cmd.cmd.clone(),
                    cwd: cwd.clone(),
                    env: env.clone(),
                    timeout: silence,
                    again: gen > 1,
                    may: self.nodes[node].may.clone(),
                    confined: self.confine.is_some(),
                };
                let post = self.host().post_handle();
                match self.peers.as_mut() {
                    Some(peers) => peers.serve_start(post, node, gen, peer, req).map(|_| None),
                    None => Err("no peers table for a placed neuron".into()),
                }
            } else {
                #[cfg(unix)]
                if gen == 1 {
                    let has = |n: &str| crate::settings::given(n, &env, &settings)?.into_string().ok();
                    if let Some(why) = crate::mcp_neuron::caution(&cmd.cmd, has) {
                        host::say(&format!("warning: '{display}': {why}"));
                    }
                }
                self.host()
                    .l1_begin(node, gen, &hello, &cmd, cwd.as_deref(), &env, &settings)
                    .map(Some)
            };
            match spawn {
                Ok(gid) => {
                    if let Some(g) = gid {
                        if let Some(s) = self.serves.get_mut(&node) {
                            if let Some(p) = s.cur.as_mut() {
                                p.gid = Some(g);
                            }
                        }
                    }
                }
                Err(why) => {
                    // A start that never began: the first refuses the engine
                    // (3.2, Appendix C); a later one is a failed start — and,
                    // at five consecutive ones, the final failure of the
                    // neuron (finding 6, 0014).
                    let procs = self.serves.get(&node).map(|s| s.procs).unwrap_or(0);
                    if procs <= 1 {
                        self.refused = Some(format!(
                            "the serve program of '{}' failed its first start: {}",
                            self.nodes[node].display, why
                        ));
                    } else if let Some(s) = self.serves.get_mut(&node) {
                        s.f += 1;
                        s.down = true;
                        s.ping_open = None;
                        s.cur = None;
                        if s.f >= 5 {
                            self.serve_failed_at_limit(node);
                        } else {
                            let f = s.f;
                            self.arm(self.now + backoff(f), Wake::RestartDue { server: node });
                        }
                    }
                    return;
                }
            }
        }
        // The program writes `hello` at once. The scripted host's `ready`
        // line comes `ready` later, default 0 (the next instant); a `ready`
        // of `false` (never) arms nothing: only the start deadline waits
        // (5.3, never-ready). The ready wake-up is armed before the deadline
        // (3.2, probe p3): a ready at the deadline's instant is within
        // timeout. The real host's ready is its process's first line; no
        // wake-up invents it.
        if let Some(ready_ms) = ready {
            if !self.is_real() {
                self.arm(self.now + ready_ms, Wake::ReadyAt { server: node, gen });
            }
        }
        self.arm(self.now + silence, Wake::StartDeadline { server: node, gen });
    }

    /// The start deadline of a process that never said `ready` (5.3): the
    /// first start refuses the engine; a later one is a failed start.
    fn fire_start_deadline(&mut self, server: usize, gen: usize) {
        let valid = self
            .serves
            .get(&server)
            .and_then(|s| s.cur.as_ref())
            .map(|p| p.gen == gen && !p.ready)
            .unwrap_or(false);
        if !valid {
            return;
        }
        let silence = self.serves.get(&server).map(|s| s.silence).unwrap_or(0);
        // A peer that has not even taken the start by now is away; one that
        // has says nothing about its program.
        let away = self.nodes[server].peer.is_some() && self.peers.as_ref().is_some_and(|p| !p.serve_taken(server, gen));
        self.start_failed(server, gen, format!("no ready within {} ms", silence), away);
    }

    /// A start failed (no ready, a `ready` of the wrong shape, a spawn that
    /// never began): the first start refuses the engine (3.2, Appendix C:
    /// the engine does not restart a neuron whose first start fails); a later
    /// one is a failed start, with the backoff and the limit of 5. The real
    /// host's group is term'd at once, its grace armed if it may survive.
    /// The stderr head a serve process left (6.1's crash message): a local
    /// process's own head, or the one the worker's `down` carried for a
    /// hosted one.
    fn serve_stderr_head(&self, node: usize, gen: usize) -> String {
        if self.nodes[node].peer.is_some() {
            if let Some(peers) = &self.peers {
                return peers.serve_stderr(node, gen);
            }
        }
        match self.real.as_ref() {
            Some(host) => host.l1_stderr_head(node, gen),
            None => String::new(),
        }
    }

    /// A start failed (no ready, a `ready` of the wrong shape, a spawn that
    /// never began): the first start refuses the engine (3.2, Appendix C:
    /// the engine does not restart a neuron whose first start fails); a later
    /// one is a failed start, with the backoff and the limit of 5. The real
    /// host's group is term'd at once, its grace armed if it may survive.
    ///
    /// `away`: the peer could not be reached, which says nothing about the
    /// program and counts for nothing: the engine goes on trying until the
    /// peer is back or the run is over. (Not while the run starts: nothing
    /// limits that wait, so there it counts as any failed start.)
    fn start_failed(&mut self, server: usize, gen: usize, reason: String, away: bool) {
        let real = self.is_real();
        let procs = self.serves.get(&server).map(|s| s.procs).unwrap_or(0);
        if procs <= 1 {
            self.refused = Some(format!(
                "the serve program of '{}' failed its first start: {}",
                self.nodes[server].display, reason
            ));
            if real {
                if let Some(g) = self.serves.get(&server).and_then(|s| s.cur.as_ref()).and_then(|p| p.gid) {
                    host::kill_group(g); // silent: a refused run reports nothing
                }
            }
            return;
        }
        // A hosted serve's failed start drops its connection: the worker
        // stops the process stdin-first (3.2), and whatever of the start
        // attempt may have spawned is the peer's to end.
        if real && self.nodes[server].peer.is_some() {
            if let Some(peers) = self.peers.as_mut() {
                peers.serve_abort(server, gen);
            }
        }
        let (alive, ignore_term, survivor, gid) = if real {
            let filtered = self
                .serves
                .get(&server)
                .and_then(|s| s.cur.as_ref())
                .filter(|p| p.gen == gen)
                .map(|p| (p.alive, p.spec.ignore_term, p.spec.leaves, p.gid));
            match filtered {
                Some((a, i, s, g)) => (a, i, s, g),
                None => (false, false, false, None),
            }
        } else {
            let cur = self.serves.get(&server).and_then(|s| s.cur.as_ref()).filter(|p| p.gen == gen);
            match cur.map(|p| (p.alive, p.spec.ignore_term, p.spec.leaves)) {
                Some((a, i, s)) => (a, i, s, None),
                None => (false, false, false, None),
            }
        };
        let away = away && self.reporting;
        if let Some(s) = self.serves.get_mut(&server) {
            if away {
                // The failure that took the process was the link's as well.
                s.f = 0;
            } else {
                s.f += 1;
                // Reached again, and the start failed: noted as any restart.
                if std::mem::take(&mut s.away) > 0 {
                    self.emit_node_note(server, "restart");
                }
            }
        }
        let grace = if real {
            match gid {
                Some(g) => {
                    let is_alive = host::group_alive(g);
                    if is_alive || alive || survivor {
                        self.emit_node_note(server, "term");
                    }
                    host::term_group(g);
                    is_alive
                }
                None => {
                    // Nothing was told to stop on a peer that was not reached.
                    if (alive || survivor) && !away {
                        self.emit_node_note(server, "term");
                    }
                    false
                }
            }
        } else if alive || survivor {
            self.emit_node_note(server, "term");
            ignore_term || survivor
        } else {
            false
        };
        if grace {
            self.arm_terminate_grace(server, gen);
        }
        if let Some(s) = self.serves.get_mut(&server) {
            s.down = true;
            s.ping_open = None;
            s.cur = None;
        }
        // Five consecutive failed starts: the neuron is failed and nothing
        // waits for a restart to free its queue (finding 6, 0014); before
        // the limit, the backoff schedules the next start.
        let f = self.serves.get(&server).map(|s| s.f).unwrap_or(0);
        if away {
            self.peer_is_away(server);
        } else if f >= 5 {
            self.serve_failed_at_limit(server);
        } else {
            self.arm(self.now + backoff(f), Wake::RestartDue { server });
        }
        self.finish_check(None);
    }

    /// An attempt did not reach the peer of a serve: try again soon, and from
    /// the first such attempt on a call waits no longer than the neuron's
    /// `silence` (its `timeout` without one), counted from when it began to wait or the process was lost,
    /// whichever is later.
    fn peer_is_away(&mut self, server: usize) {
        let Some(s) = self.serves.get_mut(&server) else { return };
        s.away += 1;
        let (attempts, silence, down_at) = (s.away, s.silence, s.down_at);
        if attempts == 1 {
            s.outage += 1;
            let outage = s.outage;
            for work in s.queue.clone() {
                let since = self.works[work].queued_at.max(down_at);
                self.arm(self.now.max(since + silence), Wake::AwayLimit { work, outage });
            }
        }
        self.arm(self.now + backoff(attempts).min(AWAY_RETRY_MS), Wake::RestartDue { server });
    }

    /// The peer is still away, and this call has waited for it long enough.
    /// Nothing of it ever started.
    fn fire_away_limit(&mut self, work: usize, outage: usize) {
        // Answered since, its record may be let go, and names no neuron.
        if self.works[work].done {
            return;
        }
        let node = self.srv(self.works[work].node);
        let Some(s) = self.serves.get_mut(&node) else { return };
        if s.away == 0 || s.outage != outage || self.works[work].st != WSt::Queued {
            return;
        }
        s.queue.retain(|&w| w != work);
        let gen = s.procs;
        let peer = match (&self.peers, self.nodes[node].peer) {
            (Some(peers), Some(p)) => peers.name(p),
            _ => String::new(),
        };
        self.commit_call(work);
        // Back, with a program that is not ready yet, is as late for the call.
        let why = match self.peers.as_ref().is_some_and(|p| p.serve_taken(node, gen)) {
            true => format!("peer {} was away and its program is not ready yet", peer),
            false => format!("peer {} cannot be reached", peer),
        };
        self.emit_fail(work, "start", &format!("neuron failed to start: {}", why));
        self.set_done(work);
        self.finish_check(None);
    }

    /// The failed-start limit reached (3.2, SPEC: when `f` reaches 5 the
    /// neuron is failed): every input waiting for a process is failed with
    /// `start` (6.1), no restart is scheduled, and `start_new_call` refuses
    /// the neuron's later inputs. One finalizer for each failed-start path
    /// (the spawn that never began, a start that produced no ready, a death
    /// inside the limit), which before this change kept scheduling restarts
    /// past the limit for ever (finding 6, 0014).
    fn serve_failed_at_limit(&mut self, server: usize) {
        let queued: Option<std::collections::VecDeque<usize>> = self.serves.get_mut(&server).map(|s| {
            s.failed = true;
            std::mem::take(&mut s.queue)
        });
        for queued in queued.unwrap_or_default() {
            let (done, st) = (self.works[queued].done, self.works[queued].st);
            if done || st != WSt::Queued {
                continue;
            }
            self.commit_call(queued);
            self.emit_fail(queued, "start", "neuron failed to start");
            self.set_done(queued);
        }
    }

    /// The first line said ready (the real host's path; the scripted host's
    /// `ready` arrives as a wake-up with its line counted there): the
    /// process's run clock starts now, its pings are armed, and whatever was
    /// queued runs (3.2).
    fn ready_ok(&mut self, server: usize, gen: usize, max: Option<u64>) {
        {
            let s = self.serves.get_mut(&server).expect("server");
            let p = s.cur.as_mut().expect("cur");
            p.ready = true;
            p.ready_at = self.now;
            p.max_inflight = max.unwrap_or(1).max(1);
            // Back on a peer that was away: the attempts in between started no
            // process and have no note, so the one that did is noted here.
            if std::mem::take(&mut s.away) > 0 {
                self.emit_node_note(server, "restart");
            }
        }
        self.arm(self.now + self.ping_every, Wake::PingTick { server, gen });
        self.drain_serve(server);
        self.finish_check(None);
    }

    /// An answer arrived for a ping (the real host's pong; the scripted one
    /// arrives as a wake-up): the ping is closed and the failed-start count
    /// clears (3.2). A pong for no ping of this process is ignored.
    fn pong_line(&mut self, node: usize, v: Value) {
        let Some(n) = v.get("n").and_then(|x| x.as_u64()) else { return };
        let Some(s) = self.serves.get_mut(&node) else { return };
        if s.ping_open != Some(n) {
            return;
        }
        s.ping_open = None;
        s.f = 0;
        s.losses = 0;
    }

    /// A level 1 process went down on the real host (Appendix C: noticed when
    /// it exits, after the settle, or when its stdout closes): a process past
    /// its ready is a crash; one before it never really started.
    fn host_l1_down(&mut self, server: usize, gen: usize, exited: bool, lost: bool) {
        let valid = self
            .serves
            .get(&server)
            .and_then(|s| s.cur.as_ref())
            .map(|p| p.gen == gen)
            .unwrap_or(false);
        if !valid {
            return;
        }
        let ready = self.proc_of(server).map(|p| p.ready).unwrap_or(false);
        if ready {
            if let Some(s) = self.serves.get_mut(&server) {
                s.lost = lost;
            }
            self.process_down(server, !exited, false);
        } else {
            let reason = if self.nodes[server].peer.is_some() {
                // The wire died, or the worker did: no ready crossed, and the
                // process's fate was never the driver's to see.
                "the peer's serve closed its wire before it was ready".to_string()
            } else if exited {
                "the process ended before it was ready".to_string()
            } else {
                "stdout closed before it was ready".to_string()
            };
            self.start_failed(server, gen, reason, false);
        }
    }

    /// The instant the program would write its first line (5.3): the `first`
    /// line, or the `ready` object built from `readyV` and `maxInflight`.
    fn fire_ready_at(&mut self, server: usize, gen: usize) {
        // The generation must still be the current one and not ready yet.
        let valid = self
            .serves
            .get(&server)
            .and_then(|s| s.cur.as_ref())
            .map(|p| p.gen == gen && !p.ready)
            .unwrap_or(false);
        if !valid {
            return;
        }
        let line = {
            let s = self.serves.get(&server).expect("server");
            let p = s.cur.as_ref().expect("cur");
            p.spec.first_line.clone()
        };
        // Validation (3.2, CONFORMANCE 4.3): the first line is a valid
        // `ready` object, with the `v` of the engine's `hello` and a
        // `maxInflight`, if any, of at least 1; that line's limit is the one
        // that holds.
        let reason = ready_line_error(&line);
        if reason.is_none() {
            // The process is ready; its run clock starts now.
            let max = line.get("maxInflight").and_then(Value::as_u64).unwrap_or(1);
            let now = self.now;
            let end_at = {
                let mut armed = None;
                if let Some(p) = self.proc_of(server) {
                    p.ready = true;
                    p.ready_at = now;
                    p.max_inflight = max;
                    p.lines += 1; // the ready line counts (from 1, per process)
                    if p.spec.end.is_some() {
                        armed = Some(p.spec.end.as_ref().map(|(ms, _)| *ms).unwrap_or(0));
                    }
                }
                armed
            };
            if let Some(ms) = end_at {
                self.arm(self.now + ms, Wake::EndAt { server, gen });
            }
            self.arm(self.now + self.ping_every, Wake::PingTick { server, gen });
            self.drain_serve(server);
            self.finish_check(None);
            return;
        }
        // A protocol error at the first line: the first start refuses the
        // engine; a later one is a failed start (3.2, Appendix C).
        self.start_failed(server, gen, reason.unwrap_or_default(), false);
    }

    /// The kill grace of a terminated group (6.3): 2000 ms later whatever is
    /// left of it is killed. The state lives on the server: the process record
    /// is already gone when the grace fires, and the neuron may have restarted
    /// and crashed again by then, so each group has a grace of its own. Armed
    /// only for a group somebody is left of: by the script's word, or by the
    /// OS's, which the real host asks again when the grace is over.
    fn arm_terminate_grace(&mut self, server: usize, gen: usize) {
        let Some(s) = self.serves.get_mut(&server) else { return };
        let gid = s.cur.as_ref().filter(|p| p.gen == gen).and_then(|p| p.gid);
        s.graces.push(Grace { gen, gid });
        self.arm(self.now + 2000, Wake::ServeGrace { server, gen });
    }

    /// The process's scripted end (5.3): `exit` at once, `closeStdout` with the
    /// leader alive, `error` with the leader alive. All three are crashes.
    fn fire_end_at(&mut self, server: usize, gen: usize) {
        let state = self.serves.get(&server).and_then(|s| {
            s.cur
                .as_ref()
                .filter(|p| p.gen == gen)
                .map(|p| (p.ready, p.alive, p.spec.end.as_ref().map(|(_, h)| h.clone())))
        });
        let Some((ready, alive, how)) = state else { return };
        if !ready || !alive {
            return;
        }
        let alive_now = how.as_deref() != Some("exit");
        self.process_down(server, alive_now, false);
    }

    /// The SIGKILL of a level 1 group that survived SIGTERM (6.3). Real: the
    /// group still has a member by the OS's word, so the note and the SIGKILL.
    fn fire_serve_grace(&mut self, server: usize, gen: usize) {
        let Some(s) = self.serves.get_mut(&server) else { return };
        let Some(i) = s.graces.iter().position(|g| g.gen == gen) else {
            return;
        };
        let grace = s.graces.remove(i);
        if !self.is_real() {
            self.emit_node_note(server, "kill");
        } else if let Some(gid) = grace.gid.filter(|g| host::group_alive(*g)) {
            self.emit_node_note(server, "kill");
            host::kill_group(gid);
        }
        self.finish_check(None);
    }

    /// The process is down (a crash: exit, closeStdout, an error line without
    /// `re`, an over-long line, a ping unanswered, a cancelled slot never
    /// freed): every running call fails (code crash), the group is killed, and
    /// the neuron restarts with the backoff of SPEC 3.2. On the real host the
    /// group term and its grace follow what the OS still holds.
    fn process_down(&mut self, server: usize, leader_alive: bool, hang: bool) {
        let spec = self
            .serves
            .get(&server)
            .and_then(|s| s.cur.as_ref())
            .map(|p| (p.spec.leaves, p.spec.ignore_term, p.gen, p.ready_at, p.slots.clone(), p.gid))
            .unwrap_or((false, false, 0, 0, Vec::new(), None));
        let (leaves, ignore_term, gen, ready_at, slots, gid) = spec;
        let crash_msg = if self.is_real() {
            let stderr = self.serve_stderr_head(server, gen);
            if stderr.trim().is_empty() {
                "process failed".to_string()
            } else {
                format!("process failed: {}", trim_500(&stderr))
            }
        } else {
            self.crash_msg(server)
        };
        // Every running call fails; the crashed call's program is over now.
        for slot in &slots {
            if !slot.cancelled {
                let work = slot.work;
                if self.works[work].running() && !self.works[work].cut {
                    self.commit_call(work);
                    self.emit_fail(work, "crash", &crash_msg);
                }
            }
        }
        // A cancelled call's slot frees when the process is gone; the cut call
        // commits then (10.4).
        for slot in &slots {
            if slot.cancelled && !self.works[slot.work].done {
                self.commit_call(slot.work);
                self.set_done(slot.work);
            } else if !slot.cancelled {
                self.set_done(slot.work);
            }
        }
        // What remains of the process group is killed with SIGTERM; the kill
        // grace follows 2000 ms later when a member remains (6.3). A hosted
        // serve has no group of the engine's own: dropping the connection is
        // the whole lever, and the worker ends the process stdin-first, then
        // term and kill (3.2, 6.3).
        if self.is_real() {
            if let Some(g) = gid {
                let alive = host::group_alive(g);
                if alive {
                    self.emit_node_note(server, "term");
                    host::term_group(g);
                }
                if alive {
                    self.arm_terminate_grace(server, gen);
                }
            } else if self.nodes[server].peer.is_some() {
                if let Some(peers) = self.peers.as_mut() {
                    peers.serve_abort(server, gen);
                }
            }
        } else {
            if leader_alive || leaves {
                self.emit_node_note(server, "term");
            }
            let grace = (leader_alive && ignore_term) || leaves;
            if grace {
                self.arm_terminate_grace(server, gen);
            }
        }
        let now = self.now;
        // The failed-start count: a pong or a life of at least 1000 ms that
        // does not end in a hang clears it; a shorter life, or the hang
        // itself, counts the start (3.2). At the limit of five, the one
        // finalizer fails the neuron and its queue (finding 6, 0014).
        let at_limit = {
            let Some(s) = self.serves.get_mut(&server) else { return };
            if let Some(p) = s.cur.take() {
                drop(p);
            }
            s.down = true;
            s.down_at = now;
            s.ping_open = None;
            let life = now.saturating_sub(ready_at);
            let lost = std::mem::take(&mut s.lost);
            if !hang && life >= 1000 {
                s.f = 0;
                s.losses = 0;
            } else if lost {
                // The link's failure, not the program's: it only makes the
                // engine wait longer before it tries again.
                s.losses += 1;
            } else {
                s.f += 1;
            }
            s.f >= 5
        };
        if at_limit {
            self.serve_failed_at_limit(server);
        } else {
            let (f, losses) = self.serves.get(&server).map(|s| (s.f, s.losses)).unwrap_or((0, 0));
            let wait = backoff(f).max(backoff(losses).min(AWAY_RETRY_MS));
            self.arm(self.now + wait, Wake::RestartDue { server });
        }
        self.finish_check(None);
    }

    /// The restart is due: spawn the new process — unless nothing but a kill
    /// grace keeps the run open, in which case it is skipped silently. It is
    /// armed only once, so whoever may still bring work counts: a live
    /// producer, the callers of a hosted file, and a start-up, which waits for
    /// every serve before any work is known.
    fn fire_restart_due(&mut self, server: usize) {
        let (failed, down) = self.serves.get(&server).map(|s| (s.failed, s.down)).unwrap_or((true, true));
        if failed || !down {
            return;
        }
        let starting = self.is_real() && !self.reporting;
        let other_open = self.works.from(self.low).any(|w| w.open())
            || self.groups.values().any(|l| !l.is_empty())
            || self.injections > 0
            || self.obs_pending > 0
            || self.live_inputs
            || self.hosting
            || starting;
        if !other_open {
            return;
        }
        let away = self.serves.get(&server).is_some_and(|s| s.away > 0);
        self.spawn_process(server, !away);
    }

    // -- Pings (3.2, CONFORMANCE 4.4) ----------------------------------------

    fn fire_ping_tick(&mut self, server: usize, gen: usize) {
        let (is_gen, ready) = self
            .serves
            .get(&server)
            .and_then(|s| s.cur.as_ref())
            .map(|p| (p.gen == gen, p.ready))
            .unwrap_or((false, false));
        if !is_gen || !ready {
            return;
        }
        // The next tick is due pingEvery after this one.
        self.arm(self.now + self.ping_every, Wake::PingTick { server, gen });
        let (busy, ping_open, silence, ping_n) = {
            let s = self.serves.get(&server).expect("server");
            (
                !s.asked_while_busy && s.cur.as_ref().map(|p| !p.slots.is_empty()).unwrap_or(true),
                s.ping_open,
                s.silence,
                s.ping_n,
            )
        };
        if busy || ping_open.is_some() {
            return;
        }
        // A tick is skipped while an earlier ping is unanswered; a ping is
        // sent only when nothing is running, or to a neuron with a `silence`.
        let n = ping_n + 1;
        let pong = {
            let s = self.serves.get_mut(&server).expect("server");
            s.ping_n = n;
            s.ping_open = Some(n);
            s.cur.as_ref().and_then(|p| p.spec.pong)
        };
        // `pong: false` scripts a neuron that never answers a ping: only the
        // deadline is armed (3.2), and it hangs the process. The real host
        // writes the line; the pong arrives as one (3.2).
        if self.is_real() {
            let gen = self.proc_of(server).map(|p| p.gen).unwrap_or(0);
            if gen > 0 {
                let line = json::write(&Obj::new().str("type", "ping").int("n", n as i64).build());
                self.l1_write(server, gen, line);
            }
        } else if let Some(pong) = pong {
            self.arm(self.now + pong, Wake::PongArrive { server, gen, n });
        }
        self.arm(self.now + silence, Wake::PongDeadline { server, gen, n });
    }

    fn fire_pong_arrive(&mut self, server: usize, gen: usize, n: u64) {
        let matches = self
            .serves
            .get(&server)
            .and_then(|s| s.cur.as_ref().map(|p| p.gen == gen && s.ping_open == Some(n)))
            .unwrap_or(false);
        if !matches {
            return;
        }
        let s = self.serves.get_mut(&server).expect("server");
        s.ping_open = None;
        s.f = 0; // a pong clears the failed count (3.2)
        if let Some(p) = s.cur.as_mut() {
            p.lines += 1; // the pong line counts
        }
    }

    /// No pong within the neuron's `silence` (its `timeout` without one) is a
    /// hang: the process is killed and restarted (3.2). With a `silence`, a
    /// message written since then says that the process is alive, and the wait
    /// begins again from that message: a ping may stand behind lines the
    /// program has not read yet. A pong deadline is not work and does not keep a finished run
    /// open.
    fn fire_pong_deadline(&mut self, server: usize, gen: usize, n: u64) {
        let ok = self
            .serves
            .get(&server)
            .and_then(|s| s.cur.as_ref().map(|p| p.gen == gen && s.ping_open == Some(n)))
            .unwrap_or(false);
        if !ok {
            return;
        }
        if let Some(s) = self.serves.get(&server).filter(|s| s.asked_while_busy) {
            let until = s.heard.map_or(0, |at| at.saturating_add(s.silence));
            if until > self.now {
                self.arm(until, Wake::PongDeadline { server, gen, n });
                return;
            }
        }
        self.process_down(server, true, true);
    }

    /// A cancelled call's slot that the neuron never freed: the process is
    /// treated as hung (3.2, SPEC 6.2 rule 6). The deadline is exact — it
    /// belongs to one call on one process, so an old generation's armed
    /// deadline for the same `re` does nothing to the restarted process
    /// (finding 7, 0014).
    fn fire_slot_deadline(&mut self, server: usize, gen: usize, re: u64) {
        let cancelled = self
            .serves
            .get(&server)
            .and_then(|s| s.cur.as_ref())
            .filter(|p| p.gen == gen)
            .and_then(|p| p.slots.iter().find(|s| s.re == re).map(|s| s.cancelled))
            .unwrap_or(false);
        if !cancelled {
            return;
        }
        self.process_down(server, true, true);
    }

    // -- Composed neurons (SPEC 2.6, 10.5) -----------------------------------

    fn start_composed(&mut self, work: usize, plan: Option<crate::net::Plan>) {
        let node = self.works[work].node;
        if let Err(why) = self.check_cost(work) {
            self.emit_fail(work, "budget", &why);
            self.mark_trace_refused(self.works[work].trace);
            self.set_done(work);
            return;
        }
        if self.is_real() {
            if let Some(peer) = self.nodes[node].peer {
                // The instance lives on a peer (0013): the call is dispatched
                // whole and its exit's reply comes back as the outcome. It gets
                // a level 0 entry with no local group, as a placed program does,
                // so a cut reaches the peer through the same term/grace path.
                self.reserve_call(work);
                let sig = self.works[work].sig;
                let payload = self.sigs[&sig].payload.as_full();
                let l0 = self.l0s.len();
                self.l0s.push(L0Proc {
                    work,
                    leader_alive: true,
                    survivor: false,
                    ignore_term: false,
                    gid: None,
                    killed: false,
                    remote: true,
                    holds: false,
                });
                self.works[work].l0 = Some(l0);
                let req = crate::peers::CallReq {
                    node: self.nodes[node].display.clone(),
                    argv: Vec::new(),
                    cwd: self.nodes[node].cwd.clone(),
                    env: Vec::new(),
                    input: json::write(&payload),
                    timeout: self.nodes[node].timeout,
                    graph: true,
                    claims: false,
                    may: None,
                    confined: self.confine.is_some(),
                };
                let post = self.host().post_handle();
                let started = match self.peers.as_mut() {
                    Some(peers) => peers.start(post, l0, peer, req),
                    None => Err("no peers table for a placed neuron".into()),
                };
                if let Err(why) = started {
                    self.commit_call(work);
                    self.emit_fail(work, "inner", &why);
                    self.l0s[l0].leader_alive = false;
                    self.set_done(work);
                    self.finish_check(None);
                    return;
                }
                // What the peer's file has started cannot be seen from here:
                // a dispatched effect call counts as one whose effect has
                // started (11.5), so it is never cut and its failures are
                // `unknown`.
                if self.nodes[node].effect {
                    self.works[work].effect_started = true;
                    self.effect_begun(work);
                }
                self.arm(self.now + self.nodes[node].timeout, Wake::CallTimeout { work });
                return;
            }
        }
        self.reserve_call(work);
        // The input is delivered to `entry` as a new inner root signal: new
        // inner trace, hops 0, the same payload, the outer input's key.
        let sig = self.works[work].sig;
        let mut given = None;
        let inner_inst = match plan {
            Some(plan) => {
                let inst = self.plant_plan(node, &plan);
                given = Some(payload_of(plan.input));
                inst
            }
            None => self.inner_inst_of[&node],
        };
        self.works[work].inner_inst = Some(inner_inst);
        let entry = self.insts[inner_inst as usize].entry.expect("entry");
        let rec = self.sigs[&sig].clone();
        let root = self.new_signal(
            node,
            vec![entry],
            given.unwrap_or_else(|| rec.payload.clone()),
            0,
            None,
            None,
            rec.replaces.clone(),
            None,
            inner_inst,
            Some(work),
        );
        self.works[work].inner_root = Some(root);
        if let Some(units) = self.composed_pool_units(node, inner_inst) {
            self.pools.insert(root, units);
        }
        // The composed call's timeout is ordinary: armed before the inside's
        // own wake-ups (CONFORMANCE 4.1), so an inner reply due at its instant
        // loses (probe p1b).
        self.arm(self.now + self.nodes[node].timeout, Wake::CallTimeout { work });
        self.deliver_signal(root);
    }

    /// The pool of one call to the composed neuron (10.5): the units of the
    /// cost, each at the lower of the cost and the inner budget; a unit the
    /// inner budget has that the cost lacks is not in the pool.
    fn composed_pool_units(&self, node: usize, inner_inst: u32) -> Option<Units> {
        let cost = self.nodes[node].cost.clone();
        let inner_budget = self.insts[inner_inst as usize].budget.clone();
        match (cost, inner_budget) {
            (Some(c), Some(b)) => Some(
                c.iter()
                    .map(|(u, amt)| {
                        let cap = b.iter().find(|(bu, _)| bu == u).map(|(_, v)| *v);
                        (u.clone(), cap.map(|cap| cap.min(*amt)).unwrap_or(*amt))
                    })
                    .collect(),
            ),
            (Some(c), None) => Some(c),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        }
    }

    /// The node is its instance's `exit` and the call belongs to a composed
    /// call that has not been replied yet.
    fn exit_owner_of(&self, work: usize) -> Option<usize> {
        let w = &self.works[work];
        let node = w.node;
        let inst = self.nodes[node].inst as usize;
        // Only work a composed call started has an owner: an injected trace
        // has none, whichever instance it runs in (a hosted file is instance
        // 0, and its callers' work is owned as any composed inside is).
        if self.insts[inst].exit != Some(node) {
            return None;
        }
        self.sigs[&w.sig].owner_call
    }

    /// The first reply of `exit` is the composed neuron's reply (2.6 step 2):
    /// the remaining inner work of the call is cancelled without reports, and
    /// the composed call commits and answers like any other.
    /// A composed call hosted by a peer answered (0013): the exit's reply is the
    /// neuron's reply (2.6 step 2); an `inner` failure is its error; a call
    /// already cut or reported takes nothing.
    fn composed_remote_done(&mut self, work: usize, out: host::L0Out) {
        if self.works[work].done || self.works[work].cut {
            // A late outcome after the cut or the timeout: the grace owns the
            // call's end (6.2 rule 6), and its report is already out.
            return;
        }
        match l0_out_of(out) {
            L0Out::Answer { payload } => self.composed_exit_replied(
                work,
                work,
                Outcome::Answer {
                    payload,
                    to: None,
                    replaces: None,
                    items_to: None,
                },
            ),
            L0Out::Quiet => self.composed_exit_replied(work, work, Outcome::Quiet),
            L0Out::Fail { msg, .. } => {
                self.emit_fail(work, "inner", &msg);
                self.commit_call(work);
                self.set_done(work);
                self.finish_check(None);
            }
            L0Out::Overlong => {
                self.emit_fail(work, "inner", "no answer: the answer was over the wire cap");
                self.commit_call(work);
                self.set_done(work);
                self.finish_check(None);
            }
        }
    }

    fn composed_exit_replied(&mut self, work: usize, cw: usize, outcome: Outcome) {
        if self.works[cw].exit_replied {
            // A later reply of exit is discarded; the slot frees like any
            // other (3.2).
            let node = self.works[work].node;
            self.commit_call(work);
            self.set_done(work);
            self.free_slot(work);
            self.drain_serve(node);
            self.finish_check(None);
            return;
        }
        self.works[cw].exit_replied = true;
        // Its own cost is committed as any call's, before the composed one's.
        if work != cw {
            self.commit_call(work);
        }
        // The work that replied is over, not cut: it is done before the rest
        // of the call's inside is cancelled.
        self.set_done(work);
        // A started effect inside is marked, not cut: it runs to its own end
        // and keeps the trace open (11.5).
        self.composed_cancel_inner(cw, false);
        let node = self.works[work].node;
        self.free_slot(work);
        // A hosted file is the worker's own outer network: its `exit`'s reply
        // is an event of the worker's stream like any other reply there. In
        // every other instance the inside is sealed and nothing is made.
        let sig = self.works[work].sig;
        if self.hosting && work != cw && self.sigs[&sig].inst == 0 {
            match &outcome {
                Outcome::Answer { payload, .. } => {
                    let reply = self.reply_signal(work, sig);
                    self.emit(0, self.sig_event(reply, "answer").set("payload", payload.shaped()).build());
                    // Like every reply of the outer network, it deposits (4.5).
                    self.ground_deposit(0, node, reply, payload);
                }
                Outcome::Quiet => {
                    let reply = self.reply_signal(work, sig);
                    self.emit(0, self.sig_event(reply, "quiet").build());
                }
                Outcome::Fail { .. } => {}
            }
        }
        // The next queued call starts after the reply is reported.
        self.drain_serve(node);
        match outcome {
            Outcome::Fail { code, msg } => {
                // An inner failure: the composed call's error comes when the
                // inside has nothing left for the call. The exit's own
                // wording rides with the worker's diagnostic (the wire says
                // the boundary's fixed `inner`; sealing holds).
                let _ = code;
                if self.hosting {
                    self.inner_why.entry(cw).or_insert(msg);
                }
                self.works[cw].fail_inner = true;
            }
            Outcome::Quiet => self.call_replied(cw, Outcome::Quiet),
            Outcome::Answer { payload, replaces, .. } => {
                // An inner `to` or `itemsTo` routed inside: the composed
                // neuron's own answer goes along its own links (2.6).
                self.call_replied(
                    cw,
                    Outcome::Answer {
                        payload,
                        to: None,
                        replaces,
                        items_to: None,
                    },
                );
            }
        }
    }

    fn composed_cancel_inner(&mut self, work: usize, force: bool) {
        let Some(root) = self.works[work].inner_root else { return };
        let doomed: Vec<usize> = self
            .works
            .iter()
            .enumerate()
            .filter(|(_, w)| w.trace == root && w.open())
            .map(|(ix, _)| ix)
            .collect();
        for w in doomed {
            // Each open item goes through the same cut an outer staleness cut
            // gives it (5.4): the level 0 process signalled, the serve slot
            // cancelled until its neuron answers or the slot deadline passes,
            // the human withdrawn, the http socket shut down. The inside's
            // reports are sealed (2.6: cancelled without reports — `emit`
            // drops every inner event), and each work stays open until its
            // process or slot actually finishes (6.2 rule 6). A composed call
            // in the inside cascades to its own inside too (2.6 step 4) by
            // the same path (finding 2, 0014). A started effect call is
            // marked and left to run, unless the cut is a timeout's (11.5).
            self.cut_work_how(w, force);
        }
    }

    /// After each wake-up: does some composed call now have an inside with
    /// nothing running, queued or held and no reply from `exit`? (2.6 step 3)
    fn wake_composed_calls(&mut self) {
        loop {
            let works = &self.works;
            self.composed_works.retain(|&ix| works[ix].open());
            let calls: Vec<usize> = self
                .composed_works
                .iter()
                .copied()
                .filter(|&ix| !self.works[ix].exit_replied)
                .collect();
            let mut settled = false;
            for cw in calls {
                let Some(root) = self.works[cw].inner_root else { continue };
                // Its trace's count of open works, kept by `set_done`, says
                // what a walk over every work would.
                let inner_open =
                    self.open_works.contains_key(&root) || self.groups.iter().any(|((_, t), list)| *t == root && !list.is_empty());
                if inner_open {
                    continue;
                }
                self.works[cw].exit_replied = true;
                if self.works[cw].fail_inner {
                    self.call_replied(
                        cw,
                        Outcome::Fail {
                            code: "inner",
                            msg: "no answer: an inner neuron failed".to_string(),
                        },
                    );
                } else {
                    self.call_replied(cw, Outcome::Quiet);
                }
                // A nested boundary may have been the only open work of the
                // next one. Scan again without reversing unrelated calls.
                settled = true;
            }
            if !settled {
                break;
            }
        }
    }
}
// ---------------------------------------------------------------------------
// One call to a hosted graph (finding 3, 0014)
// ---------------------------------------------------------------------------

impl Engine {
    /// A plant-time refusal (a file this route cannot host), for a caller
    /// that drives many calls against one engine: the refusal is about the
    /// instance, so it repeats for every call.
    pub fn refusal(&self) -> Option<&str> {
        self.refused.as_deref()
    }

    /// What reaches a hosted file from outside, for the life of the worker
    /// (finding 3 of 0014; decision 0020, S4c). The file was planted once as
    /// this engine's outer network (`plant_hosted`), and this is the run's
    /// loop fed from outside, on the one step the run takes.
    ///
    /// A call is 2.6's composed call through the caller's node: a signal
    /// there starts it, `start_composed` delivers the payload at the file's
    /// `entry` as a new root (new trace, hops 0, its own pool, step 1), the
    /// first reply of `exit` is the answer and the rest of that call's work
    /// is cut (step 2), an inside with nothing left is quiet, or `inner`
    /// after a failure (step 3), and the call's timeout cuts it like any
    /// call's (step 4). Calls overlap as traces do in a run, each a root of
    /// its own. An injection is a live producer's (SPEC 4.1): a root signal
    /// at a source of the file, when it is taken.
    ///
    /// The serve programs start with the first thing that arrives, and their
    /// state is the instance's. Whoever sends on `reqs`, or whose `cancelled`
    /// has changed, posts a `Ev::Nudge` so a waiting loop looks. The loop
    /// ends when every sender is gone and no call is open.
    ///
    /// Each call has the worker's backstop (`backstop_ms` past its own
    /// timeout): a call the engine failed to settle by then is cut and
    /// answered as timed out, whatever the others are doing.
    pub fn serve_calls(&mut self, reqs: &std::sync::mpsc::Receiver<HostedReq>, backstop_ms: u64) {
        self.hosting = true;
        // A refusal is about the instance, so it repeats for every call.
        let refused: Option<String> = match self.caller {
            None => Some("the graph the worker hosts was not planted to be called".to_string()),
            Some(_) => self.refusal().map(|s| s.to_string()),
        };
        let mut door = HostedDoor {
            reqs,
            backstop_ms,
            node: self.caller.unwrap_or(0),
            refused,
            started: false,
            open: Vec::new(),
        };
        self.drive(&mut door);
    }

    /// What a hosted call that is done answers its caller. The boundary's
    /// reply was kept as it was made (an answer or a quiet); a failure is
    /// read off the record: an inner failure with its cause for the worker's
    /// stderr, or the call's own timeout.
    fn hosted_outcome(&mut self, work: usize) -> GraphOut {
        if let Some(Some(out)) = self.hosted_out.remove(&work) {
            return out;
        }
        if self.works[work].fail_inner {
            return GraphOut::Failed(self.inner_why.remove(&work));
        }
        if self.works[work].reported {
            return GraphOut::TimedOut;
        }
        GraphOut::Quiet
    }
}

/// What differs between the loops of a run and of a hosted file (`drive`).
trait Door {
    /// Take what has arrived from outside and settle what it is owed. False
    /// when the door is shut for good with nothing of its own still open.
    fn take(&mut self, eng: &mut Engine) -> bool;
    /// The deadline that caps the next wait.
    fn deadline(&self, eng: &Engine) -> Option<u64>;
    /// Whether the loop ends when the engine has nothing left (6.2 rule 6).
    fn ends_when_over(&self) -> bool;
}

/// A run: nothing arrives through a door (a file's injections are on the
/// heap before the loop starts, a live producer's arrive on the host's
/// queue), the deadline is the caller's, and the run ends when nothing is
/// left.
struct RunDoor;

impl Door for RunDoor {
    fn take(&mut self, _eng: &mut Engine) -> bool {
        true
    }
    fn deadline(&self, eng: &Engine) -> Option<u64> {
        eng.deadline
    }
    fn ends_when_over(&self) -> bool {
        true
    }
}

/// A hosted file: calls and injections arrive from its connections, each
/// open call has a backstop, and the loop does not end while a sender lives.
struct HostedDoor<'a> {
    /// Borrowed: what is still queued outlives this engine, for one planted
    /// again after a panic (`peer --replant`, #88).
    reqs: &'a std::sync::mpsc::Receiver<HostedReq>,
    backstop_ms: u64,
    /// The caller's node (`plant_hosted`).
    node: usize,
    refused: Option<String>,
    /// The serve programs start with the first thing that arrives.
    started: bool,
    open: Vec<OpenCall>,
}

impl Door for HostedDoor<'_> {
    fn take(&mut self, eng: &mut Engine) -> bool {
        use std::sync::mpsc::TryRecvError;
        let node = self.node;
        loop {
            // What has arrived. With nothing to step for (no program is up
            // yet, or the instance refuses), the loop waits for a request.
            loop {
                let idle = self.open.is_empty() && (!self.started || self.refused.is_some());
                let req = if idle {
                    match self.reqs.recv() {
                        Ok(req) => req,
                        Err(_) => return false,
                    }
                } else {
                    match self.reqs.try_recv() {
                        Ok(req) => req,
                        Err(TryRecvError::Empty) => break,
                        Err(TryRecvError::Disconnected) if self.open.is_empty() => return false,
                        Err(TryRecvError::Disconnected) => break,
                    }
                };
                let refuse = |req: HostedReq, why: &str| match req {
                    HostedReq::Call(call) => {
                        let _ = call.reply.send(GraphOut::Failed(Some(why.to_string())));
                    }
                    HostedReq::Inject(_) => {
                        use std::io::Write as _;
                        let _ = writeln!(std::io::stderr(), "refused an injection: {}", why);
                    }
                };
                if let Some(why) = &self.refused {
                    refuse(req, why);
                    continue;
                }
                // The clock of whatever arrived starts now, however long the
                // instance sat with nothing to do.
                eng.now = eng.now.max(host::clock_ms());
                let due = match &req {
                    HostedReq::Call(call) => Some(eng.now.saturating_add(call.timeout_ms).saturating_add(self.backstop_ms)),
                    HostedReq::Inject(_) => None,
                };
                if !self.started {
                    // A first call's budget covers the start waits of the
                    // serve programs too (finding 5, 0014); an injection has
                    // no budget of time, and each program's own start
                    // deadline is the limit.
                    eng.deadline = due;
                    match eng.start_serves() {
                        Err(why) => {
                            eng.stop_after_refusal();
                            let why = format!("the graph refused the run: {}", why);
                            refuse(req, &why);
                            self.refused = Some(why);
                            continue;
                        }
                        Ok(()) => self.started = true,
                    }
                }
                let call = match req {
                    HostedReq::Inject(inp) => {
                        eng.live_inject(*inp);
                        continue;
                    }
                    HostedReq::Call(call) => call,
                };
                // A panic where no input reaches one, for the tests of what a
                // worker does after its engine panics (#88).
                #[cfg(test)]
                if call.payload.as_str() == Some(crate::peers::PANIC_FOR_A_TEST) {
                    panic!("planted by a test (#88)");
                }
                if eng.insts[0].entry.is_none() || eng.insts[0].exit.is_none() {
                    let why = "the file has no `entry` and `exit`, so it is fed at its sources and cannot be called";
                    let _ = call.reply.send(GraphOut::Failed(Some(why.to_string())));
                    continue;
                }
                let sig = eng.new_signal(
                    node,
                    vec![node],
                    payload_of(call.payload),
                    0,
                    None,
                    None,
                    None,
                    None,
                    eng.nodes[node].inst,
                    None,
                );
                let work = eng.make_call(node, sig, WSt::Running);
                // The call's timeout is the caller's to report (6.2): this
                // side's own count of it would reach the caller as an inner
                // failure, now and then ahead of it. The caller's cancel ends
                // the call here, or the backstop when none comes.
                eng.nodes[node].timeout = call.timeout_ms.saturating_add(self.backstop_ms);
                // The caller's side of the call is a trace of its own that no
                // `finished` announces: it is forgotten once it and the work
                // it started are done, whichever way the call ends.
                eng.forget_later.push(eng.works[work].trace);
                eng.hosted_out.insert(work, None);
                eng.start_new_call(work);
                // The work the call started is a trace of the file's, and
                // the worker's own stream says when it finished (7.2).
                if let Some(root) = eng.works[work].inner_root {
                    eng.add_trace(root);
                }
                self.open.push(OpenCall {
                    work,
                    due: due.unwrap_or(u64::MAX),
                    cancelled: call.cancelled,
                    reply: call.reply,
                });
            }
            // Close what is over: done of itself, cancelled on the wire (the
            // cut a staleness cut would give it, 5.4), or past the backstop.
            let mut i = 0;
            while i < self.open.len() {
                let work = self.open[i].work;
                let out = if eng.works[work].done {
                    Some(eng.hosted_outcome(work))
                } else if (self.open[i].cancelled)() {
                    eng.cut_work(work);
                    Some(GraphOut::Cancelled)
                } else if eng.now >= self.open[i].due {
                    eng.cut_work(work);
                    Some(GraphOut::TimedOut)
                } else {
                    None
                };
                match out {
                    Some(out) => {
                        eng.hosted_out.remove(&work);
                        eng.inner_why.remove(&work);
                        let call = self.open.swap_remove(i);
                        let _ = call.reply.send(out);
                        // A call that ended by its cut left its trace with
                        // nothing open: say so, as any work ending does.
                        eng.finish_check(None);
                    }
                    None => i += 1,
                }
            }
            // An instance that refuses has nothing to step for: it waits
            // for the next request and refuses that too.
            if self.refused.is_none() {
                return true;
            }
        }
    }

    /// The nearest backstop of an open call; with none open the loop waits
    /// for the host: a nudge, a trace an injection started, or a serve
    /// program's own business (a ping, a restart).
    fn deadline(&self, _eng: &Engine) -> Option<u64> {
        self.open.iter().map(|c| c.due).min()
    }

    fn ends_when_over(&self) -> bool {
        false
    }
}

/// What a connection hands a hosted graph's loop (`Engine::serve_calls`).
pub enum HostedReq {
    /// A call into the file's `entry`, answered once.
    Call(HostedCall),
    /// An injection at one of the file's sources (SPEC 4.1): no reply.
    Inject(Box<Input>),
}

/// One call to a hosted graph.
pub struct HostedCall {
    pub payload: Value,
    /// The caller's timeout for the call, in ms.
    pub timeout_ms: u64,
    /// The wire's word, polled each step: true once this call's cancel is in
    /// or its connection is gone.
    pub cancelled: Box<dyn Fn() -> bool + Send>,
    /// Where the call's one outcome goes.
    pub reply: std::sync::mpsc::Sender<GraphOut>,
}

struct OpenCall {
    work: usize,
    /// The worker's backstop for this call, on the host's clock.
    due: u64,
    cancelled: Box<dyn Fn() -> bool + Send>,
    reply: std::sync::mpsc::Sender<GraphOut>,
}
// ---------------------------------------------------------------------------
// Remaining glue: the input value of a call, staleness registration, and the
// composed exit hook
// ---------------------------------------------------------------------------

impl Engine {
    /// The input value a program sees for a call (SPEC 3.1): the bare payload,
    /// or `{"payload", "inputs"}` for a threshold above 1. For a threshold call
    /// the group's inputs travel in arrival order.
    fn input_value_of(&self, work: usize) -> Value {
        let w = &self.works[work];
        if self.nodes[w.node].gather && !w.inputs.is_empty() {
            // A gathered call (5.5): the threshold envelope, and who sent each.
            let inputs: Vec<Value> = w
                .inputs
                .iter()
                .map(|h| self.sigs[&self.works[*h].sig].payload.as_json_raw())
                .collect();
            let from: Vec<Value> = w
                .inputs
                .iter()
                .map(|h| Value::Str(self.nodes[self.sigs[&self.works[*h].sig].from].display.clone()))
                .collect();
            let crossing = self.works[*w.inputs.last().expect("crossing")].sig;
            return Value::Obj(vec![
                ("payload".into(), self.sigs[&crossing].payload.as_json_raw()),
                ("inputs".into(), Value::Arr(inputs)),
                ("from".into(), Value::Arr(from)),
            ]);
        }
        if self.nodes[w.node].threshold > 1 {
            let crossing = if w.inputs.is_empty() {
                w.sig
            } else {
                self.works[*w.inputs.last().expect("crossing")].sig
            };
            let inputs: Vec<Value> = if w.inputs.is_empty() {
                vec![self.sigs[&w.sig].payload.as_json_raw()]
            } else {
                w.inputs
                    .iter()
                    .map(|h| self.sigs[&self.works[*h].sig].payload.as_json_raw())
                    .collect()
            };
            let payload = self.sigs[&crossing].payload.as_json_raw();
            return Value::Obj(vec![("payload".into(), payload), ("inputs".into(), Value::Arr(inputs))]);
        }
        self.sigs[&w.sig].payload.as_json_raw()
    }

    /// The first unused entry whose `when` deeply equals the input value
    /// (CONFORMANCE 5.1); a call no entry matches is a harness failure.
    fn match_call_entry(&mut self, prog: &str, work: usize, person: bool) -> CallEntry {
        let value = self.input_value_of(work);
        if self.programs.is_some() {
            // The page host (decision 0033): the program says now what the
            // script would have said. For a serve, the neuron called (a copy
            // of a counted entry is its own), not the process's first entry.
            let who = self.nodes[self.works[work].node].prog.clone();
            let t = self.now_t();
            let v = self.programs.as_mut().expect("checked").call(&who, &value, t);
            match crate::fixture::call_entry_of(v) {
                Ok(entry) => return entry,
                Err((why, v)) => self.harness_failure(format!(
                    "the program of '{}' answered a call with {}: {}",
                    who,
                    crate::json::write(&v),
                    why
                )),
            }
        }
        // What the call's signal line says of a shared process (CONFORMANCE 5.1).
        let node = &self.nodes[self.works[work].node];
        let who = node.share.as_ref().map(|_| node.display.clone());
        let args = node.share.clone();
        let program = if person { self.person.get(prog) } else { self.script.get(prog) };
        let Some(program) = program else {
            let who = if person { "person" } else { "program" };
            self.harness_failure(format!("the script has no {} for '{}'", who, prog));
        };
        let calls = program.calls.clone();
        let key = prog.to_string();
        let count = calls.len();
        let uses = self.used.entry(key).or_insert_with(|| vec![0; count]);
        let picked = calls
            .iter()
            .enumerate()
            .find(|(i, e)| {
                uses[*i] == 0
                    && (e.when.is_none() || e.when.as_ref().unwrap().deep_eq(&value))
                    && e.as_name.as_ref().is_none_or(|a| Some(a) == who.as_ref())
                    && e.args.as_ref().is_none_or(|a| Some(a) == args.as_ref())
            })
            .map(|(i, _)| i);
        let Some(i) = picked else {
            self.harness_failure(format!(
                "no {} script entry matches the call of '{}' (input {})",
                if person { "person" } else { "call" },
                prog,
                crate::json::write(&value)
            ));
        };
        uses[i] = 1;
        calls[i].clone()
    }
}

#[cfg(test)]
mod ties {
    use super::*;

    /// A real engine with one call each of `a` (timeout 300 ms) and `b`
    /// (5000 ms), programs that outlast the test.
    struct Calls {
        eng: Engine,
        dir: PathBuf,
        /// The instants of `a`'s timeout, and of a second input that replaces
        /// the first.
        timeout: u64,
        replaced: u64,
    }

    impl Drop for Calls {
        fn drop(&mut self) {
            self.eng.kill_leftovers();
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    impl Calls {
        fn new(tag: &str, replaced: u64) -> Calls {
            let dir = std::env::temp_dir().join(format!("neuron-tie-{}-{}", tag, std::process::id()));
            std::fs::create_dir_all(&dir).expect("temp dir");
            let path = dir.join("network.json");
            let text = r#"{"version": 0, "name": "tie",
  "neurons": [
    {"id": "src", "source": true},
    {"id": "a", "run": ["/bin/sleep", "30"], "timeout": 300},
    {"id": "b", "run": ["/bin/sleep", "30"], "timeout": 5000}
  ],
  "links": [{"from": "src", "to": "a"}, {"from": "src", "to": "b"}]}"#;
            std::fs::write(&path, text).expect("the network");
            let (outer, files) = crate::runner::load_network_tree(&path).expect("the network loads");
            let input = |at| Input {
                at,
                source: "src".into(),
                payload: Value::Int(1),
                replaces: Some("k".into()),
                budget: None,
            };
            let mut eng = Engine::new_real(vec![input(0), input(replaced)], 10_000);
            eng.plant(&outer, &files, Some(&dir)).expect("the network is planted");
            assert!(eng.start_serves_err().is_none());
            let zero = eng.t_zero;
            for (i, at) in [0, replaced].into_iter().enumerate() {
                eng.heap.push(Reverse((zero + at, i as u64, Wake::Inject(i))));
                eng.injections += 1;
            }
            eng.real_step();
            let timeout = eng
                .heap
                .iter()
                .find_map(|Reverse((t, _, w))| matches!(w, Wake::CallTimeout { work: 0 }).then_some(*t))
                .expect("the call's timeout is armed");
            Calls {
                eng,
                dir,
                timeout,
                replaced: zero + replaced,
            }
        }

        /// Gives the first call's entry the id of a group that the engine did
        /// not start, as if it had been reused: that group outlives `end`,
        /// which must still stop the second call's.
        fn a_stranger_survives(tag: &str, end: fn(&mut Engine)) {
            use std::os::unix::process::CommandExt;
            let mut calls = Calls::new(tag, 9_000);
            let mut stranger = std::process::Command::new("/bin/sleep")
                .arg("30")
                .process_group(0)
                .spawn()
                .expect("sleep starts");
            let [a, b] = [0, 1].map(|l0| calls.eng.l0s[l0].gid.expect("a group"));
            calls.eng.l0s[0].gid = Some(stranger.id() as i32);
            end(&mut calls.eng);
            let survived = stranger.try_wait().expect("its state").is_none();
            let _ = stranger.kill();
            let _ = stranger.wait();
            host::kill_group(a);
            assert!(survived, "a group the engine did not start was signalled");
            assert!(!host::has_member(b), "the engine's own group is still there");
        }

        /// The outcome of a call as the host would queue it, read at `t`.
        fn answer_at(&self, work: usize, t: u64) {
            let l0 = self.eng.works[work].l0.expect("the call runs");
            let out = host::L0Out::Answer(Value::Int(work as i64));
            self.eng.real.as_ref().expect("the real host").push_at(
                t,
                host::Ev::L0Done {
                    l0,
                    out,
                    started: true,
                    used: None,
                },
            );
        }

        /// The events of the next step that has any, the notes left out: each
        /// one's type and its neuron (an answer's is the one it is `from`).
        fn step(&mut self) -> Vec<(String, String)> {
            loop {
                let before = self.eng.events.len();
                self.eng.real_step();
                let word = |e: &Value, k: &str| e.get(k).and_then(Value::as_str).map(String::from);
                let events: Vec<_> = self.eng.events[before..]
                    .iter()
                    .map(|e| (word(e, "type"), word(e, "neuron").or(word(e, "from"))))
                    .map(|(t, n)| (t.unwrap_or_default(), n.unwrap_or_default()))
                    .filter(|(t, _)| t != "note")
                    .collect();
                if !events.is_empty() {
                    return events;
                }
            }
        }
    }

    fn seen(t: &str, neuron: &str) -> (String, String) {
        (t.to_string(), neuron.to_string())
    }

    /// Junk from a `serve` process with two calls running is a note, not a
    /// failure (3.2), so it does not end the wait of either: read at the
    /// first call's timeout, it goes after that timeout's error (#73). With
    /// one call running it fails that call, and goes first.
    #[test]
    fn junk_goes_before_a_timeout_only_when_it_fails_that_call() {
        for (calls, junk_first) in [(2, false), (1, true)] {
            let dir = std::env::temp_dir().join(format!("neuron-tie-junk{calls}-{}", std::process::id()));
            std::fs::create_dir_all(&dir).expect("temp dir");
            let path = dir.join("network.json");
            // A serve program that is ready for two calls and answers none.
            let program = r#"read hello; echo '{"type":"ready","v":1,"maxInflight":2}'; exec cat >/dev/null"#;
            let text = format!(
                r#"{{"version": 0, "name": "tie",
  "neurons": [{{"id": "src", "source": true}}, {{"id": "a", "serve": ["/bin/sh", "-c", {}], "timeout": 300}}],
  "links": [{{"from": "src", "to": "a"}}]}}"#,
                json::write(&Value::Str(program.into()))
            );
            std::fs::write(&path, text).expect("the network");
            let (outer, files) = crate::runner::load_network_tree(&path).expect("the network loads");
            let input = |at| Input {
                at,
                source: "src".into(),
                payload: Value::Int(1),
                replaces: None,
                budget: None,
            };
            let ats: Vec<u64> = [0, 50].into_iter().take(calls).collect();
            let mut eng = Engine::new_real(ats.iter().map(|&at| input(at)).collect(), 60_000);
            eng.plant(&outer, &files, Some(&dir)).expect("the network is planted");
            assert!(eng.start_serves_err().is_none());
            let zero = eng.t_zero;
            for (i, at) in ats.iter().enumerate() {
                eng.heap.push(Reverse((zero + at, i as u64, Wake::Inject(i))));
                eng.injections += 1;
            }
            // Until every call holds a slot of the process.
            let server = eng.srv(eng.nodes.iter().position(|n| n.display == "a").expect("a"));
            let deadline = std::time::Instant::now() + Duration::from_secs(20);
            while eng.serves[&server].cur.as_ref().map_or(0, |p| p.slots.len()) < calls {
                assert!(std::time::Instant::now() < deadline, "the calls did not start");
                eng.real_step();
            }
            let gen = eng.serves[&server].cur.as_ref().expect("up").gen;
            let timeout = eng
                .heap
                .iter()
                .find_map(|Reverse((t, _, w))| matches!(w, Wake::CallTimeout { work: 0 }).then_some(*t))
                .expect("the first call's timeout is armed");
            eng.real.as_ref().expect("the real host").push_at(
                timeout,
                host::Ev::L1Line {
                    server,
                    gen,
                    line: Line::Text("not json".into()),
                },
            );
            let before = eng.events.len();
            while eng.events[before..]
                .iter()
                .filter(|e| e.get("code").is_some() || e.get("what").and_then(Value::as_str) == Some("junk"))
                .count()
                < 2
            {
                assert!(
                    std::time::Instant::now() < deadline,
                    "no junk note and error: {:?}",
                    &eng.events[before..]
                );
                eng.real_step();
            }
            let order: Vec<String> = eng.events[before..]
                .iter()
                .filter_map(
                    |e| match (e.get("code").and_then(Value::as_str), e.get("what").and_then(Value::as_str)) {
                        (Some(code), _) => Some(code.to_string()),
                        (None, Some("junk")) => Some("junk note".to_string()),
                        _ => None,
                    },
                )
                .collect();
            eng.kill_leftovers();
            let _ = std::fs::remove_dir_all(&dir);
            let want: &[&str] = if junk_first {
                &["junk note", "junk"]
            } else {
                &["timeout", "junk note"]
            };
            assert_eq!(&order[..2], want, "{calls} calls: {order:?}");
        }
    }

    /// A call's id may be another program's by the time the run ends (#83).
    #[test]
    fn the_end_of_a_run_leaves_a_reused_id_alone() {
        Calls::a_stranger_survives("stranger-end", Engine::end_run_quietly);
    }

    /// A panic in the middle of a run ends the run's programs, whoever catches
    /// it (#85).
    #[test]
    fn a_panic_ends_the_programs_of_the_run() {
        let mut calls = Calls::new("panic", 9_000);
        let mut eng = std::mem::replace(&mut calls.eng, Engine::new_real(Vec::new(), 10_000));
        let gids = [0, 1].map(|l0| eng.l0s[l0].gid.expect("a group"));
        let alive = gids.map(host::group_alive);
        let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            eng.harness_failure("expected by this test".into());
        }));
        let left = gids.map(host::has_member);
        gids.into_iter().for_each(host::kill_group);
        assert!(run.is_err());
        assert_eq!((alive, left), ([true, true], [false, false]));
    }

    #[test]
    fn leftovers_are_killed_but_not_a_reused_id() {
        Calls::a_stranger_survives("stranger-left", Engine::kill_leftovers);
    }

    /// SPEC 6.2 rule 7: a call times out only if it is strictly longer than
    /// its `timeout`.
    #[test]
    fn an_outcome_read_at_its_timeout_goes_first() {
        let mut calls = Calls::new("timeout", 60_000);
        calls.answer_at(0, calls.timeout);
        assert_eq!(calls.step()[0], seen("answer", "a"));
    }

    #[test]
    fn an_outcome_read_after_its_timeout_is_too_late() {
        let mut calls = Calls::new("late", 60_000);
        calls.answer_at(0, calls.timeout + 1);
        assert_eq!(calls.step(), [seen("error", "a")]);
    }

    /// Rule 1: a timeout yields to its own call's outcome and to no other.
    #[test]
    fn another_calls_outcome_goes_after_the_timeout() {
        let mut calls = Calls::new("other", 60_000);
        calls.answer_at(1, calls.timeout);
        assert_eq!(calls.step(), [seen("error", "a")]);
        assert_eq!(calls.step()[0], seen("answer", "b"));
    }

    /// And its own goes first from behind another's.
    #[test]
    fn an_outcome_at_its_timeout_goes_before_one_read_earlier_in_the_instant() {
        let mut calls = Calls::new("behind", 60_000);
        calls.answer_at(1, calls.timeout);
        calls.answer_at(0, calls.timeout);
        assert_eq!(calls.step()[0], seen("answer", "a"));
        assert_eq!(calls.step()[0], seen("answer", "b"));
    }

    /// CONFORMANCE 4.1, SPEC 6.2 rule 5: an injection was set before the run,
    /// so it goes first, and the call it replaces ends as its input goes stale.
    #[test]
    fn an_injection_goes_before_an_outcome_read_at_its_instant() {
        let mut calls = Calls::new("inject", 200);
        calls.answer_at(0, calls.replaced);
        let stale = calls.step();
        assert!(stale.contains(&seen("drop", "a")), "{stale:?}");
        assert!(calls.step().iter().all(|(t, _)| t != "answer"));
    }

    /// What happens inside a composed call at its timeout's instant is too
    /// late (probe p1b), in this engine or on a peer.
    #[test]
    fn a_placed_graphs_timeout_yields_to_nothing() {
        let mut calls = Calls::new("composed", 60_000);
        assert!(calls.eng.awaits(Wake::CallTimeout { work: 0 }));
        calls.eng.works[0].kind = WKind::Composed;
        assert!(!calls.eng.awaits(Wake::CallTimeout { work: 0 }));
        calls.eng.works[0].kind = WKind::Run;
    }
}
