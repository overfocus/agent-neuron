// The peers of decision 0013, P0, tested end to end: one loopback peer runs a
// `run` neuron the driver's engine would otherwise have run itself, and the run
// is the same run — the same answers on stdout and the same events, wall-clock
// stamps aside. The wire's refusals are tested where they happen: the placement
// at the plant, the token at the handshake, an unreachable peer at the call.
use rust_engine::json::{self, Obj, Value};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

const TOKEN: &str = "0123456789abcdef0123456789abcdef";

const NET: &str = r#"{
  "version": 0,
  "name": "peer-test",
  "neurons": [
    {"id": "src", "description": "in", "source": true},
    {"id": "worker", "description": "echo", "run": ["/bin/cat"]}
  ],
  "links": [{"from": "src", "to": "worker"}]
}
"#;

const NET_ENV: &str = r#"{
  "version": 0,
  "name": "peer-env",
  "neurons": [
    {"id": "src", "description": "in", "source": true},
    {"id": "worker", "description": "where and with what", "run": ["/bin/sh", "-c", "printf '{\"x\":\"%s\",\"d\":\"%s\"}' \"$PEER_X\" \"$PWD\""], "env": ["PEER_X"]}
  ],
  "links": [{"from": "src", "to": "worker"}]
}
"#;

const INPUTS: &str = "{\"at\": 0, \"source\": \"src\", \"payload\": {\"n\": 1}}\n";

/// A graph a peer hosts as one neuron (decision 0013): composed-shaped — an
/// `entry` to inject at, an `exit` that answers, no source (2.6).
const INNER: &str = r#"{
  "version": 0,
  "name": "inner",
  "neurons": [
    {"id": "entry", "description": "in", "run": ["/bin/cat"]},
    {"id": "exit", "description": "tag", "run": ["/bin/sh", "-c", "read line; printf '{\"tagged\":%s}' \"$line\""]}
  ],
  "links": [{"from": "entry", "to": "exit"}],
  "entry": "entry",
  "exit": "exit"
}
"#;

const INNER_FAIL: &str = r#"{
  "version": 0,
  "name": "inner-fail",
  "neurons": [
    {"id": "entry", "description": "in", "run": ["/bin/cat"]},
    {"id": "exit", "description": "fails", "run": ["/bin/sh", "-c", "exit 3"]}
  ],
  "links": [{"from": "entry", "to": "exit"}],
  "entry": "entry",
  "exit": "exit"
}
"#;

/// The graph that is itself spread over peers: `worker` lives elsewhere, and
/// from outside the whole thing is one neuron.
const INNER_P2P: &str = r#"{
  "version": 0,
  "name": "inner-p2p",
  "neurons": [
    {"id": "worker", "description": "tag", "run": ["/bin/sh", "-c", "read line; printf '{\"a\":%s}' \"$line\""]},
    {"id": "finish", "description": "wrap", "run": ["/bin/sh", "-c", "read line; printf '{\"wrapped\":%s}' \"$line\""]}
  ],
  "links": [{"from": "worker", "to": "finish"}],
  "entry": "worker",
  "exit": "finish"
}
"#;

/// P2: a placed graph places a graph of its own. `review` runs on one engine,
/// and inside it `audit` — a whole network — runs on another.
const NEST_AUDIT: &str = r#"{
  "version": 0,
  "name": "audit",
  "neurons": [
    {"id": "stamp", "description": "in", "run": ["/bin/sh", "-c", "read line; printf '{\"audited\":%s}' \"$line\""]},
    {"id": "sign", "description": "out", "run": ["/bin/sh", "-c", "read line; printf '{\"signed\":%s}' \"$line\""]}
  ],
  "links": [{"from": "stamp", "to": "sign"}],
  "entry": "stamp",
  "exit": "sign"
}
"#;

const NEST_REVIEW: &str = r#"{
  "version": 0,
  "name": "review",
  "neurons": [
    {"id": "wrap", "description": "tags", "run": ["/bin/sh", "-c", "read line; printf '{\"wrapped\":%s}' \"$line\""]},
    {"id": "audit", "description": "a whole network, run elsewhere", "network": "audit.network.json"}
  ],
  "links": [{"from": "wrap", "to": "audit"}],
  "entry": "wrap",
  "exit": "audit"
}
"#;

const NEST_OUTER: &str = r#"{
  "version": 0,
  "name": "nest-outer",
  "neurons": [
    {"id": "src", "description": "in", "source": true},
    {"id": "review", "description": "a graph on one engine", "network": "review.network.json", "timeout": 20000}
  ],
  "links": [{"from": "src", "to": "review"}]
}
"#;

/// The outer network: one node, a whole network.
const OUTER: &str = r#"{
  "version": 0,
  "name": "outer",
  "neurons": [
    {"id": "src", "description": "in", "source": true},
    {"id": "graph", "description": "a whole network", "network": "inner.network.json", "timeout": 10000}
  ],
  "links": [{"from": "src", "to": "graph"}]
}
"#;

struct Temp {
    dir: PathBuf,
}

impl Temp {
    fn new(tag: &str) -> Temp {
        let dir = std::env::temp_dir().join(format!(
            "neuron-peer-{}-{}-{}",
            tag,
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        Temp { dir }
    }
    fn write(&self, name: &str, contents: &str) -> PathBuf {
        let p = self.dir.join(name);
        std::fs::write(&p, contents).expect("write file");
        p
    }
    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn engine() -> &'static str {
    env!("CARGO_BIN_EXE_neuron-engine")
}

/// A port nothing listens on: bound once, then given up (the tests run one at a
/// time: `RUST_TEST_THREADS = 1`).
fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
    let port = listener.local_addr().expect("a port").port();
    drop(listener);
    port
}

/// A peer process, readied: the worker's listening line is the ready signal.
/// The stderr pipe is kept open for the peer's life: its diagnostics go there,
/// and a closed reader would make the next log line fail.
struct Worker {
    child: Child,
    _stderr: BufReader<std::process::ChildStderr>,
    _home: Option<Temp>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Worker {
    /// The next line the peer wrote on its stderr.
    fn stderr_line(&mut self) -> String {
        let mut line = String::new();
        self._stderr.read_line(&mut line).expect("the peer's stderr");
        line
    }

    /// End the peer now (a machine that died mid-call).
    fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn start_worker(port: u16, token: &str, name: &str, env: &[(&str, &str)], extra: &[&str]) -> Worker {
    let home = Temp::new("worker");
    let mut worker = start_worker_in(&home.dir, port, token, name, env, extra);
    worker._home = Some(home);
    worker
}

/// A worker started in this directory. (What it starts runs there, and may
/// write there: `start_worker` gives each worker an empty one.)
fn start_worker_in(dir: &Path, port: u16, token: &str, name: &str, env: &[(&str, &str)], extra: &[&str]) -> Worker {
    let mut cmd = Command::new(engine());
    cmd.current_dir(dir);
    cmd.arg("peer")
        .arg("--listen")
        .arg(format!("127.0.0.1:{}", port))
        .arg("--token")
        .arg(token)
        .arg("--name")
        .arg(name)
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    for a in extra {
        cmd.arg(a);
    }
    for (k, v) in env {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn().expect("the peer starts");
    let stderr = child.stderr.take().expect("piped stderr");
    let mut reader = BufReader::new(stderr);
    let mut line = String::new();
    reader.read_line(&mut line).expect("the peer's readiness line");
    assert!(line.contains("listening"), "the peer said: {line}");
    Worker {
        child,
        _stderr: reader,
        _home: None,
    }
}

fn peers_text(port: u16, token: &str, placement: &str) -> String {
    peers_text_named("a", "b", port, token, placement)
}

/// A peers file with as many peers as a test needs (the same token for all).
fn peers_file(local: &str, peers: &[(&str, u16)], placement: &str) -> String {
    let list: Vec<String> = peers
        .iter()
        .map(|(name, port)| {
            format!(
                "{{\"name\": \"{}\", \"address\": \"127.0.0.1:{}\", \"token\": \"{}\"}}",
                name, port, TOKEN
            )
        })
        .collect();
    format!(
        "{{\"version\": 0, \"self\": \"{}\", \"peers\": [{}], \"placement\": {}}}",
        local,
        list.join(", "),
        placement
    )
}

fn peers_text_named(local: &str, name: &str, port: u16, token: &str, placement: &str) -> String {
    format!(
        "{{\"version\": 0, \"self\": \"{}\", \"peers\": [{{\"name\": \"{}\", \"address\": \"127.0.0.1:{}\", \"token\": \"{}\"}}], \"placement\": {}}}",
        local, name, port, token, placement
    )
}

fn run(temp: &Temp, net: &Path, inputs: &Path, trace: &Path, extra: &[&str], env: &[(&str, &str)]) -> Output {
    let mut cmd = Command::new(engine());
    cmd.arg("run").arg(net).arg("--inputs").arg(inputs).arg("--trace").arg(trace);
    for a in extra {
        cmd.arg(a);
    }
    for (k, v) in env {
        cmd.env(k, v);
    }
    cmd.current_dir(temp.dir.clone());
    cmd.output().expect("the engine runs")
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).to_string()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).to_string()
}

/// The occurrences of a needle in the outputs the run gave, the way the real
/// suite counts a line of stdout.
fn count(hay: &str, needle: &str) -> usize {
    hay.matches(needle).count()
}

/// The trace's events with every `t` zeroed (two real runs stamp wall-clock
/// milliseconds) and its ids renormalised to `#1`, `#2`, ... by first
/// appearance (CONFORMANCE 8.3's rule): ids are opaque and per engine, and a
/// graph hosted elsewhere does not draw on this engine's counter.
fn events(path: &Path) -> Vec<Value> {
    let text = std::fs::read_to_string(path).expect("the trace was written");
    let v = json::parse(&text).expect("the trace is JSON");
    let Some(Value::Arr(items)) = v.get("events") else {
        panic!("the trace has no events");
    };
    let mut names: Vec<String> = Vec::new();
    let mut out = Vec::new();
    for e in items {
        let Value::Obj(entries) = e else {
            out.push(e.clone());
            continue;
        };
        let mut renamed = Vec::new();
        for (k, v) in entries {
            if k == "t" {
                renamed.push((k.clone(), Value::Int(0)));
            } else if matches!(k.as_str(), "id" | "trace" | "replyTo" | "cause" | "trigger") {
                if let Value::Str(s) = v {
                    let cur = s.clone();
                    let n = match names.iter().position(|x| x == &cur) {
                        Some(i) => i,
                        None => {
                            names.push(cur);
                            names.len() - 1
                        }
                    };
                    renamed.push((k.clone(), Value::Str(format!("#{}", n + 1))));
                } else {
                    renamed.push((k.clone(), v.clone()));
                }
            } else {
                renamed.push((k.clone(), v.clone()));
            }
        }
        out.push(Value::Obj(renamed));
    }
    out
}

#[test]
fn a_peer_call_is_the_local_call() {
    let temp = Temp::new("same");
    let net = temp.write("net.json", NET);
    let inputs = temp.write("inputs.jsonl", INPUTS);
    let local = run(&temp, &net, &inputs, &temp.path("local.json"), &[], &[]);
    assert!(local.status.success(), "the local run failed: {}", stderr(&local));

    let port = free_port();
    let _peer = start_worker(port, TOKEN, "b", &[], &[]);
    let peers = temp.write("peers.json", &peers_text(port, TOKEN, "{\"worker\": \"b\"}"));
    let remote = run(
        &temp,
        &net,
        &inputs,
        &temp.path("remote.json"),
        &["--peers", peers.to_str().expect("a path")],
        &[],
    );
    assert!(remote.status.success(), "the peer run failed: {}", stderr(&remote));

    assert_eq!(stdout(&local), stdout(&remote), "the answers differ");
    assert!(stdout(&remote).contains("\"n\":1"), "the answer: {}", stdout(&remote));
    let a = events(&temp.path("local.json"));
    let b = events(&temp.path("remote.json"));
    assert_eq!(a.len(), b.len(), "the event counts differ: {:?} vs {:?}", a, b);
    for (i, (x, y)) in a.iter().zip(&b).enumerate() {
        assert!(
            x.deep_eq(y),
            "event {} differs:\n  local: {}\n  peer:  {}",
            i,
            json::write(x),
            json::write(y)
        );
    }
}

#[test]
fn a_peer_call_carries_the_environment_and_runs_where_the_peer_is() {
    let temp = Temp::new("env");
    let net = temp.write("net.json", NET_ENV);
    let inputs = temp.write("inputs.jsonl", INPUTS);
    let port = free_port();
    let home = Temp::new("env-peer");
    let _peer = start_worker_in(&home.dir, port, TOKEN, "b", &[("PEER_X", "hello-from-the-peer")], &[]);
    let peers = temp.write("peers.json", &peers_text(port, TOKEN, "{\"worker\": \"b\"}"));
    let out = run(
        &temp,
        &net,
        &inputs,
        &temp.path("trace.json"),
        &["--peers", peers.to_str().expect("a path")],
        &[("PEER_X", "hello-from-the-peer")],
    );
    assert!(out.status.success(), "the run failed: {}", stderr(&out));
    let said = stdout(&out);
    assert!(said.contains("hello-from-the-peer"), "the env did not cross: {said}");
    let name = |t: &Temp| t.dir.file_name().expect("a name").to_string_lossy().to_string();
    assert!(said.contains(&name(&home)), "not the peer's directory: {said}");
    assert!(!said.contains(&name(&temp)), "the driver's directory: {said}");
}

/// The same files on two machines, at different places: a program starts in
/// the peer's copy of its own directory, whichever way the file names that
/// (the network's own directory, `cwd`, a neuron file's directory), and an
/// absolute `cwd` is meant as it is written.
#[test]
fn a_placed_program_starts_in_the_peers_copy_of_its_directory() {
    let (here, there) = (Temp::new("tree-driver"), Temp::new("tree-peer"));
    let fixed = there.dir.join("fixed");
    for (tree, who) in [(&here, "driver"), (&there, "peer")] {
        for dir in [".", "sub", "agents", "agents/data", "fixed"] {
            std::fs::create_dir_all(tree.dir.join(dir)).expect("a directory");
            let say = format!("cat > /dev/null; echo '\"{who} {dir}\"'\n");
            std::fs::write(tree.dir.join(dir).join("where.sh"), say).expect("a program");
        }
    }
    here.write(
        "agents/own.neuron.json",
        r#"{"version": 0, "description": "in its own file", "run": ["/bin/sh", "where.sh"]}"#,
    );
    // Written absolute, though it is below the neuron file's own directory.
    here.write(
        "agents/abs.neuron.json",
        &format!(
            r#"{{"version": 0, "description": "where it says", "run": ["/bin/sh", "where.sh"], "cwd": "{}"}}"#,
            here.dir.join("agents/data").display()
        ),
    );
    let net = here.write(
        "net.json",
        &format!(
            r#"{{
  "version": 0,
  "name": "tree",
  "neurons": [
    {{"id": "src", "source": true}},
    {{"id": "top", "run": ["/bin/sh", "where.sh"]}},
    {{"id": "sub", "run": ["/bin/sh", "where.sh"], "cwd": "sub"}},
    {{"id": "own", "neuron": "agents/own.neuron.json"}},
    {{"id": "there", "neuron": "agents/abs.neuron.json"}},
    {{"id": "abs", "run": ["/bin/sh", "where.sh"], "cwd": "{}"}}
  ],
  "links": [{{"from": "src", "to": "top"}}, {{"from": "src", "to": "sub"}}, {{"from": "src", "to": "own"}}, {{"from": "src", "to": "there"}}, {{"from": "src", "to": "abs"}}]
}}
"#,
            fixed.display()
        ),
    );
    let inputs = here.write("inputs.jsonl", INPUTS);
    let port = free_port();
    let _peer = start_worker_in(&there.dir, port, TOKEN, "b", &[], &[]);
    let peers = here.write(
        "peers.json",
        &peers_text(
            port,
            TOKEN,
            "{\"top\": \"b\", \"sub\": \"b\", \"own\": \"b\", \"there\": \"b\", \"abs\": \"b\"}",
        ),
    );
    let out = run(
        &here,
        &net,
        &inputs,
        &here.path("trace.json"),
        &["--peers", peers.to_str().expect("a path")],
        &[],
    );
    let mut said: Vec<String> = stdout(&out).lines().map(str::to_string).collect();
    said.sort();
    assert_eq!(
        said,
        ["driver agents/data", "peer .", "peer agents", "peer fixed", "peer sub"],
        "{}",
        stderr(&out)
    );
}

/// The same for a `serve`, with a directory only the peer has: what is
/// missing there is named.
#[test]
fn a_placed_serve_starts_in_the_peers_directory() {
    let (here, there) = (Temp::new("serve-driver"), Temp::new("serve-peer"));
    std::fs::copy(progs("counter_serve.py"), there.path("counter.py")).expect("the program");
    let net = |cwd: &str| {
        format!(
            r#"{{"version": 0, "name": "n", "neurons": [{{"id": "src", "source": true}}, {{"id": "s", "serve": ["python3", "counter.py"]{cwd}}}], "links": [{{"from": "src", "to": "s"}}]}}"#
        )
    };
    let inputs = here.write("inputs.jsonl", INPUTS);
    let port = free_port();
    let _peer = start_worker_in(&there.dir, port, TOKEN, "b", &[], &["--serve"]);
    let peers = here.write("peers.json", &peers_text(port, TOKEN, "{\"s\": \"b\"}"));
    let go = |file: &Path| {
        run(
            &here,
            file,
            &inputs,
            &here.path("trace.json"),
            &["--peers", peers.to_str().expect("a path")],
            &[],
        )
    };
    let out = go(&here.write("net.json", &net("")));
    assert_eq!(stdout(&out).trim(), "{\"count\":1}", "{}", stderr(&out));
    let out = go(&here.write("gone.json", &net(", \"cwd\": \"gone\"")));
    let why = stderr(&out);
    assert!(why.contains("no working directory") && why.contains("gone"), "{why}");
}

/// The driver's own paths stay with it: they name nothing on a peer.
#[test]
fn a_call_does_not_tell_the_peer_where_the_driver_is() {
    let temp = Temp::new("told");
    let net = temp.write("net.json", NET_ENV);
    let inputs = temp.write("inputs.jsonl", INPUTS);
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a listener");
    let port = listener.local_addr().expect("its address").port();
    // (The test knocks itself once the run is over, so a driver that never
    // connected fails it and does not hang it.)
    let heard = std::thread::spawn(move || {
        let (mut sock, _) = listener.accept().expect("the driver connects");
        let mut reader = BufReader::new(sock.try_clone().expect("a clone"));
        let (mut hello, mut call) = (String::new(), String::new());
        reader.read_line(&mut hello).expect("a hello");
        line(&mut sock, r#"{"type":"hello","v":1,"peer":"b","mode":"program","ok":true}"#);
        reader.read_line(&mut call).expect("a call");
        hello + &call
    });
    let peers = temp.write("peers.json", &peers_text(port, TOKEN, "{\"worker\": \"b\"}"));
    run(
        &temp,
        &net,
        &inputs,
        &temp.path("trace.json"),
        &["--peers", peers.to_str().expect("a path")],
        &[],
    );
    let _ = TcpStream::connect(("127.0.0.1", port));
    let heard = heard.join().expect("the peer heard a call");
    assert!(heard.contains("\"type\":\"call\""), "{heard}");
    let dir = temp.dir.file_name().expect("a name").to_string_lossy().to_string();
    assert!(!heard.contains(&dir), "{heard}");
}

#[test]
fn a_placement_of_an_unknown_neuron_refuses_the_run() {
    let temp = Temp::new("unknown");
    let net = temp.write("net.json", NET);
    let inputs = temp.write("inputs.jsonl", INPUTS);
    let peers = temp.write("peers.json", &peers_text(free_port(), TOKEN, "{\"nope\": \"b\"}"));
    let out = run(
        &temp,
        &net,
        &inputs,
        &temp.path("trace.json"),
        &["--peers", peers.to_str().expect("a path")],
        &[],
    );
    assert!(!out.status.success(), "a bad placement must refuse the run");
    assert!(
        stderr(&out).contains("places 'nope', which this network does not declare"),
        "the refusal reads: {}",
        stderr(&out)
    );
}

#[test]
fn a_wrong_token_fails_the_call() {
    let temp = Temp::new("token");
    let net = temp.write("net.json", NET);
    let inputs = temp.write("inputs.jsonl", INPUTS);
    let port = free_port();
    let _peer = start_worker(port, "ffffffffffffffffffffffffffffffff", "b", &[], &[]);
    let peers = temp.write("peers.json", &peers_text(port, TOKEN, "{\"worker\": \"b\"}"));
    let out = run(
        &temp,
        &net,
        &inputs,
        &temp.path("trace.json"),
        &["--peers", peers.to_str().expect("a path")],
        &[],
    );
    // The call fails inside the run (an `error` event, not a refused run), and
    // the run's answers are empty.
    let trace = std::fs::read_to_string(temp.path("trace.json")).expect("the trace was written");
    assert!(trace.contains("the token does not match"), "the trace reads: {trace}");
    assert_eq!(stdout(&out), "", "nothing answers behind a refused handshake");
}

#[test]
fn a_peer_that_is_not_there_fails_the_call() {
    let temp = Temp::new("down");
    let net = temp.write("net.json", NET);
    let inputs = temp.write("inputs.jsonl", INPUTS);
    let peers = temp.write("peers.json", &peers_text(free_port(), TOKEN, "{\"worker\": \"b\"}"));
    let _ = run(
        &temp,
        &net,
        &inputs,
        &temp.path("trace.json"),
        &["--peers", peers.to_str().expect("a path")],
        &[],
    );
    let trace = std::fs::read_to_string(temp.path("trace.json")).expect("the trace was written");
    assert!(trace.contains("exit 127: peer b: cannot reach"), "the trace reads: {trace}");
}

// -- A whole network on a peer (the composed boundary) ----------------------

/// One node of the outer network is an entire graph, run by a peer: from
/// outside it is one neuron, and the run is the run a local composed neuron
/// gives — same answer, same events.
#[test]
fn a_peer_hosts_a_whole_network_as_one_neuron() {
    let temp = Temp::new("graph");
    let inner = temp.write("inner.network.json", INNER);
    let outer = temp.write("outer.network.json", OUTER);
    let inputs = temp.write("inputs.jsonl", INPUTS);

    let local = run(&temp, &outer, &inputs, &temp.path("local.json"), &[], &[]);
    assert!(local.status.success(), "the local run failed: {}", stderr(&local));

    let port = free_port();
    let _peer = start_worker(port, TOKEN, "b", &[], &["--network", inner.to_str().expect("a path")]);
    let peers = temp.write("peers.json", &peers_text(port, TOKEN, "{\"graph\": \"b\"}"));
    let remote = run(
        &temp,
        &outer,
        &inputs,
        &temp.path("remote.json"),
        &["--peers", peers.to_str().expect("a path")],
        &[],
    );
    assert!(remote.status.success(), "the peer run failed: {}", stderr(&remote));

    assert_eq!(stdout(&local), stdout(&remote), "the answers differ");
    assert!(
        stdout(&remote).contains("\"tagged\":{\"n\":1}"),
        "the graph did not run: {}",
        stdout(&remote)
    );
    let a = events(&temp.path("local.json"));
    let b = events(&temp.path("remote.json"));
    assert_eq!(a.len(), b.len(), "the event counts differ: {:?} vs {:?}", a, b);
    for (i, (x, y)) in a.iter().zip(&b).enumerate() {
        assert!(
            x.deep_eq(y),
            "event {} differs:\n  local: {}\n  peer:  {}",
            i,
            json::write(x),
            json::write(y)
        );
    }
}

/// A graph that fails inside answers the composed neuron's own error, exactly
/// as a local one does: the inner cause does not cross the boundary (sealing).
#[test]
fn a_peer_graph_that_fails_is_the_inner_error() {
    let temp = Temp::new("graph-fail");
    let inner = temp.write("inner.network.json", INNER_FAIL);
    let outer = temp.write("outer.network.json", OUTER);
    let inputs = temp.write("inputs.jsonl", INPUTS);

    let local = run(&temp, &outer, &inputs, &temp.path("local.json"), &[], &[]);
    assert!(local.status.success(), "the local run failed: {}", stderr(&local));
    let port = free_port();
    let _peer = start_worker(port, TOKEN, "b", &[], &["--network", inner.to_str().expect("a path")]);
    let peers = temp.write("peers.json", &peers_text(port, TOKEN, "{\"graph\": \"b\"}"));
    let remote = run(
        &temp,
        &outer,
        &inputs,
        &temp.path("remote.json"),
        &["--peers", peers.to_str().expect("a path")],
        &[],
    );
    assert!(remote.status.success(), "the peer run failed: {}", stderr(&remote));

    let a = events(&temp.path("local.json"));
    let b = events(&temp.path("remote.json"));
    assert_eq!(a.len(), b.len(), "the event counts differ: {:?} vs {:?}", a, b);
    for (i, (x, y)) in a.iter().zip(&b).enumerate() {
        assert!(
            x.deep_eq(y),
            "event {} differs:\n  local: {}\n  peer:  {}",
            i,
            json::write(x),
            json::write(y)
        );
    }
    let text = std::fs::read_to_string(temp.path("remote.json")).expect("the trace");
    assert!(text.contains("\"code\":\"inner\""), "the trace reads: {text}");
    assert!(text.contains("no answer: an inner neuron failed"), "the trace reads: {text}");
    assert_eq!(stdout(&remote), "", "a failing graph answers nothing");
}

/// The composed neuron is itself spread over peers: the outer run places one
/// neuron, that neuron's graph places another on a third engine, and the
/// answer is the one a wholly local run gives.
#[test]
fn a_graph_hosted_by_a_peer_can_itself_span_peers() {
    let temp = Temp::new("nested");
    let inner = temp.write("inner.network.json", INNER_P2P);
    let outer = temp.write("outer.network.json", OUTER);
    let inputs = temp.write("inputs.jsonl", INPUTS);

    let local = run(&temp, &outer, &inputs, &temp.path("local.json"), &[], &[]);
    assert!(local.status.success(), "the local run failed: {}", stderr(&local));

    // Peer c runs the graph's `worker` program; peer b hosts the graph and
    // places that node on c.
    let port_c = free_port();
    let _worker_c = start_worker(port_c, TOKEN, "c", &[], &[]);
    let inner_peers = temp.write(
        "inner.peers.json",
        &peers_text_named("b", "c", port_c, TOKEN, "{\"worker\": \"c\"}"),
    );
    let port_b = free_port();
    let _peer_b = start_worker(
        port_b,
        TOKEN,
        "b",
        &[],
        &[
            "--network",
            inner.to_str().expect("a path"),
            "--peers",
            inner_peers.to_str().expect("a path"),
        ],
    );
    let peers = temp.write("peers.json", &peers_text(port_b, TOKEN, "{\"graph\": \"b\"}"));
    let remote = run(
        &temp,
        &outer,
        &inputs,
        &temp.path("remote.json"),
        &["--peers", peers.to_str().expect("a path")],
        &[],
    );
    assert!(remote.status.success(), "the nested run failed: {}", stderr(&remote));
    assert_eq!(stdout(&local), stdout(&remote), "the answers differ");
    assert!(
        stdout(&remote).contains("\"wrapped\":{\"a\":{\"n\":1}}"),
        "the graph did not run across peers: {}",
        stdout(&remote)
    );
}

/// A `network` node and a program worker do not compose: the handshake says so
/// before a call is made, and the outer trace carries the boundary's message.
#[test]
fn a_graph_node_needs_a_graph_peer() {
    let temp = Temp::new("mode");
    let inner = temp.write("inner.network.json", INNER);
    let _ = inner;
    let outer = temp.write("outer.network.json", OUTER);
    let inputs = temp.write("inputs.jsonl", INPUTS);
    let port = free_port();
    // A worker that runs programs, and an outer node that is a whole network.
    let _peer = start_worker(port, TOKEN, "b", &[], &[]);
    let peers = temp.write("peers.json", &peers_text(port, TOKEN, "{\"graph\": \"b\"}"));
    let out = run(
        &temp,
        &outer,
        &inputs,
        &temp.path("trace.json"),
        &["--peers", peers.to_str().expect("a path")],
        &[],
    );
    assert!(out.status.success(), "the run itself completes: {}", stderr(&out));
    assert_eq!(stdout(&out), "", "a mismatched peer answers nothing");
    let trace = std::fs::read_to_string(temp.path("trace.json")).expect("the trace");
    assert!(
        trace.contains("speaks as a program peer, and this call needs a graph peer"),
        "the trace reads: {trace}"
    );
    assert!(trace.contains("\"code\":\"inner\""), "the trace reads: {trace}");
}

// -- A network node placed on a graph peer is not read (decision 0038) ------

/// The driver has no file for the placed node and still runs: the file is the
/// peer's. Without `--peers` the same network is refused for its missing file.
#[test]
fn a_placed_network_node_needs_no_file_beside_the_driver() {
    let temp = Temp::new("placed-nofile");
    let inner = temp.write("peer-side.network.json", INNER);
    let outer = temp.write("outer.network.json", OUTER); // names inner.network.json: not written
    let inputs = temp.write("inputs.jsonl", INPUTS);

    let alone = run(&temp, &outer, &inputs, &temp.path("alone.json"), &[], &[]);
    assert!(!alone.status.success(), "a missing composed file refuses a run with no peers file");
    assert!(stderr(&alone).contains("cannot read"), "stderr: {}", stderr(&alone));

    let port = free_port();
    let _peer = start_worker(port, TOKEN, "b", &[], &["--network", inner.to_str().expect("a path")]);
    let peers = temp.write("peers.json", &peers_text(port, TOKEN, "{\"graph\": \"b\"}"));
    let remote = run(
        &temp,
        &outer,
        &inputs,
        &temp.path("remote.json"),
        &["--peers", peers.to_str().expect("a path")],
        &[],
    );
    assert!(remote.status.success(), "the placed run failed: {}", stderr(&remote));
    assert!(
        stdout(&remote).contains("\"tagged\":{\"n\":1}"),
        "the peer's graph answers: {}",
        stdout(&remote)
    );
}

/// What the node declares stands for it: an `effect` the driver's copy of the
/// file lacks was a fold refusal, and is not one for a placed node.
#[test]
fn a_placed_nodes_declarations_are_not_folded_against_a_copy() {
    let temp = Temp::new("placed-nofold");
    let inner = temp.write("inner.network.json", INNER);
    let outer = temp.write(
        "outer.network.json",
        &OUTER.replace("\"timeout\": 10000", "\"timeout\": 10000, \"effect\": true"),
    );
    let inputs = temp.write("inputs.jsonl", INPUTS);

    let alone = run(&temp, &outer, &inputs, &temp.path("alone.json"), &[], &[]);
    assert!(!alone.status.success(), "unplaced, the effect fold refuses the file");
    assert!(stderr(&alone).contains("effect"), "stderr: {}", stderr(&alone));

    let port = free_port();
    let _peer = start_worker(port, TOKEN, "b", &[], &["--network", inner.to_str().expect("a path")]);
    let peers = temp.write("peers.json", &peers_text(port, TOKEN, "{\"graph\": \"b\"}"));
    let remote = run(
        &temp,
        &outer,
        &inputs,
        &temp.path("remote.json"),
        &["--peers", peers.to_str().expect("a path")],
        &[],
    );
    assert!(remote.status.success(), "the placed run failed: {}", stderr(&remote));
    assert!(
        stdout(&remote).contains("\"tagged\""),
        "the peer's graph answers: {}",
        stdout(&remote)
    );
}

/// A placed node whose file was not read is still refused at the handshake
/// when its peer speaks as a program peer.
#[test]
fn a_placed_network_node_without_a_file_still_needs_a_graph_peer() {
    let temp = Temp::new("placed-mode");
    let outer = temp.write("outer.network.json", OUTER);
    let inputs = temp.write("inputs.jsonl", INPUTS);
    let port = free_port();
    let _peer = start_worker(port, TOKEN, "b", &[], &[]);
    let peers = temp.write("peers.json", &peers_text(port, TOKEN, "{\"graph\": \"b\"}"));
    let out = run(
        &temp,
        &outer,
        &inputs,
        &temp.path("trace.json"),
        &["--peers", peers.to_str().expect("a path")],
        &[],
    );
    assert!(out.status.success(), "the run itself completes: {}", stderr(&out));
    assert_eq!(stdout(&out), "");
    let trace = std::fs::read_to_string(temp.path("trace.json")).expect("the trace");
    assert!(
        trace.contains("speaks as a program peer, and this call needs a graph peer"),
        "the trace reads: {trace}"
    );
}

/// A hosted graph that is itself spread: its placed inner network node has no
/// file beside the hosted file either, and the driver has neither file.
#[test]
fn a_hosted_graphs_placed_network_node_needs_no_file() {
    let temp = Temp::new("placed-nested");
    std::fs::create_dir_all(temp.path("north")).expect("dir");
    std::fs::create_dir_all(temp.path("east")).expect("dir");
    let audit = temp.write("north/audit.network.json", NEST_AUDIT);
    let review = temp.write("east/review.network.json", NEST_REVIEW); // names audit.network.json: not beside it
    let outer = temp.write("outer.network.json", NEST_OUTER); // names review.network.json: not written
    let inputs = temp.write("inputs.jsonl", INPUTS);

    let port_n = free_port();
    let _north = start_worker(port_n, TOKEN, "north", &[], &["--network", audit.to_str().expect("a path")]);
    let east_peers = temp.write(
        "east.peers.json",
        &peers_file("east", &[("north", port_n)], "{\"audit\": \"north\"}"),
    );
    let port_e = free_port();
    let _east = start_worker(
        port_e,
        TOKEN,
        "east",
        &[],
        &[
            "--network",
            review.to_str().expect("a path"),
            "--peers",
            east_peers.to_str().expect("a path"),
        ],
    );
    let peers = temp.write("peers.json", &peers_file("driver", &[("east", port_e)], "{\"review\": \"east\"}"));
    let remote = run(
        &temp,
        &outer,
        &inputs,
        &temp.path("remote.json"),
        &["--peers", peers.to_str().expect("a path")],
        &[],
    );
    assert!(remote.status.success(), "the nested run failed: {}", stderr(&remote));
    assert!(
        stdout(&remote).contains("\"signed\":{\"audited\":{\"wrapped\":{\"n\":1}}}"),
        "the graph did not nest: {}",
        stdout(&remote)
    );
}

// -- The composed boundary of one hosted instance (finding 3, 0014) ----------

/// A program of `tests/progs/`, as the suites use it (the peers tests need
/// one again: 0014's finding 3 probes a stateful serve across calls).
fn progs(name: &str) -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/progs")
        .join(name)
        .to_string_lossy()
        .to_string()
}

/// The graph the audit probed state with: a counter whose count is the serve
/// process's own. One shared inner network per instance (2.6) means the count
/// says what the instance kept: two calls see 1 then 2. An engine planted per
/// call restarts the process and restates 1.
const STATEFUL_OUTER: &str = r#"{
  "version": 0,
  "name": "stateful-outer",
  "neurons": [
    {"id": "src", "description": "in", "source": true},
    {"id": "graph", "description": "a stateful network", "network": "stateful-inner.network.json", "timeout": 20000}
  ],
  "links": [{"from": "src", "to": "graph"}]
}
"#;

const STATEFUL_INPUTS: &str = "{\"at\": 0, \"source\": \"src\", \"payload\": {}}\n{\"at\": 500, \"source\": \"src\", \"payload\": {}}\n";

#[test]
fn a_hosted_graph_keeps_its_inner_serve_state_across_calls() {
    let temp = Temp::new("graph-state");
    let inner = temp.write(
        "stateful-inner.network.json",
        &format!(
            r#"
{{
  "version": 0,
  "name": "stateful-inner",
  "entry": "entry",
  "exit": "counter",
  "neurons": [
    {{"id": "entry", "description": "input", "run": ["/bin/cat"]}},
    {{"id": "counter", "description": "remembers calls", "serve": ["python3", "{}"], "timeout": 20000}}
  ],
  "links": [{{"from": "entry", "to": "counter"}}]
}}
"#,
            progs("counter_serve.py"),
        ),
    );
    let outer = temp.write("outer.network.json", STATEFUL_OUTER);
    let inputs = temp.write("inputs.jsonl", STATEFUL_INPUTS);

    // The same two calls, one local run: the local composed boundary is the
    // reference answer (the instance is one, so the count climbs).
    let local = run(&temp, &outer, &inputs, &temp.path("local.json"), &[], &[]);
    assert!(local.status.success(), "the local run failed: {}", stderr(&local));
    assert!(stdout(&local).contains("\"count\":1"), "the first call: {}", stdout(&local));
    assert!(
        stdout(&local).contains("\"count\":2"),
        "the same state seen twice: {}",
        stdout(&local)
    );

    let port = free_port();
    let _peer = start_worker(port, TOKEN, "b", &[], &["--network", inner.to_str().expect("a path")]);
    let peers = temp.write("peers.json", &peers_text(port, TOKEN, "{\"graph\": \"b\"}"));
    let remote = run(
        &temp,
        &outer,
        &inputs,
        &temp.path("remote.json"),
        &["--peers", peers.to_str().expect("a path")],
        &[],
    );
    assert!(remote.status.success(), "the peer run failed: {}", stderr(&remote));

    // The hosted instance is one engine (2.6): the second call enters the
    // serve process the first call started, so it reads 2 — a fresh engine
    // per call restates 1.
    assert_eq!(stdout(&local), stdout(&remote), "the answers differ");
    assert!(stdout(&remote).contains("\"count\":1"), "the first call: {}", stdout(&remote));
    assert!(
        stdout(&remote).contains("\"count\":2"),
        "the second call saw the first's state: {}",
        stdout(&remote)
    );
    let a = events(&temp.path("local.json"));
    let b = events(&temp.path("remote.json"));
    assert_eq!(a.len(), b.len(), "the event counts differ: {:?} vs {:?}", a, b);
    for (i, (x, y)) in a.iter().zip(&b).enumerate() {
        assert!(
            x.deep_eq(y),
            "event {} differs:\n  local: {}\n  peer:  {}",
            i,
            json::write(x),
            json::write(y)
        );
    }
}

/// The graph whose `exit` answers while a sibling still runs: the first reply
/// of `exit` is the call's answer and the remaining inner work is cancelled
/// (2.6 step 2) — the sibling's program is stopped before it can write its
/// late marker, the way a local composed cut stops it (the composed-cut test
/// of the real suite, finding 2's style, watched from here through the wire).
const CUT_OUTER: &str = r#"{
  "version": 0,
  "name": "cut-outer",
  "neurons": [
    {"id": "src", "description": "in", "source": true},
    {"id": "graph", "description": "a whole network", "network": "cut-inner.network.json", "timeout": 20000}
  ],
  "links": [{"from": "src", "to": "graph"}]
}
"#;

#[test]
fn a_hosted_graphs_first_exit_reply_cuts_the_work_running_inside() {
    let temp = Temp::new("graph-cut");
    let marker = "late-ran.txt";
    let _ = std::fs::remove_file(temp.path(marker));
    let inner = temp.write(
        "cut-inner.network.json",
        &format!(
            r#"
{{
  "version": 0,
  "name": "inner-cut",
  "neurons": [
    {{"id": "entry", "description": "in", "run": ["/bin/cat"]}},
    {{"id": "slow", "description": "a slow sibling", "run": ["/bin/sh", "-c", "read line; sleep 1; printf ran > {marker}"]}},
    {{"id": "exit", "description": "answers first", "run": ["/bin/sh", "-c", "read line; sleep 0.3; printf '{{\"fast\":1}}'"]}}
  ],
  "links": [{{"from": "entry", "to": "slow"}}, {{"from": "entry", "to": "exit"}}],
  "entry": "entry",
  "exit": "exit"
}}
"#,
            marker = temp.path(marker).to_string_lossy(),
        ),
    );
    let outer = temp.write("outer.network.json", CUT_OUTER);
    let inputs = temp.write("inputs.jsonl", INPUTS);
    let port = free_port();
    let _peer = start_worker(port, TOKEN, "b", &[], &["--network", inner.to_str().expect("a path")]);
    let peers = temp.write("peers.json", &peers_text(port, TOKEN, "{\"graph\": \"b\"}"));
    let out = run(
        &temp,
        &outer,
        &inputs,
        &temp.path("trace.json"),
        &["--peers", peers.to_str().expect("a path")],
        &[],
    );
    assert!(out.status.success(), "the run failed: {}", stderr(&out));
    // The first reply of `exit` is the whole answer of the call: nothing else
    // of the inside crosses (2.6 step 2, sealing).
    assert_eq!(stdout(&out).trim(), "{\"fast\":1}", "the composed answer: {}", stdout(&out));
    // The sibling was cut with the call: it never reached its late marker.
    // A worker that waits the whole inside out is the old engine-per-call
    // shape the finding forbids.
    for _ in 0..20 {
        if temp.path(marker).exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(
        !temp.path(marker).exists(),
        "the sibling's program wrote its late marker: the exit's first reply did not cut the work running inside (2.6 step 2)"
    );
}

// -- A cut reaches the peer (P1: the cancel message) ------------------------

/// The network's `replaces` cuts a *running* call on the peer: the driver sends
/// a cancel, the peer stops the program and answers, and the run ends with the
/// same drop/cancel/term notes a local cut writes — not held for the 2 s grace.
const CUT: &str = r#"{
  "version": 0,
  "name": "cut",
  "neurons": [
    {"id": "src", "description": "in", "source": true},
    {"id": "worker", "description": "slow, or quick", "run": ["/bin/sh", "-c", "read line; case \"$line\" in *late*) sleep 5; printf '{\"late\":1}';; *) printf '{\"ok\":1}';; esac"], "timeout": 60000}
  ],
  "links": [{"from": "src", "to": "worker"}]
}
"#;

#[test]
fn a_cut_reaches_the_peer_and_the_run_is_not_held() {
    let temp = Temp::new("cut");
    let net = temp.write("net.json", CUT);
    // Two inputs on one key: the second cuts the first, whose program sleeps.
    let inputs = temp.write(
        "inputs.jsonl",
        "{\"at\": 0, \"source\": \"src\", \"payload\": {\"mode\": \"late\"}, \"replaces\": \"k\"}\n\
         {\"at\": 200, \"source\": \"src\", \"payload\": {\"mode\": \"now\"}, \"replaces\": \"k\"}\n",
    );

    let local = run(&temp, &net, &inputs, &temp.path("local.json"), &[], &[]);
    assert!(local.status.success(), "the local run failed: {}", stderr(&local));

    let port = free_port();
    let _peer = start_worker(port, TOKEN, "b", &[], &[]);
    let peers = temp.write("peers.json", &peers_text(port, TOKEN, "{\"worker\": \"b\"}"));
    let started = std::time::Instant::now();
    let remote = run(
        &temp,
        &net,
        &inputs,
        &temp.path("remote.json"),
        &["--peers", peers.to_str().expect("a path")],
        &[],
    );
    let took = started.elapsed();
    assert!(remote.status.success(), "the peer run failed: {}", stderr(&remote));

    assert_eq!(stdout(&local), stdout(&remote), "the answers differ");
    assert_eq!(stdout(&remote).trim(), "{\"ok\":1}", "the quick answer: {}", stdout(&remote));
    // Event for event, one input at a time: the cut program's end and the quick
    // answer are a few ms apart and owe each other no order, here or on a peer.
    let by_input = |name: &str| {
        let mut all = events(&temp.path(name));
        all.sort_by_key(|e| e.get("trace").and_then(Value::as_str).map(str::to_string)); // stable
        all
    };
    let a = by_input("local.json");
    let b = by_input("remote.json");
    assert_eq!(a.len(), b.len(), "the event counts differ: {:?} vs {:?}", a, b);
    for (i, (x, y)) in a.iter().zip(&b).enumerate() {
        assert!(
            x.deep_eq(y),
            "event {} differs:\n  local: {}\n  peer:  {}",
            i,
            json::write(x),
            json::write(y)
        );
    }
    let trace = std::fs::read_to_string(temp.path("remote.json")).expect("the trace");
    assert!(trace.contains("\"what\":\"term\""), "the cut signalled the peer: {trace}");
    assert!(
        !trace.contains("\"what\":\"kill\""),
        "the peer stopped on TERM, so no kill is owed: {trace}"
    );
    // The 5 s program was stopped when it was cut: a run held for the grace
    // (2 s) or for the program (5 s) is the failure this test exists for.
    assert!(
        took < std::time::Duration::from_millis(2000),
        "the run took {:?}, so the cancel did not reach the peer",
        took
    );
}

// -- A dead peer, an effect, an `unknown` (P1) ------------------------------

/// An effect call on a peer that dies after it started is `unknown` (11.3), not
/// an error: nobody can tell whether the effect happened, and it is never
/// retried.
const CHARGE: &str = r#"{
  "version": 0,
  "name": "charge",
  "neurons": [
    {"id": "src", "description": "in", "source": true},
    {"id": "charge", "description": "an irreversible call", "run": ["/bin/sh", "-c", "read line; sleep 5; printf '{\"charged\":1}'"], "effect": true, "timeout": 60000}
  ],
  "links": [{"from": "src", "to": "charge"}]
}
"#;

#[test]
fn an_effect_call_on_a_dead_peer_is_unknown() {
    let temp = Temp::new("dead-peer");
    let net = temp.write("net.json", CHARGE);
    let inputs = temp.write("inputs.jsonl", INPUTS);
    let port = free_port();
    let mut peer = start_worker(port, TOKEN, "b", &[], &[]);
    let peers = temp.write("peers.json", &peers_text(port, TOKEN, "{\"charge\": \"b\"}"));

    // The run has to be up while the peer dies: spawn it, kill the peer, then
    // read the run's outcome.
    let child = Command::new(engine())
        .arg("run")
        .arg(&net)
        .arg("--inputs")
        .arg(&inputs)
        .arg("--trace")
        .arg(temp.path("trace.json"))
        .arg("--peers")
        .arg(&peers)
        .current_dir(temp.dir.clone())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the engine runs");
    std::thread::sleep(std::time::Duration::from_millis(400));
    peer.kill();
    let out = child.wait_with_output().expect("the run ends");
    assert!(out.status.success(), "the run completes: {}", String::from_utf8_lossy(&out.stderr));

    let trace = std::fs::read_to_string(temp.path("trace.json")).expect("the trace");
    assert!(trace.contains("\"type\":\"unknown\""), "the trace reads: {trace}");
    assert!(trace.contains("\"code\":\"exit\""), "the trace reads: {trace}");
    assert!(!trace.contains("\"type\":\"error\""), "an effect is never an error: {trace}");
    assert_eq!(stdout(&out), "", "an unknown outcome answers nothing");
}

/// P2: placement is a path into the tree, so a composed node inside a hosted
/// graph can be placed too — a graph that places a graph, three engines deep.
/// From outside it is one neuron; inside, it is two hops across two machines.
#[test]
fn a_placed_graph_can_place_a_graph_of_its_own() {
    let temp = Temp::new("nested-graph");
    let audit = temp.write("audit.network.json", NEST_AUDIT);
    let review = temp.write("review.network.json", NEST_REVIEW);
    let outer = temp.write("outer.network.json", NEST_OUTER);
    let inputs = temp.write("inputs.jsonl", INPUTS);

    let local = run(&temp, &outer, &inputs, &temp.path("local.json"), &[], &[]);
    assert!(local.status.success(), "the local run failed: {}", stderr(&local));

    // helper runs review's `wrap`; north hosts the whole `audit` network; east
    // hosts `review` and places both of its nodes.
    let port_h = free_port();
    let _helper = start_worker(port_h, TOKEN, "helper", &[], &[]);
    let port_n = free_port();
    let _north = start_worker(port_n, TOKEN, "north", &[], &["--network", audit.to_str().expect("a path")]);
    let east_peers = temp.write(
        "east.peers.json",
        &peers_file(
            "east",
            &[("helper", port_h), ("north", port_n)],
            "{\"wrap\": \"helper\", \"audit\": \"north\"}",
        ),
    );
    let port_e = free_port();
    let _east = start_worker(
        port_e,
        TOKEN,
        "east",
        &[],
        &[
            "--network",
            review.to_str().expect("a path"),
            "--peers",
            east_peers.to_str().expect("a path"),
        ],
    );
    let peers = temp.write("peers.json", &peers_file("driver", &[("east", port_e)], "{\"review\": \"east\"}"));
    let remote = run(
        &temp,
        &outer,
        &inputs,
        &temp.path("remote.json"),
        &["--peers", peers.to_str().expect("a path")],
        &[],
    );
    assert!(remote.status.success(), "the nested run failed: {}", stderr(&remote));

    assert_eq!(stdout(&local), stdout(&remote), "the answers differ");
    assert!(
        stdout(&remote).contains("\"signed\":{\"audited\":{\"wrapped\":{\"n\":1}}}"),
        "the graph did not nest: {}",
        stdout(&remote)
    );
    let a = events(&temp.path("local.json"));
    let b = events(&temp.path("remote.json"));
    assert_eq!(a.len(), b.len(), "the event counts differ: {:?} vs {:?}", a, b);
    for (i, (x, y)) in a.iter().zip(&b).enumerate() {
        assert!(
            x.deep_eq(y),
            "event {} differs:\n  local: {}\n  peer:  {}",
            i,
            json::write(x),
            json::write(y)
        );
    }
}

/// The peers file itself: closed, and its refusals name the field.
#[test]
fn the_peers_file_is_closed_and_checked() {
    let temp = Temp::new("file");
    let net = temp.write("net.json", NET);
    let inputs = temp.write("inputs.jsonl", INPUTS);
    for (name, text, want) in [
        ("bad-field.json", "{\"version\": 0, \"peers\": [], \"placement\": {}, \"who\": 1}".to_string(), "unknown field 'who'"),
        ("no-peers.json", "{\"version\": 0, \"placement\": {}}".to_string(), "has no `peers` array"),
        ("bad-token.json", "{\"version\": 0, \"peers\": [{\"name\": \"b\", \"address\": \"127.0.0.1:1\", \"token\": \"zz\"}], \"placement\": {}}".to_string(), "not 16 to 128 hex"),
        ("bad-peer.json", "{\"version\": 0, \"peers\": [{\"name\": \"b\", \"address\": \"127.0.0.1:1\", \"token\": \"0123456789abcdef\"}], \"placement\": {\"worker\": \"c\"}}".to_string(), "which is not a peer"),
    ] {
        let peers = temp.write(name, &text);
        let out = run(
            &temp,
            &net,
            &inputs,
            &temp.path("trace.json"),
            &["--peers", peers.to_str().expect("a path")],
            &[],
        );
        assert!(!out.status.success(), "{name} was accepted");
        assert!(stderr(&out).contains(want), "{name} said: {}", stderr(&out));
    }
}

#[test]
fn a_deep_peers_file_is_refused_without_aborting() {
    let temp = Temp::new("deep-file");
    let net = temp.write("net.json", NET);
    let inputs = temp.write("inputs.jsonl", INPUTS);
    let deep = format!("{}null{}", "[".repeat(100_000), "]".repeat(100_000));
    let peers = temp.write(
        "deep.json",
        &format!(r#"{{"version":0,"peers":[],"placement":{{}},"deep":{deep}}}"#),
    );
    let out = run(
        &temp,
        &net,
        &inputs,
        &temp.path("trace.json"),
        &["--peers", peers.to_str().expect("a path")],
        &[],
    );
    assert_eq!(out.status.code(), Some(1), "the process did not exit cleanly");
    let err = stderr(&out);
    assert!(
        err.contains("is not JSON") && err.contains("nesting limit of 128 exceeded"),
        "{err}"
    );
}

// -- Budgets across the wire (0014, handoff priority 2) ---------------------

/// Both calls of one trace are placed on a peer, and the root budget is
/// smaller than two calls' worth: the first reserves and commits in the trace
/// exactly as a local call does, and the second — the pool cannot cover — is
/// refused with the budget error (10.3, 10.4, 6.1), never started.
const BUDGETED: &str = r#"{
  "version": 0,
  "name": "budgeted",
  "budget": {"credits": 3},
  "neurons": [
    {"id": "src", "description": "in", "source": true},
    {"id": "a", "description": "first call", "run": ["/bin/cat"], "cost": {"credits": 2}},
    {"id": "b", "description": "second call", "run": ["/bin/cat"], "cost": {"credits": 2}}
  ],
  "links": [
    {"from": "src", "to": "a"},
    {"from": "a", "to": "b"}
  ]
}
"#;

/// The events with the commit's real `ms` zeroed too: a placed call spends its
/// milliseconds on the wire and on the peer, and the budget notes travel in
/// the trace of the run that metered them (`t` and the ids are already
/// renormalised by `events`).
fn without_ms(events: Vec<Value>) -> Vec<Value> {
    events
        .into_iter()
        .map(|e| match e {
            Value::Obj(entries) => Value::Obj(
                entries
                    .into_iter()
                    .map(|(k, v)| if k == "ms" { (k, Value::Int(0)) } else { (k, v) })
                    .collect(),
            ),
            other => other,
        })
        .collect()
}

/// What a placed program says it used comes back with its outcome (10.4): the
/// 1 that the first call left of its 2 lets the second one start.
#[test]
fn a_placed_call_says_what_it_used() {
    let temp = Temp::new("claims");
    let net = temp.write(
        "net.json",
        &BUDGETED.replacen(
            r#""run": ["/bin/cat"], "cost": {"credits": 2}"#,
            r#""run": ["/bin/sh", "-c", "echo '{\"credits\":1}' >&3; cat"], "cost": {"credits": 2}, "claims": true"#,
            1,
        ),
    );
    let inputs = temp.write("inputs.jsonl", INPUTS);
    let port = free_port();
    let _peer = start_worker(port, TOKEN, "b", &[], &[]);
    let peers = temp.write("peers.json", &peers_text(port, TOKEN, r#"{"a": "b", "b": "b"}"#));
    let args = ["--peers", peers.to_str().expect("a path")];
    let out = run(&temp, &net, &inputs, &temp.path("remote.json"), &args, &[]);
    assert!(out.status.success(), "{}", stderr(&out));
    let trace = std::fs::read_to_string(temp.path("remote.json")).expect("the trace");
    assert!(trace.contains("\"basis\":\"measured\""), "{trace}");
    assert!(!trace.contains("\"code\":\"budget\""), "the second call could start: {trace}");
    assert!(trace.contains("\"remaining\":{\"credits\":0}"), "{trace}");
}

#[test]
fn a_remote_call_reserves_commits_and_refuses_the_second_under_a_budget() {
    let temp = Temp::new("budget");
    let net = temp.write("net.json", BUDGETED);
    let inputs = temp.write("inputs.jsonl", INPUTS);
    let local = run(&temp, &net, &inputs, &temp.path("local.json"), &[], &[]);
    assert!(local.status.success(), "the local run failed: {}", stderr(&local));

    let port = free_port();
    let _peer = start_worker(port, TOKEN, "b", &[], &[]);
    let peers = temp.write("peers.json", &peers_text(port, TOKEN, r#"{"a": "b", "b": "b"}"#));
    let remote = run(
        &temp,
        &net,
        &inputs,
        &temp.path("remote.json"),
        &["--peers", peers.to_str().expect("a path")],
        &[],
    );
    assert!(remote.status.success(), "the peer run failed: {}", stderr(&remote));

    // The meter of the run is the driver's, whatever ran where: the reserve
    // and the commit of the first call are in the trace, and the second call
    // — for which 3 credits do not cover two calls of 2 — fails with the
    // budget error without a reserve of its own (nothing was touched).
    let trace = std::fs::read_to_string(temp.path("remote.json")).expect("the trace");
    assert!(trace.contains("\"what\":\"reserve\""), "the reserve is in the trace: {trace}");
    assert!(trace.contains("\"what\":\"commit\""), "the commit is in the trace: {trace}");
    assert!(trace.contains("\"code\":\"budget\""), "the budget error is in the trace: {trace}");
    assert!(
        trace.contains("budget: needs 2 credits, 1 left"),
        "the refusal says what was short: {trace}"
    );

    // A placed call is metered like a local one: the whole event list agrees.
    let a = without_ms(events(&temp.path("local.json")));
    let b = without_ms(events(&temp.path("remote.json")));
    assert_eq!(a.len(), b.len(), "the event counts differ: {:?} vs {:?}", a, b);
    for (i, (x, y)) in a.iter().zip(&b).enumerate() {
        assert!(
            x.deep_eq(y),
            "event {} differs:\n  local: {}\n  peer:  {}",
            i,
            json::write(x),
            json::write(y)
        );
    }
}

// -- An effect that never started (finding 8, 0014) -------------------------

/// An effect call whose program exists only in the file: on a peer the call
/// cannot even reach (`peer b: cannot reach ...`), or the worker takes it and
/// finds no such program to start. Nothing ever ran, and 6.1/11.3's rule for
/// a call that never started is an `error` — the `unknown` of a started effect
/// stays pinned by `an_effect_call_on_a_dead_peer_is_unknown`, which is the
/// genuinely ambiguous case (the wire carried the call and died mid-flight).
const CHARGE_NOEXE: &str = r#"{
  "version": 0,
  "name": "charge",
  "neurons": [
    {"id": "src", "description": "in", "source": true},
    {"id": "charge", "description": "an irreversible call", "run": ["/no/such/charge"], "effect": true, "timeout": 20000}
  ],
  "links": [{"from": "src", "to": "charge"}]
}
"#;

#[test]
fn an_effect_that_never_started_on_a_peer_is_an_error() {
    let temp = Temp::new("effect-unstarted");
    let net = temp.write("net.json", CHARGE_NOEXE);
    let inputs = temp.write("inputs.jsonl", INPUTS);

    // A peer that is not there: the call is never delivered to anything.
    let down = temp.write("peers.json", &peers_text(free_port(), TOKEN, "{\"charge\": \"b\"}"));
    let _ = run(
        &temp,
        &net,
        &inputs,
        &temp.path("down.json"),
        &["--peers", down.to_str().expect("a path")],
        &[],
    );
    let trace = std::fs::read_to_string(temp.path("down.json")).expect("the trace");
    assert!(trace.contains("\"type\":\"error\""), "the unreachable peer's failure: {trace}");
    assert!(trace.contains("\"code\":\"exit\""), "the exit code stands: {trace}");
    assert!(trace.contains("exit 127: peer b: cannot reach"), "the message reads: {trace}");
    assert!(!trace.contains("\"type\":\"unknown\""), "the effect never started: {trace}");

    // A peer that takes the call and finds no such program on its machine.
    let port = free_port();
    let _peer = start_worker(port, TOKEN, "b", &[], &[]);
    let peers = temp.write("peers2.json", &peers_text(port, TOKEN, "{\"charge\": \"b\"}"));
    let _ = run(
        &temp,
        &net,
        &inputs,
        &temp.path("noexe.json"),
        &["--peers", peers.to_str().expect("a path")],
        &[],
    );
    let trace = std::fs::read_to_string(temp.path("noexe.json")).expect("the trace");
    assert!(trace.contains("\"type\":\"error\""), "the spawn refusal: {trace}");
    assert!(trace.contains("\"code\":\"exit\""), "the exit code stands: {trace}");
    assert!(!trace.contains("\"type\":\"unknown\""), "the effect never started: {trace}");
}

// -- A cut against a backpressured peer (finding 9, 0014) --------------------

/// A peer that completes the handshake and then never reads: the call line it
/// is sent cannot drain, so the driver's dispatch write blocks in its own
/// thread, and the cut that follows cannot deliver its cancel either. The
/// decision thread must not wait on that socket at all: the cancel write
/// leaves it, and the socket is aborted when the line cannot be delivered
/// promptly, with the kill grace owning the end (6.3). A decision thread held
/// for the socket's write timeout (~5 s here) is the failure this pins; the
/// second connection the replacing call opens is refused at once, so the
/// run's other shape is quick either way.
#[test]
fn a_cut_of_a_backpressured_peer_does_not_stall_the_run() {
    let temp = Temp::new("backpressure");
    let net = temp.write("net.json", NET);
    let fill = "x".repeat(4 * 1024 * 1024);
    let inputs = temp.write(
        "inputs.jsonl",
        &format!(
            "{{\"at\": 0, \"source\": \"src\", \"payload\": {{\"n\": 1, \"fill\": \"{fill}\"}}, \"replaces\": \"k\"}}\n\
             {{\"at\": 200, \"source\": \"src\", \"payload\": {{\"n\": 2}}, \"replaces\": \"k\"}}\n"
        ),
    );

    // The fake peer: one connection is taken (handshake only — the call line
    // sits unread for good), later ones are refused at the handshake.
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("the fake peer listens");
    let port = listener.local_addr().expect("a port").port();
    std::thread::spawn(move || {
        let mut first = true;
        for stream in listener.incoming() {
            let Ok(s) = stream else { continue };
            let take_calls = first;
            first = false;
            std::thread::spawn(move || {
                let mut line = String::new();
                let Ok(mut reader) = s.try_clone().map(std::io::BufReader::new) else {
                    return;
                };
                let _ = std::io::BufRead::read_line(&mut reader, &mut line);
                let mut s = reader.into_inner();
                let _ = s.set_write_timeout(Some(std::time::Duration::from_secs(5)));
                let reply = if take_calls {
                    "{\"type\":\"hello\",\"v\":1,\"peer\":\"b\",\"mode\":\"program\",\"ok\":true}\n"
                } else {
                    "{\"type\":\"hello\",\"v\":1,\"peer\":\"b\",\"mode\":\"program\",\"ok\":false,\"error\":\"one at a time\"}\n"
                };
                let _ = s.write_all(reply.as_bytes());
                let _ = s.flush();
                if take_calls {
                    // The call line that arrives next is never read: the
                    // peer's buffers fill and stay full.
                    std::thread::sleep(std::time::Duration::from_secs(30));
                }
            });
        }
    });

    let peers = temp.write("peers.json", &peers_text(port, TOKEN, "{\"worker\": \"b\"}"));
    let started = std::time::Instant::now();
    let out = run(
        &temp,
        &net,
        &inputs,
        &temp.path("trace.json"),
        &["--peers", peers.to_str().expect("a path")],
        &[],
    );
    let took = started.elapsed();

    assert!(out.status.success(), "the run failed: {}", stderr(&out));
    // The decision thread never owns a stuck socket: a cut moves the run
    // along, and the cancel is delivered by its own writer or the socket is
    // aborted. A run held for the socket's write timeout (5 s) plus its
    // grace is the blocking the finding describes.
    assert!(
        took < std::time::Duration::from_millis(4000),
        "the run took {took:?}, so a decision-thread write blocked the run"
    );
    let trace = std::fs::read_to_string(temp.path("trace.json")).expect("the trace");
    assert!(trace.contains("\"what\":\"term\""), "the cut asked the peer to stop: {trace}");
    assert!(
        trace.contains("\"what\":\"kill\""),
        "the abort ended the call at the grace: {trace}"
    );
}

// -- A late remote outcome (finding 4, 0014) --------------------------------

/// The inner graph whose `exit` answers late: past any short outer timeout.
const LATE_INNER: &str = r#"{
  "version": 0,
  "name": "inner-late",
  "neurons": [
    {"id": "entry", "description": "in", "run": ["/bin/cat"]},
    {"id": "exit", "description": "late", "run": ["/bin/sh", "-c", "sleep 1.2; printf '{\"late\":1}'"]}
  ],
  "links": [{"from": "entry", "to": "exit"}],
  "entry": "entry",
  "exit": "exit"
}
"#;

/// A remote composed call whose inner answer arrives after its timeout has
/// reported: the trace carries the timeout and nothing else, and stdout
/// prints nothing — one outcome per call; the late outcome is cleanup only
/// (finding 4, 0014).
#[test]
fn a_remote_composed_call_never_answers_after_its_timeout() {
    let temp = Temp::new("late-graph");
    let inner = temp.write("inner.network.json", LATE_INNER);
    let net = temp.write(
        "net.json",
        r#"{
  "version": 0,
  "name": "outer-late",
  "neurons": [
    {"id": "src", "description": "in", "source": true},
    {"id": "graph", "description": "a whole network", "network": "inner.network.json", "timeout": 500}
  ],
  "links": [{"from": "src", "to": "graph"}]
}
"#,
    );
    let inputs = temp.write("inputs.jsonl", INPUTS);
    let port = free_port();
    let _peer = start_worker(port, TOKEN, "b", &[], &["--network", inner.to_str().expect("a path")]);
    let peers = temp.write("peers.json", &peers_text(port, TOKEN, "{\"graph\": \"b\"}"));
    let out = run(
        &temp,
        &net,
        &inputs,
        &temp.path("trace.json"),
        &["--peers", peers.to_str().expect("a path")],
        &[],
    );
    assert!(out.status.success(), "the run failed: {}", stderr(&out));
    let trace = std::fs::read_to_string(temp.path("trace.json")).expect("the trace");
    assert!(trace.contains("\"code\":\"timeout\""), "the timeout is reported: {trace}");
    assert!(!trace.contains("\"type\":\"answer\""), "the answer came after the timeout: {trace}");
    assert!(!trace.contains("\"late\""), "the late answer is in the trace: {trace}");
    assert_eq!(stdout(&out), "", "the late answer printed: {}", stdout(&out));
}

// -- A cancelled call never runs (finding 1, 0014) ---------------------------

/// When a cancel reaches the worker, in which order it met the call.
#[derive(Debug, Clone, Copy)]
enum CancelWhen {
    /// The cancel is on the wire before the call: the worker must not clear it
    /// when it takes the call.
    Before,
    /// The call and the cancel went out together, the call first: the program
    /// is stopped while it runs, before it can write anything.
    With,
}

/// One raw call on the wire (the audit's probe shape): a handshake, then a
/// cancel and a call for id 1 in the named order. The called program sleeps
/// two seconds and writes its marker, so a run that happened is seen both in
/// the file and in the reply's kind. Returns the reply's outcome kind.
fn raw_cancelled_call(temp: &Temp, port: u16, marker: &str, when: CancelWhen) -> String {
    let mut sock = TcpStream::connect(("127.0.0.1", port)).expect("the peer accepts");
    sock.set_read_timeout(Some(std::time::Duration::from_secs(30)))
        .expect("a read timeout");
    let mut reader = BufReader::new(sock.try_clone().expect("a second handle"));
    let hello = Obj::new()
        .str("type", "hello")
        .int("v", 1)
        .str("peer", "t")
        .str("token", TOKEN)
        .build();
    sock.write_all(format!("{}\n", json::write(&hello)).as_bytes())
        .expect("the hello goes out");
    let mut reply = String::new();
    reader.read_line(&mut reply).expect("the handshake replies");
    let call = Obj::new()
        .str("type", "call")
        .int("id", 1)
        .str("node", "probe")
        .set(
            "argv",
            Value::Arr(vec![
                Value::Str("/bin/sh".into()),
                Value::Str("-c".into()),
                Value::Str(format!("sleep 2; printf ran > {}", marker)),
            ]),
        )
        .set("cwd", Value::Str(temp.dir.to_string_lossy().to_string()))
        .set("env", Value::Arr(Vec::new()))
        .str("input", "{}")
        .int("timeout", 20000)
        .build();
    let cancel = Obj::new().str("type", "cancel").int("id", 1).build();
    let cancel_line = format!("{}\n", json::write(&cancel));
    let call_line = format!("{}\n", json::write(&call));
    match when {
        CancelWhen::Before => {
            sock.write_all(cancel_line.as_bytes()).expect("the cancel goes out");
            sock.write_all(call_line.as_bytes()).expect("the call goes out");
        }
        CancelWhen::With => {
            let mut both = call_line;
            both.push_str(&cancel_line);
            sock.write_all(both.as_bytes()).expect("the lines go out");
        }
    }
    let mut done = String::new();
    reader.read_line(&mut done).expect("the call replies");
    let done = json::parse(done.trim()).expect("the reply is JSON");
    done.get("out")
        .and_then(|o| o.get("kind"))
        .and_then(Value::as_str)
        .unwrap_or("no kind")
        .to_string()
}

/// A cancel is a decision about a call id, never cleared (0014 finding 1): a
/// cancel that reaches the worker before (or with) its call stops that call
/// from running, whatever order the wire gave the two.
#[test]
fn a_cancelled_peer_call_never_runs() {
    let temp = Temp::new("cancel-race");
    let port = free_port();
    let _peer = start_worker(port, TOKEN, "b", &[], &[]);
    for (marker, when) in [("ran-before.txt", CancelWhen::Before), ("ran-with.txt", CancelWhen::With)] {
        let kind = raw_cancelled_call(&temp, port, marker, when);
        assert_ne!(kind, "answer", "{:?}: the cancelled call answered: {kind}", when);
        std::thread::sleep(std::time::Duration::from_millis(600));
        assert!(!temp.path(marker).exists(), "{:?}: the cancelled call wrote its marker", when);
    }
}

/// A call's timeout is the caller's to report. A hosted graph that counted it
/// too said `inner` for it, and now and then got there first.
#[test]
fn a_hosted_graph_leaves_the_timeout_to_its_caller() {
    let temp = Temp::new("graph-deadline");
    let inner = temp.write(
        "inner.network.json",
        r#"{"version": 0, "name": "hangs",
  "neurons": [{"id": "only", "run": ["/bin/sleep", "30"], "timeout": 20000}],
  "links": [], "entry": "only", "exit": "only"}"#,
    );
    let port = free_port();
    let _peer = start_worker(port, TOKEN, "b", &[], &["--network", inner.to_str().expect("a path")]);
    let mut sock = TcpStream::connect(("127.0.0.1", port)).expect("the peer accepts");
    let mut reader = BufReader::new(sock.try_clone().expect("a second handle"));
    let mut send = |v: Value| {
        sock.write_all(format!("{}\n", json::write(&v)).as_bytes())
            .expect("a line goes out")
    };
    let hello = Obj::new().str("type", "hello").int("v", 1).str("peer", "t").str("token", TOKEN);
    send(hello.build());
    let mut line = String::new();
    reader.read_line(&mut line).expect("the handshake replies");
    let call = Obj::new()
        .str("type", "call")
        .int("id", 1)
        .str("node", "graph")
        .set("graph", Value::Bool(true));
    send(call.str("input", "{}").int("timeout", 200).build());
    let wait = |ms| Some(std::time::Duration::from_millis(ms));
    reader.get_ref().set_read_timeout(wait(1500)).expect("a read timeout");
    let mut early = String::new();
    assert!(reader.read_line(&mut early).is_err(), "the graph answered for the timeout: {early}");
    send(Obj::new().str("type", "cancel").int("id", 1).build());
    reader.get_ref().set_read_timeout(wait(10_000)).expect("a read timeout");
    let mut done = String::new();
    reader.read_line(&mut done).expect("the cancel ends the call");
    assert!(done.contains("\"kind\":\"signal\""), "{done}");
}

// -- A serve hosted on a peer (P1: the last call kind, decision 0013) --------

/// One serve neuron on `tests/progs/serve.py`: `delay` ms answers, and the
/// ready's `maxInflight` of 2 is the program's word (3.2), not a file field.
fn serve_net(delay: u64, timeout: u64) -> String {
    format!(
        r#"{{
  "version": 0,
  "name": "peer-serve",
  "neurons": [
    {{"id": "src", "description": "in", "source": true}},
    {{"id": "s", "description": "a served neuron", "serve": ["python3", "{}", "{}"], "timeout": {}}}
  ],
  "links": [{{"from": "src", "to": "s"}}]
}}
"#,
        progs("serve.py"),
        delay,
        timeout
    )
}

/// A serve placed on a peer starts there: the driver sends its serve start
/// over the wire, the peer spawns the process and answers ready, and the
/// served call's answer is the one the local run gives — same stdout, the
/// same events (ids renormalised by first appearance, CONFORMANCE 8.3; the
/// wall-clock `t` zeroed).
///
/// The wire's relay loop never sleeps holding the serve host's mutex: a first
/// cut polled with a 50 ms tick inside the lock, the relay re-acquired within
/// microseconds of letting go, and the wire reader's own l1_send starved
/// behind it for up to 33 s (observed) — the call died on its timeout while
/// the relay kept its turn. A millisecond tick and a lock-free sleep let the
/// reader through; the answer now crosses within its own milliseconds.
#[test]
fn a_serve_on_a_peer_answers_like_a_local_one() {
    let temp = Temp::new("peer-serve");
    let net = temp.write("net.json", &serve_net(10, 5000));
    let inputs = temp.write("inputs.jsonl", "{\"at\": 0, \"source\": \"src\", \"payload\": {\"n\": 2}}\n");
    let local = run(&temp, &net, &inputs, &temp.path("local.json"), &[], &[]);
    assert!(local.status.success(), "the local run failed: {}", stderr(&local));
    assert_eq!(stdout(&local).trim(), "{\"n\":4}");

    let port = free_port();
    let _peer = start_worker(port, TOKEN, "b", &[], &["--serve"]);
    let peers = temp.write("peers.json", &peers_text(port, TOKEN, "{\"s\": \"b\"}"));
    let remote = run(
        &temp,
        &net,
        &inputs,
        &temp.path("remote.json"),
        &["--peers", peers.to_str().expect("a path")],
        &[],
    );
    assert!(remote.status.success(), "the peer run failed: {}", stderr(&remote));
    assert_eq!(stdout(&local), stdout(&remote), "the answers differ");
    let a = events(&temp.path("local.json"));
    let b = events(&temp.path("remote.json"));
    assert_eq!(a.len(), b.len(), "the event counts differ: {:?} vs {:?}", a, b);
    for (i, (x, y)) in a.iter().zip(&b).enumerate() {
        assert!(
            x.deep_eq(y),
            "event {} differs:\n  local: {}\n  peer:  {}",
            i,
            json::write(x),
            json::write(y)
        );
    }
}

/// A wire with nothing to carry is not a dead one: a call that takes longer
/// than the handshake may (5 s), and a serve that sits idle as long, go on.
#[test]
fn a_serve_on_a_peer_may_be_silent_for_longer_than_a_handshake() {
    let temp = Temp::new("peer-serve-silent");
    let net = temp.write(
        "net.json",
        &format!(
            r#"{{
  "version": 0,
  "name": "silent",
  "neurons": [
    {{"id": "src", "description": "in", "source": true}},
    {{"id": "slow", "description": "answers late", "serve": ["python3", "{}", "6500"], "timeout": 20000}},
    {{"id": "idle", "description": "counts its calls", "serve": ["python3", "{}"], "timeout": 20000}}
  ],
  "links": [{{"from": "src", "to": "slow"}}, {{"from": "src", "to": "idle"}}]
}}
"#,
            progs("serve.py"),
            progs("counter_serve.py")
        ),
    );
    let inputs = temp.write(
        "inputs.jsonl",
        "{\"at\": 0, \"source\": \"src\", \"payload\": {\"n\": 1}}\n{\"at\": 6000, \"source\": \"src\", \"payload\": {\"n\": 2}}\n",
    );
    let port = free_port();
    let _peer = start_worker(port, TOKEN, "b", &[], &["--serve"]);
    let peers = temp.write("peers.json", &peers_text(port, TOKEN, "{\"slow\": \"b\", \"idle\": \"b\"}"));
    let trace = temp.path("trace.json");
    let remote = run(&temp, &net, &inputs, &trace, &["--peers", peers.to_str().expect("a path")], &[]);
    assert!(remote.status.success(), "the peer run failed: {}", stderr(&remote));
    let out = stdout(&remote);
    for answer in ["{\"n\":2}", "{\"n\":4}", "{\"count\":1}", "{\"count\":2}"] {
        assert!(out.contains(answer), "no {answer}: {out}");
    }
    let troubles: Vec<Value> = events(&trace)
        .into_iter()
        .filter(|e| ["error", "note"].contains(&field(e, "type")))
        .collect();
    assert!(troubles.is_empty(), "{troubles:?}");
}

/// A driver that has stopped reading cannot be told anything, so the worker
/// ends the connection and the program with it, whatever the driver does.
#[test]
fn a_serve_whose_driver_stops_reading_is_stopped() {
    let temp = Temp::new("peer-serve-deaf");
    let pid_file = temp.path("pid");
    let port = free_port();
    let _peer = start_worker(port, TOKEN, "b", &[], &["--serve"]);
    let (mut sock, mut reader) = wire(port);
    let start = Obj::new()
        .str("type", "serve_start")
        .str("node", "s")
        .set(
            "argv",
            Value::Arr(
                ["python3", &progs("serve_flood.py"), pid_file.to_str().expect("a path")]
                    .iter()
                    .map(|a| Value::Str(a.to_string()))
                    .collect(),
            ),
        )
        .set("env", Value::Arr(Vec::new()))
        .str("hello", "{}")
        .build();
    line(&mut sock, &json::write(&start));
    let mut ok = String::new();
    reader.read_line(&mut ok).expect("the start is answered");
    assert!(ok.contains("\"ok\":true"), "{ok}");
    // Nothing is read from here on; the connection stays open. The worker's
    // write gives up once the socket has taken nothing for 5 s (about 15 s in
    // all, as the buffers fill), and the program has 2 s to end by itself.
    let mut pid = String::new();
    let mut gone = false;
    for _ in 0..600 {
        std::thread::sleep(std::time::Duration::from_millis(100));
        pid = std::fs::read_to_string(&pid_file).unwrap_or_default();
        let alive = |pid: &str| {
            Command::new("/bin/kill")
                .args(["-0", pid])
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
        };
        if !pid.is_empty() && !alive(&pid) {
            gone = true;
            break;
        }
    }
    if !gone && !pid.is_empty() {
        let _ = Command::new("/bin/kill").args(["-9", &pid]).status();
    }
    drop(sock);
    assert!(gone, "the program is still up after 60 s");
}

/// Slots cross the wire the same way they hold locally: the ready's
/// `maxInflight` of 2 rides the relayed ready line, three calls of 1 s
/// arrive 250 ms apart — two run, the third queues — and all three answer in
/// the local run's order, with the local run's events (3.2). The second
/// answers 750 ms before the third: room for a busy machine (the CI Mac put
/// them the other way round when the calls were 200 ms and 50 ms apart).
#[test]
fn a_peer_serve_enforces_its_ready_across_the_wire() {
    let temp = Temp::new("peer-serve-queue");
    let net = temp.write("net.json", &serve_net(1000, 8000));
    let inputs = temp.write(
        "inputs.jsonl",
        "{\"at\": 0, \"source\": \"src\", \"payload\": {\"n\": 1}}\n\
         {\"at\": 250, \"source\": \"src\", \"payload\": {\"n\": 2}}\n\
         {\"at\": 500, \"source\": \"src\", \"payload\": {\"n\": 3}}\n",
    );
    let local = run(&temp, &net, &inputs, &temp.path("local.json"), &[], &[]);
    assert!(local.status.success(), "the local run failed: {}", stderr(&local));
    assert_eq!(stdout(&local).lines().count(), 3, "{}", stdout(&local));

    let port = free_port();
    let _peer = start_worker(port, TOKEN, "b", &[], &["--serve"]);
    let peers = temp.write("peers.json", &peers_text(port, TOKEN, "{\"s\": \"b\"}"));
    let remote = run(
        &temp,
        &net,
        &inputs,
        &temp.path("remote.json"),
        &["--peers", peers.to_str().expect("a path")],
        &[],
    );
    assert!(remote.status.success(), "the peer run failed: {}", stderr(&remote));
    assert_eq!(stdout(&local), stdout(&remote), "the answers differ");
    let a = events(&temp.path("local.json"));
    let b = events(&temp.path("remote.json"));
    assert_eq!(a.len(), b.len(), "the event counts differ: {:?} vs {:?}", a, b);
    for (i, (x, y)) in a.iter().zip(&b).enumerate() {
        assert!(
            x.deep_eq(y),
            "event {} differs:\n  local: {}\n  peer:  {}",
            i,
            json::write(x),
            json::write(y)
        );
    }
}

/// A line that is not UTF-8 is junk on a peer as it is here (3.2): the worker
/// judged the program's bytes, and its verdict crosses the wire, so the text
/// with the byte replaced is read neither as an answer nor as a `ready`.
#[test]
fn a_peer_serve_line_that_is_not_utf8_is_junk() {
    let temp = Temp::new("peer-serve-utf8");
    let inputs = temp.write(
        "inputs.jsonl",
        "{\"at\": 0, \"source\": \"src\", \"payload\": \"bad\"}\n\
         {\"at\": 500, \"source\": \"src\", \"payload\": \"good\"}\n",
    );
    for mode in ["answer", "ready"] {
        let text = serve_net(0, 5000).replace("serve.py\", \"0\"", &format!("serve_utf8.py\", \"{mode}\""));
        assert!(text.contains("serve_utf8.py"), "{text}");
        let net = temp.write("net.json", &text);
        let local = run(&temp, &net, &inputs, &temp.path("local.json"), &[], &[]);
        let port = free_port();
        let _peer = start_worker(port, TOKEN, "b", &[], &["--serve"]);
        let peers = temp.write("peers.json", &peers_text(port, TOKEN, "{\"s\": \"b\"}"));
        let placed = ["--peers", peers.to_str().expect("a path")];
        let remote = run(&temp, &net, &inputs, &temp.path("remote.json"), &placed, &[]);
        if mode == "ready" {
            assert!(!local.status.success(), "a bad ready started the local run");
            assert!(!remote.status.success(), "a bad ready started the peer's run");
            continue;
        }
        assert_eq!(stdout(&local), "\u{e9}\n", "{}", stderr(&local));
        assert_eq!(stdout(&remote), "\u{e9}\n", "{}", stderr(&remote));
        let kinds = |name: &str| -> Vec<(String, String)> {
            let word = |e: &Value, k: &str| e.get(k).and_then(Value::as_str).unwrap_or("").to_string();
            events(&temp.path(name))
                .iter()
                .map(|e| (word(e, "type"), word(e, "code")))
                .collect()
        };
        assert_eq!(kinds("local.json"), kinds("remote.json"));
        assert!(kinds("remote.json").contains(&("error".into(), "junk".into())));
    }
}

/// The mode-mismatch trap the hello already names for program and graph: a
/// serve placement on a worker that cannot host one refuses at the handshake
/// with its own wording, before any neuron of the run could have answered.
#[test]
fn a_serve_node_needs_a_serve_peer() {
    let temp = Temp::new("peer-serve-mode");
    let net = temp.write("net.json", &serve_net(10, 5000));
    let inputs = temp.write("inputs.jsonl", "{\"at\": 0, \"source\": \"src\", \"payload\": {\"n\": 1}}\n");
    let port = free_port();
    // A worker that runs programs; the placement asks it to host a serve.
    let _peer = start_worker(port, TOKEN, "b", &[], &[]);
    let peers = temp.write("peers.json", &peers_text(port, TOKEN, "{\"s\": \"b\"}"));
    let out = run(
        &temp,
        &net,
        &inputs,
        &temp.path("trace.json"),
        &["--peers", peers.to_str().expect("a path")],
        &[],
    );
    assert!(!out.status.success(), "a serve on a program worker must refuse the run");
    let err = stderr(&out);
    assert!(err.contains("failed its first start"), "{}", err);
    assert!(
        err.contains("speaks as a program peer, and this serve needs a serve peer"),
        "{}",
        err
    );
}

/// `start_serves` waits for a ready; a peer that takes the handshake and
/// never answers its serve start is a start failure by the neuron's deadline
/// (finding 5, 0014): the run refuses there — it never hangs the run.
#[test]
fn a_serve_peer_that_never_answers_its_start_fails_by_the_deadline() {
    let temp = Temp::new("peer-serve-silent");
    let net = temp.write("net.json", &serve_net(10, 400));
    let inputs = temp.write("inputs.jsonl", "{\"at\": 0, \"source\": \"src\", \"payload\": {\"n\": 1}}\n");
    // The fake peer: the handshake is answered (as a serve host), the serve
    // start that follows is taken and never answered.
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("the fake peer listens");
    let port = listener.local_addr().expect("a port").port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { continue };
            let mut line = String::new();
            let _ = std::io::BufRead::read_line(&mut std::io::BufReader::new(&mut s), &mut line);
            let _ = s.write_all(b"{\"type\":\"hello\",\"v\":1,\"peer\":\"b\",\"mode\":\"serve\",\"ok\":true}\n");
            let _ = s.flush();
            std::thread::sleep(std::time::Duration::from_secs(30));
        }
    });
    let peers = temp.write("peers.json", &peers_text(port, TOKEN, "{\"s\": \"b\"}"));
    let started = std::time::Instant::now();
    let out = run(
        &temp,
        &net,
        &inputs,
        &temp.path("trace.json"),
        &["--peers", peers.to_str().expect("a path")],
        &[],
    );
    let took = started.elapsed();
    assert!(!out.status.success(), "a serve that never starts must refuse the run");
    let err = stderr(&out);
    assert!(err.contains("failed its first start"), "{}", err);
    assert!(err.contains("no ready within 400 ms"), "{}", err);
    assert!(
        took < std::time::Duration::from_millis(5000),
        "the run took {:?}, so the start waited for patience instead of the deadline",
        took
    );
}

/// A live run of `src -> s`, where `s` is a counting serve placed on the peer
/// at `port`: its input and its answers, and the stream it writes.
struct Outage {
    child: Child,
    stdin: std::process::ChildStdin,
    answers: std::sync::mpsc::Receiver<String>,
    stream: PathBuf,
}

impl Outage {
    fn start(temp: &Temp, port: u16, timeout: u64) -> Outage {
        Outage::of(temp, port, timeout, &format!(r#""{}""#, progs("counter_serve.py")))
    }
    /// `args` are the arguments of python3, as JSON.
    fn of(temp: &Temp, port: u16, timeout: u64, args: &str) -> Outage {
        let net = temp.write(
            "net.json",
            &format!(
                r#"{{"version": 0, "name": "outage", "neurons": [{{"id": "src", "source": true}}, {{"id": "s", "serve": ["python3", {args}], "timeout": {timeout}}}], "links": [{{"from": "src", "to": "s"}}]}}"#
            ),
        );
        let peers = temp.write("peers.json", &peers_text(port, TOKEN, "{\"s\": \"b\"}"));
        let stream = temp.path("stream.jsonl");
        let mut child = Command::new(engine())
            .arg("run")
            .arg(&net)
            .args(["--inputs", "-", "--ping", "500", "--peers"])
            .arg(&peers)
            .arg("--stream")
            .arg(&stream)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("the run starts");
        let stdin = child.stdin.take().expect("stdin");
        let out = child.stdout.take().expect("stdout");
        let (tx, answers) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for text in BufReader::new(out).lines().map_while(Result::ok) {
                let _ = tx.send(text);
            }
        });
        Outage {
            child,
            stdin,
            answers,
            stream,
        }
    }
    fn say(&mut self) {
        line(&mut self.stdin, r#"{"source": "src", "payload": {}}"#);
    }
    fn answer(&self, within_ms: u64) -> Option<String> {
        self.answers.recv_timeout(std::time::Duration::from_millis(within_ms)).ok()
    }
    /// An answer within 20 s, asked for again and again.
    fn answers_again(&mut self) -> bool {
        (0..20).any(|_| {
            self.say();
            self.answer(1000).is_some()
        })
    }
    fn events(&self) -> Vec<Value> {
        stream_until(&self.stream, "signal", 0)
    }
}

impl Drop for Outage {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A peer that is away is not a program that does not start: however long it
/// takes, the neuron is back when the peer is. An input waits for that as
/// long as the neuron's `timeout`, and then fails, never started.
#[test]
fn a_serve_is_back_when_its_peer_is() {
    let temp = Temp::new("outage");
    let port = free_port();
    let peer = start_worker(port, TOKEN, "b", &[], &["--serve"]);
    let mut live = Outage::start(&temp, port, 5000);
    live.say();
    assert_eq!(live.answer(10_000).as_deref(), Some("{\"count\":1}"));
    drop(peer);
    std::thread::sleep(std::time::Duration::from_millis(500));
    live.say();
    // Long enough for far more than five attempts to reach it.
    std::thread::sleep(std::time::Duration::from_millis(8000));
    let seen = live.events();
    let errors: Vec<&Value> = seen.iter().filter(|e| field(e, "type") == "error").collect();
    assert_eq!(errors.len(), 1, "{seen:?}");
    assert_eq!(field(errors[0], "code"), "start");
    assert!(
        field(errors[0], "message").starts_with("neuron failed to start: peer b"),
        "{errors:?}"
    );
    let at = |e: &Value| e.get("t").and_then(Value::as_i64).expect("a time");
    let asked = seen
        .iter()
        .filter(|e| field(e, "type") == "signal")
        .map(at)
        .max()
        .expect("two signals");
    let waited = at(errors[0]) - asked;
    assert!((4900..5900).contains(&waited), "it waited {waited} ms");

    // The peer is back, with an input already waiting for it.
    live.say();
    let _peer = start_worker(port, TOKEN, "b", &[], &["--serve"]);
    assert_eq!(live.answer(10_000).as_deref(), Some("{\"count\":1}"), "a new process answers");
    live.say();
    assert_eq!(live.answer(3000).as_deref(), Some("{\"count\":2}"), "and goes on");
    // One note as the engine lost it and tried again, one as it was back.
    let notes = live.events().iter().filter(|e| field(e, "what") == "restart").count();
    assert_eq!(notes, 2, "{:?}", live.events());
    assert!(live.events().iter().all(|e| field(e, "what") != "term"), "{:?}", live.events());
}

/// Forwards to a port until it is told to be `silent`: then it takes every
/// byte and every connection and passes nothing on, as a link that is down.
fn link(to: u16, silent: std::sync::Arc<std::sync::atomic::AtomicBool>) -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("the link listens");
    let port = listener.local_addr().expect("its address").port();
    std::thread::spawn(move || {
        let mut held = Vec::new();
        for a in listener.incoming().map_while(Result::ok) {
            if silent.load(Ordering::SeqCst) {
                held.push(a);
                continue;
            }
            let Ok(b) = TcpStream::connect(("127.0.0.1", to)) else { continue };
            for (from, into) in [(&a, &b), (&b, &a)] {
                let (mut from, mut into) = (from.try_clone().expect("a clone"), into.try_clone().expect("a clone"));
                let silent = silent.clone();
                std::thread::spawn(move || {
                    let mut buf = [0u8; 4096];
                    while let Ok(n) = std::io::Read::read(&mut from, &mut buf) {
                        if silent.load(Ordering::SeqCst) {
                            if n == 0 {
                                return;
                            }
                            continue;
                        }
                        if n == 0 || into.write_all(&buf[..n]).is_err() {
                            let _ = into.shutdown(std::net::Shutdown::Both);
                            return;
                        }
                    }
                });
            }
        }
    });
    port
}

/// The same over a link that goes silent: no connection is refused or closed,
/// so every attempt ends by its own limit.
#[test]
fn a_serve_is_back_when_its_silent_link_is() {
    let temp = Temp::new("silent-link");
    let port = free_port();
    let _peer = start_worker(port, TOKEN, "b", &[], &["--serve"]);
    let silent = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut live = Outage::start(&temp, link(port, silent.clone()), 1000);
    live.say();
    assert_eq!(live.answer(10_000).as_deref(), Some("{\"count\":1}"));
    silent.store(true, Ordering::SeqCst);
    // The fifth attempt in a row used to fail the neuron after about 9 s.
    std::thread::sleep(std::time::Duration::from_millis(13_000));
    silent.store(false, Ordering::SeqCst);
    assert!(live.answers_again(), "{:?}", live.events());
}

/// `bad_link.py` in front of a port.
struct BadLink {
    child: Child,
    port: u16,
}

impl BadLink {
    fn to(port: u16) -> BadLink {
        let mut child = Command::new("python3")
            .arg(progs("bad_link.py"))
            .arg(port.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("the link starts");
        let mut text = String::new();
        let mut out = BufReader::new(child.stdout.take().expect("stdout"));
        out.read_line(&mut text).expect("its port");
        BadLink {
            child,
            port: text.trim().parse().expect("a port"),
        }
    }
    fn is(&mut self, state: &str) {
        line(self.child.stdin.as_mut().expect("stdin"), state);
    }
}

impl Drop for BadLink {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// An input that waited for a peer that was away, and was answered once it was
/// back, leaves the end of its wait behind. By then a live run has let the
/// call's record go: the engine used to look it up all the same, and died.
#[test]
fn the_end_of_a_wait_that_is_over_does_nothing() {
    let temp = Temp::new("wait-over");
    let port = free_port();
    let peer = start_worker(port, TOKEN, "b", &[], &["--serve"]);
    let mut live = Outage::start(&temp, port, 4000);
    assert!(live.answers_again());
    drop(peer);
    std::thread::sleep(std::time::Duration::from_millis(500));
    live.say();
    std::thread::sleep(std::time::Duration::from_millis(500));
    let _peer = start_worker(port, TOKEN, "b", &[], &["--serve"]);
    assert!(live.answer(10_000).is_some(), "{:?}", live.events());
    std::thread::sleep(std::time::Duration::from_millis(4500));
    assert_eq!(live.child.try_wait().expect("its state"), None, "the run died: {:?}", live.events());
    assert!(live.answers_again(), "{:?}", live.events());
}

/// An attempt the engine gave up while it was still connecting gets through
/// when the link is back: it must not start a program nobody would end.
#[test]
fn an_attempt_given_up_starts_nothing_later() {
    let temp = Temp::new("given-up");
    let port = free_port();
    let _peer = start_worker(port, TOKEN, "b", &[], &["--serve"]);
    let mut bad = BadLink::to(port);
    let log = temp.path("log");
    // A `timeout` far below the 5 s an attempt may take to connect.
    let args = format!(r#""{}", "{}""#, progs("serve_log.py"), log.display());
    let mut live = Outage::of(&temp, bad.port, 500, &args);
    assert!(live.answers_again());
    std::thread::sleep(std::time::Duration::from_millis(1100));
    bad.is("down");
    std::thread::sleep(std::time::Duration::from_millis(7000));
    bad.is("up");
    assert!(live.answers_again(), "{:?}", live.events());
    std::thread::sleep(std::time::Duration::from_millis(6000));
    // A stall on a busy machine can end the program and start it again, with
    // none running in between: it is counted just after it answered. One that
    // nobody ends is there at every try, beside the one that answers.
    let mut text = String::new();
    let alone = (0..5).any(|_| {
        assert!(live.answers_again(), "{:?}", live.events());
        text = std::fs::read_to_string(&log).expect("the log");
        let count = |what: &str| text.lines().filter(|l| *l == what).count();
        count("start") == count("end") + 1
    });
    assert!(alone, "{text}");
}

/// A connection lost soon after the start is the link's failure as well.
#[test]
fn a_serve_is_back_when_its_flapping_link_is() {
    let temp = Temp::new("flapping-link");
    let port = free_port();
    let _peer = start_worker(port, TOKEN, "b", &[], &["--serve"]);
    let mut bad = BadLink::to(port);
    let mut live = Outage::start(&temp, bad.port, 3000);
    assert!(live.answers_again());
    bad.is("flap");
    // The fifth short life in a row used to fail the neuron after about 6 s.
    std::thread::sleep(std::time::Duration::from_millis(11_000));
    bad.is("up");
    assert!(live.answers_again(), "{:?}", live.events());
}

/// What a program on a peer left behind does not outlive its call there either.
#[test]
fn a_level_0_child_does_not_outlive_its_call_on_a_peer() {
    let temp = Temp::new("peer-leftover");
    let port = free_port();
    let _peer = start_worker(port, TOKEN, "b", &[], &[]);
    let pids = temp.path("pids");
    let net = temp.write(
        "net.json",
        &format!(
            r#"{{"version": 0, "name": "left", "neurons": [{{"id": "src", "source": true}}, {{"id": "s", "run": ["python3", "{}", "{}", "0"]}}], "links": [{{"from": "src", "to": "s"}}]}}"#,
            progs("serve_leaves.py"),
            pids.display()
        ),
    );
    let inputs = temp.write("inputs.jsonl", "{\"at\": 0, \"source\": \"src\", \"payload\": 1}\n");
    let peers = temp.write("peers.json", &peers_text(port, TOKEN, "{\"s\": \"b\"}"));
    let trace = temp.path("trace.json");
    let out = run(&temp, &net, &inputs, &trace, &["--peers", peers.to_str().expect("a path")], &[]);
    assert!(out.status.success(), "{}", stderr(&out));
    let text = std::fs::read_to_string(&trace).expect("the trace");
    assert!(text.contains("\"answer\""), "{text}");
    let pid = std::fs::read_to_string(&pids).expect("the pids").trim().to_string();
    let kill = |what: &str| {
        let status = Command::new("/bin/kill").args([what, &pid]).stderr(Stdio::null()).status();
        status.expect("kill runs").success()
    };
    let gone = (0..100).any(|_| {
        std::thread::sleep(std::time::Duration::from_millis(10));
        !kill("-0")
    });
    if !gone {
        kill("-KILL");
    }
    assert!(gone, "the child outlived its call on the peer");
}

/// Unused today, kept for the next test that needs a live write: the same
/// helper the desk and http suites use.
#[allow(dead_code)]
fn line(stream: &mut impl Write, text: &str) {
    let _ = writeln!(stream, "{}", text);
}

// -- A restart, a cancel, a crash on a peer (P3: the serve lifecycle) --------

/// One serve neuron on `tests/progs/serve_crash.py`: its first start says
/// ready, then dies with a word on stderr; the restarted instance answers
/// like a working serve (a marker in the working directory marks the crashed
/// start, 3.2).
fn serve_crash_net(timeout: u64) -> String {
    format!(
        r#"{{
  "version": 0,
  "name": "peer-serve-crash",
  "neurons": [
    {{"id": "src", "description": "in", "source": true}},
    {{"id": "s", "description": "a served neuron", "serve": ["python3", "{}"], "timeout": {}}}
  ],
  "links": [{{"from": "src", "to": "s"}}]
}}
"#,
        progs("serve_crash.py"),
        timeout
    )
}

/// A crash mid-life reports honestly over the wire: the worker's `down`
/// carries the process's stderr head, the call fails with `crash` and that
/// word, the neuron restarts with the backoff (the restart note, 6.3), and
/// the restarted process answers the next call — the local run's trace, ids
/// renormalised (CONFORMANCE 8.3).
#[test]
fn a_peer_serve_crash_restarts_and_the_next_call_answers() {
    // Two working directories on purpose: `serve_crash.py` marks its crashed
    // start in the neuron's working directory, and the comparison runs the
    // same scenario twice — a crashed flag left by the local run's own
    // served process would make the peer run never crash at all.
    let local_temp = Temp::new("peer-serve-crash-local");
    let temp = Temp::new("peer-serve-crash");
    let net = serve_crash_net(10000);
    // The second input sits at 3000 ms — an order past the crash's ~100 ms
    // settle and the 200 ms restart backoff (the real suite's own wide
    // margins between scripted delays and call timeouts): at 300 ms the two
    // engines' orderings race the tie and a loaded machine can flip it.
    let inputs = temp.write(
        "inputs.jsonl",
        "{\"at\": 0, \"source\": \"src\", \"payload\": {\"n\": 1}}\n\
         {\"at\": 3000, \"source\": \"src\", \"payload\": {\"n\": 2}}\n",
    );
    let local_net = local_temp.write("net.json", &net);
    let local_inputs = local_temp.write(
        "inputs.jsonl",
        "{\"at\": 0, \"source\": \"src\", \"payload\": {\"n\": 1}}\n\
         {\"at\": 3000, \"source\": \"src\", \"payload\": {\"n\": 2}}\n",
    );

    let local = run(&local_temp, &local_net, &local_inputs, &local_temp.path("local.json"), &[], &[]);
    assert!(local.status.success(), "the local run failed: {}", stderr(&local));
    let local_trace = std::fs::read_to_string(local_temp.path("local.json")).expect("the trace was written");
    assert!(
        local_trace.contains("\"code\":\"crash\"") && local_trace.contains("the model went away"),
        "the crashed call's word: {}",
        local_trace
    );
    assert!(
        local_trace.contains("\"what\":\"restart\""),
        "the restart is counted: {}",
        local_trace
    );
    assert_eq!(
        count(&stdout(&local), "\"seen\":"),
        1,
        "the restarted serve answers once: {}",
        stdout(&local)
    );

    let net = temp.write("net.json", &net);
    let port = free_port();
    let _peer = start_worker(port, TOKEN, "b", &[], &["--serve"]);
    let peers = temp.write("peers.json", &peers_text(port, TOKEN, "{\"s\": \"b\"}"));
    let remote = run(
        &temp,
        &net,
        &inputs,
        &temp.path("remote.json"),
        &["--peers", peers.to_str().expect("a path")],
        &[],
    );
    assert!(remote.status.success(), "the peer run failed: {}", stderr(&remote));
    let trace = std::fs::read_to_string(temp.path("remote.json")).expect("the trace was written");
    assert!(
        trace.contains("\"code\":\"crash\"") && trace.contains("the model went away"),
        "the crash's word came over the wire: {}",
        trace
    );
    assert!(trace.contains("\"what\":\"restart\""), "the restart is counted: {}", trace);
    assert_eq!(
        count(&stdout(&remote), "\"seen\":"),
        1,
        "the restarted serve answers once: {}",
        stdout(&remote)
    );

    let a = events(&local_temp.path("local.json"));
    let b = events(&temp.path("remote.json"));
    assert_eq!(a.len(), b.len(), "the event counts differ: {:?} vs {:?}", a, b);
    for (i, (x, y)) in a.iter().zip(&b).enumerate() {
        assert!(
            x.deep_eq(y),
            "event {} differs:\n  local: {}\n  peer:  {}",
            i,
            json::write(x),
            json::write(y)
        );
    }
}

/// One serve neuron on `tests/progs/composed_serve.py` (the same program the
/// real suite's composed-cut test reads): `maxInflight` in its first
/// argument, `delay` in its second, and each `start`/`cancel`/`answer` it
/// sees recorded at `log` — the program's own word on what reached it.
fn serve_log_net(delay: u64, timeout: u64, log: &Path) -> String {
    format!(
        r#"{{
  "version": 0,
  "name": "peer-serve-cut",
  "neurons": [
    {{"id": "src", "description": "in", "source": true}},
    {{"id": "s", "description": "a served neuron", "serve": ["python3", "{}", "2", "{}", "{}"], "timeout": {}}}
  ],
  "links": [{{"from": "src", "to": "s"}}]
}}
"#,
        progs("composed_serve.py"),
        delay,
        log.to_string_lossy(),
        timeout
    )
}

/// The cancel line crosses the wire (3.2): a newer input on one key cuts the
/// running served call — the drop is running, the cancel note, and the peer's
/// program records `cancel` in its own log and answers quiet for the cut
/// reply, which frees the slot; the replacing call answers. A lost cancel
/// would show only as the program's own `answer` where `cancel` should be.
#[test]
fn a_cancel_line_reaches_a_served_call_on_a_peer() {
    let temp = Temp::new("peer-serve-cancel");
    let local = temp.path("local.cancels.log");
    let remote_log = temp.path("remote.cancels.log");
    let _ = std::fs::remove_file(&local);
    let _ = std::fs::remove_file(&remote_log);
    let local_net = temp.write("net-local.json", &serve_log_net(1500, 60000, &local));
    let remote_net = temp.write("net-remote.json", &serve_log_net(1500, 60000, &remote_log));
    let inputs = temp.write(
        "inputs.jsonl",
        "{\"at\": 0, \"source\": \"src\", \"payload\": {\"n\": 1}, \"replaces\": \"k\"}\n\
         {\"at\": 150, \"source\": \"src\", \"payload\": {\"n\": 2}, \"replaces\": \"k\"}\n",
    );

    let first = run(&temp, &local_net, &inputs, &temp.path("local.json"), &[], &[]);
    assert!(first.status.success(), "the local run failed: {}", stderr(&first));
    let said = std::fs::read_to_string(&local).unwrap_or_default();
    assert!(said.contains("\"what\":\"start\""), "the first call ran: {said}");
    assert!(said.contains("\"what\":\"cancel\""), "the local cut cancel: {said}");
    assert_eq!(
        count(&stdout(&first), "\"slow\":"),
        1,
        "the replacing call answers: {}",
        stdout(&first)
    );
    let trace = std::fs::read_to_string(temp.path("local.json")).expect("the trace was written");
    assert!(trace.contains("\"reason\":\"replaced\",\"phase\":\"running\""), "{}", trace);
    assert!(trace.contains("\"what\":\"cancel\""), "{}", trace);

    let port = free_port();
    let _peer = start_worker(port, TOKEN, "b", &[], &["--serve"]);
    let peers = temp.write("peers.json", &peers_text(port, TOKEN, "{\"s\": \"b\"}"));
    let second = run(
        &temp,
        &remote_net,
        &inputs,
        &temp.path("remote.json"),
        &["--peers", peers.to_str().expect("a path")],
        &[],
    );
    assert!(second.status.success(), "the peer run failed: {}", stderr(&second));
    let said = std::fs::read_to_string(&remote_log).unwrap_or_default();
    assert!(said.contains("\"what\":\"start\""), "the first call ran on the peer: {said}");
    assert!(
        said.contains("\"what\":\"cancel\""),
        "the cancel line crossed the wire — the program's own word: {said}"
    );
    let trace = std::fs::read_to_string(temp.path("remote.json")).expect("the trace was written");
    assert!(trace.contains("\"reason\":\"replaced\",\"phase\":\"running\""), "{}", trace);

    let a = events(&temp.path("local.json"));
    let b = events(&temp.path("remote.json"));
    assert_eq!(a.len(), b.len(), "the event counts differ: {:?} vs {:?}", a, b);
    for (i, (x, y)) in a.iter().zip(&b).enumerate() {
        assert!(
            x.deep_eq(y),
            "event {} differs:\n  local: {}\n  peer:  {}",
            i,
            json::write(x),
            json::write(y)
        );
    }
}

/// The outer network of the idle test: a short timeout on the hosted graph.
const OUTER_SHORT: &str = r#"{
  "version": 0,
  "name": "outer",
  "neurons": [
    {"id": "src", "description": "in", "source": true},
    {"id": "graph", "description": "a whole network", "network": "inner.network.json", "timeout": 1000}
  ],
  "links": [{"from": "src", "to": "graph"}]
}
"#;

/// A hosted graph that sat idle for longer than a call's timeout still gives
/// the next call its whole timeout: the call's clock starts when it arrives,
/// not when the graph last had something to do.
#[test]
fn a_hosted_graph_that_sat_idle_gives_the_next_call_its_whole_timeout() {
    let temp = Temp::new("graph-idle");
    let inner = temp.write("inner.network.json", INNER);
    let outer = temp.write("outer.network.json", OUTER_SHORT);
    let inputs = temp.write(
        "inputs.jsonl",
        "{\"at\": 0, \"source\": \"src\", \"payload\": {\"n\": 1}}\n{\"at\": 2500, \"source\": \"src\", \"payload\": {\"n\": 2}}\n",
    );
    let port = free_port();
    let _peer = start_worker(port, TOKEN, "b", &[], &["--network", inner.to_str().expect("a path")]);
    let peers = temp.write("peers.json", &peers_text(port, TOKEN, "{\"graph\": \"b\"}"));
    let out = run(
        &temp,
        &outer,
        &inputs,
        &temp.path("trace.json"),
        &["--peers", peers.to_str().expect("a path")],
        &[],
    );
    assert!(out.status.success(), "the run failed: {}", stderr(&out));
    let answers = stdout(&out);
    assert!(answers.contains("\"tagged\":{\"n\":1}"), "the first call: {answers}");
    assert!(answers.contains("\"tagged\":{\"n\":2}"), "the call after the idle gap: {answers}");
}

// -- A hosted graph's calls overlap (decision 0020, S4c) ---------------------

/// The outer network of the overlap tests.
const OUTER_MANY: &str = r#"{
  "version": 0,
  "name": "outer",
  "neurons": [
    {"id": "src", "description": "in", "source": true},
    {"id": "graph", "description": "a whole network", "network": "inner.network.json", "timeout": 20000}
  ],
  "links": [{"from": "src", "to": "graph"}]
}
"#;

/// A hosted graph whose one program logs when it began and when it ended, a
/// second apart: the log's order says whether two calls ran at once.
fn logging_inner(log: &Path) -> String {
    format!(
        r#"{{
  "version": 0,
  "name": "inner",
  "neurons": [
    {{"id": "entry", "description": "in", "run": ["/bin/cat"]}},
    {{"id": "exit", "description": "slow", "run": ["/bin/sh", "-c", "read line; echo begin >> {log}; sleep 1; echo end >> {log}; printf '{{\"did\":%s}}' \"$line\""]}}
  ],
  "links": [{{"from": "entry", "to": "exit"}}],
  "entry": "entry",
  "exit": "exit"
}}
"#,
        log = log.to_string_lossy(),
    )
}

/// Calls to a hosted graph overlap as traces do in a run: the second begins
/// before the first has ended, and each is answered with its own payload. A
/// graph that takes one call at a time is the lock this step removed.
#[test]
fn calls_to_a_hosted_graph_overlap() {
    let temp = Temp::new("graph-overlap");
    let log = temp.path("log.txt");
    let inner = temp.write("inner.network.json", &logging_inner(&log));
    let outer = temp.write("outer.network.json", OUTER_MANY);
    let inputs = temp.write(
        "inputs.jsonl",
        "{\"at\": 0, \"source\": \"src\", \"payload\": {\"n\": 1}}\n\
         {\"at\": 0, \"source\": \"src\", \"payload\": {\"n\": 2}}\n\
         {\"at\": 0, \"source\": \"src\", \"payload\": {\"n\": 3}}\n",
    );
    let port = free_port();
    let _peer = start_worker(port, TOKEN, "b", &[], &["--network", inner.to_str().expect("a path")]);
    let peers = temp.write("peers.json", &peers_text(port, TOKEN, "{\"graph\": \"b\"}"));
    let out = run(
        &temp,
        &outer,
        &inputs,
        &temp.path("trace.json"),
        &["--peers", peers.to_str().expect("a path")],
        &[],
    );
    assert!(out.status.success(), "the run failed: {}", stderr(&out));
    let answers = stdout(&out);
    for n in 1..=3 {
        assert!(
            answers.contains(&format!("{{\"did\":{{\"n\":{n}}}}}")),
            "call {n} was not answered with its own payload: {answers}"
        );
    }
    let lines: Vec<String> = std::fs::read_to_string(&log)
        .expect("the programs' log")
        .lines()
        .map(|l| l.to_string())
        .collect();
    assert_eq!(count(&lines.join("\n"), "begin"), 3, "three calls began: {lines:?}");
    assert_eq!(count(&lines.join("\n"), "end"), 3, "three calls ended: {lines:?}");
    assert_eq!(
        &lines[..3],
        ["begin", "begin", "begin"],
        "every call began before any ended; one at a time is begin, end, begin, end: {lines:?}"
    );
}

/// A cut of one call to a hosted graph (a newer signal on its key, 5.4) stops
/// that call's program and leaves the call beside it running to its answer.
#[test]
fn a_cut_of_one_hosted_call_leaves_the_other_running() {
    let temp = Temp::new("graph-cut-one");
    let log = temp.path("log.txt");
    let inner = temp.write("inner.network.json", &logging_inner(&log));
    let outer = temp.write("outer.network.json", OUTER_MANY);
    // Two calls on one key, so the second cuts the first while it sleeps, and
    // a third on no key that began beside the first and is never cut.
    let inputs = temp.write(
        "inputs.jsonl",
        "{\"at\": 0, \"source\": \"src\", \"payload\": {\"n\": 1}, \"replaces\": \"k\"}\n\
         {\"at\": 0, \"source\": \"src\", \"payload\": {\"n\": 2}}\n\
         {\"at\": 300, \"source\": \"src\", \"payload\": {\"n\": 3}, \"replaces\": \"k\"}\n",
    );
    let port = free_port();
    let _peer = start_worker(port, TOKEN, "b", &[], &["--network", inner.to_str().expect("a path")]);
    let peers = temp.write("peers.json", &peers_text(port, TOKEN, "{\"graph\": \"b\"}"));
    let out = run(
        &temp,
        &outer,
        &inputs,
        &temp.path("trace.json"),
        &["--peers", peers.to_str().expect("a path")],
        &[],
    );
    assert!(out.status.success(), "the run failed: {}", stderr(&out));
    let answers = stdout(&out);
    assert!(!answers.contains("{\"n\":1}"), "the cut call answered: {answers}");
    assert!(answers.contains("{\"did\":{\"n\":2}}"), "the call beside the cut one: {answers}");
    assert!(answers.contains("{\"did\":{\"n\":3}}"), "the call that cut it: {answers}");
    // The cut call's program was stopped in its sleep: three began, two ended.
    let text = std::fs::read_to_string(&log).expect("the programs' log");
    assert_eq!(count(&text, "begin"), 3, "three calls began: {text}");
    assert_eq!(count(&text, "end"), 2, "the cut call's program was stopped before its end: {text}");
}

/// A hosted graph whose inside settles with no reply from `exit` is quiet
/// (2.6 step 3), event for event what the same graph gives run locally.
#[test]
fn a_hosted_graph_that_is_quiet_is_quiet() {
    let temp = Temp::new("graph-quiet");
    let inner = temp.write(
        "inner.network.json",
        r#"{
  "version": 0,
  "name": "inner",
  "neurons": [
    {"id": "entry", "description": "in", "run": ["/bin/cat"]},
    {"id": "exit", "description": "says nothing", "run": ["/bin/sh", "-c", "read line; true"]}
  ],
  "links": [{"from": "entry", "to": "exit"}],
  "entry": "entry",
  "exit": "exit"
}
"#,
    );
    let outer = temp.write("outer.network.json", OUTER_MANY);
    let inputs = temp.write("inputs.jsonl", INPUTS);
    let local = run(&temp, &outer, &inputs, &temp.path("local.json"), &[], &[]);
    assert!(local.status.success(), "the local run failed: {}", stderr(&local));
    let port = free_port();
    let _peer = start_worker(port, TOKEN, "b", &[], &["--network", inner.to_str().expect("a path")]);
    let peers = temp.write("peers.json", &peers_text(port, TOKEN, "{\"graph\": \"b\"}"));
    let remote = run(
        &temp,
        &outer,
        &inputs,
        &temp.path("remote.json"),
        &["--peers", peers.to_str().expect("a path")],
        &[],
    );
    assert!(remote.status.success(), "the peer run failed: {}", stderr(&remote));
    let a = events(&temp.path("local.json"));
    let b = events(&temp.path("remote.json"));
    assert!(
        a.iter().any(|e| e.get("type").and_then(Value::as_str) == Some("quiet")),
        "the local run was not quiet: {a:?}"
    );
    assert_eq!(a.len(), b.len(), "the event counts differ: {:?} vs {:?}", a, b);
    for (i, (x, y)) in a.iter().zip(&b).enumerate() {
        assert!(
            x.deep_eq(y),
            "event {} differs:\n  local: {}\n  peer:  {}",
            i,
            json::write(x),
            json::write(y)
        );
    }
}

// -- A hosted file is fed, called, or both (decision 0020, S4c) ---------------

/// A connection to a peer after its handshake: the socket to write lines on
/// and a reader for the lines that come back.
fn wire(port: u16) -> (TcpStream, BufReader<TcpStream>) {
    let mut sock = TcpStream::connect(("127.0.0.1", port)).expect("the peer accepts");
    sock.set_read_timeout(Some(std::time::Duration::from_secs(30)))
        .expect("a read timeout");
    let mut reader = BufReader::new(sock.try_clone().expect("a second handle"));
    let hello = Obj::new()
        .str("type", "hello")
        .int("v", 1)
        .str("peer", "t")
        .str("token", TOKEN)
        .build();
    line(&mut sock, &json::write(&hello));
    let mut reply = String::new();
    reader.read_line(&mut reply).expect("the handshake replies");
    assert!(reply.contains("\"ok\":true"), "the handshake: {reply}");
    (sock, reader)
}

/// The events a worker has written to its stream, once `count` of them are
/// of `kind` (the worker writes as things happen, so the test waits).
fn stream_until(path: &Path, kind: &str, count: usize) -> Vec<Value> {
    let mut seen = Vec::new();
    for _ in 0..100 {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        seen = text
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| json::parse(l).expect("a stream line is JSON"))
            .collect();
        let have = seen.iter().filter(|e| e.get("type").and_then(Value::as_str) == Some(kind)).count();
        if have >= count {
            return seen;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    panic!("the stream never had {count} `{kind}` events: {seen:?}");
}

fn field<'a>(ev: &'a Value, name: &str) -> &'a str {
    ev.get(name).and_then(Value::as_str).unwrap_or("")
}

/// A file with a source and nothing to be called through.
const FED: &str = r#"{
  "version": 0,
  "name": "fed",
  "neurons": [
    {"id": "inbox", "description": "what arrives", "source": true},
    {"id": "tag", "description": "tags it", "run": ["/bin/sh", "-c", "read line; printf '{\"tagged\":%s}' \"$line\""]}
  ],
  "links": [{"from": "inbox", "to": "tag"}]
}
"#;

/// A file with a source and an `entry` and `exit`: fed and called.
const FED_AND_CALLED: &str = r#"{
  "version": 0,
  "name": "both",
  "neurons": [
    {"id": "inbox", "description": "what arrives", "source": true},
    {"id": "tag", "description": "tags it", "run": ["/bin/sh", "-c", "read line; printf '{\"tagged\":%s}' \"$line\""]}
  ],
  "links": [{"from": "inbox", "to": "tag"}],
  "entry": "tag",
  "exit": "tag"
}
"#;

/// A hosted file with a source is fed over the wire: an `inject` line is a
/// root signal at the source, with no reply, and the worker's own stream has
/// the trace it started, as a live run's stream would. A file with no `entry`
/// cannot be called, and says so.
#[test]
fn a_hosted_file_is_fed_at_its_source() {
    let temp = Temp::new("graph-fed");
    let file = temp.write("fed.network.json", FED);
    let stream = temp.path("stream.jsonl");
    let port = free_port();
    let _peer = start_worker(
        port,
        TOKEN,
        "b",
        &[],
        &[
            "--network",
            file.to_str().expect("a path"),
            "--stream",
            stream.to_str().expect("a path"),
        ],
    );
    let (mut sock, mut reader) = wire(port);
    line(&mut sock, r#"{"type":"inject","source":"inbox","payload":{"n":1}}"#);
    line(&mut sock, r#"{"type":"inject","source":"inbox","payload":{"n":2}}"#);
    let events = stream_until(&stream, "finished", 2);
    let kinds: Vec<&str> = events.iter().map(|e| field(e, "type")).collect();
    assert_eq!(count(&kinds.join(" "), "signal"), 2, "each injection is one signal: {kinds:?}");
    assert_eq!(count(&kinds.join(" "), "answer"), 2, "each was answered: {kinds:?}");
    assert!(
        events.iter().any(|e| field(e, "type") == "signal" && field(e, "from") == "inbox"),
        "the injection is a signal from the source: {events:?}"
    );
    let text = std::fs::read_to_string(&stream).expect("the stream");
    assert!(text.contains("{\"tagged\":{\"n\":1}}"), "the first answer: {text}");
    assert!(text.contains("{\"tagged\":{\"n\":2}}"), "the second answer: {text}");

    // Nothing came back for the injections; a call is answered that the file
    // has nothing to be called through.
    line(
        &mut sock,
        r#"{"type":"call","id":7,"node":"x","argv":[],"env":[],"input":"{}","timeout":5000}"#,
    );
    let mut done = String::new();
    reader.read_line(&mut done).expect("the call replies");
    let done = json::parse(done.trim()).expect("the reply is JSON");
    assert_eq!(
        done.get("id").and_then(Value::as_i64),
        Some(7),
        "the first line back is the call's: {done:?}"
    );
    assert_eq!(
        done.get("out").and_then(|o| o.get("kind")).and_then(Value::as_str),
        Some("inner"),
        "a file with no entry cannot be called: {done:?}"
    );
}

/// A hosted file waits for its next caller, so a serve process inside it that
/// dies while nothing runs is restarted, as in a live run.
#[test]
fn a_serve_in_a_hosted_file_that_dies_idle_is_restarted() {
    let temp = Temp::new("graph-idle-death");
    let file = temp.write(
        "once.network.json",
        &format!(
            r#"{{
  "version": 0,
  "name": "once",
  "neurons": [
    {{"id": "inbox", "description": "what arrives", "source": true}},
    {{"id": "once", "description": "one answer, then gone", "serve": ["python3", "{}"], "timeout": 20000}}
  ],
  "links": [{{"from": "inbox", "to": "once"}}]
}}
"#,
            progs("serve_once.py"),
        ),
    );
    let stream = temp.path("stream.jsonl");
    let port = free_port();
    let _peer = start_worker(
        port,
        TOKEN,
        "b",
        &[],
        &[
            "--network",
            file.to_str().expect("a path"),
            "--stream",
            stream.to_str().expect("a path"),
        ],
    );
    let (mut sock, _reader) = wire(port);
    line(&mut sock, r#"{"type":"inject","source":"inbox","payload":1}"#);
    stream_until(&stream, "answer", 1);
    std::thread::sleep(std::time::Duration::from_millis(1500));
    line(&mut sock, r#"{"type":"inject","source":"inbox","payload":2}"#);
    let events = stream_until(&stream, "answer", 2);
    let pids: Vec<String> = events
        .iter()
        .filter(|e| field(e, "type") == "answer")
        .map(|e| json::write(e.get("payload").expect("a payload")))
        .collect();
    assert_ne!(pids[0], pids[1], "a new process answers: {events:?}");
}

/// A worker whose stream can take no more goes on answering, and says so once
/// when there is room on its stderr, which nobody reads here until the end.
#[test]
fn a_worker_whose_stream_cannot_be_written_goes_on_answering() {
    let temp = Temp::new("graph-stream-full");
    let file = temp.write("both.network.json", FED_AND_CALLED);
    let port = free_port();
    // The file size limit stands in for a full disk.
    let mut child = Command::new("/bin/sh")
        .args(["-c", "trap '' XFSZ; ulimit -f 8; exec \"$0\" \"$@\""])
        .arg(engine())
        .args(["peer", "--listen", &format!("127.0.0.1:{port}"), "--token", TOKEN, "--network"])
        .arg(file)
        .arg("--stream")
        .arg(temp.path("stream.jsonl"))
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the peer starts");
    let stderr = child.stderr.take().expect("piped stderr");
    let mut worker = Worker {
        child,
        _stderr: BufReader::new(stderr),
        _home: None,
    };
    assert!(worker.stderr_line().contains("listening"));
    // Refused injections, on a connection of their own, fill the stderr.
    let (mut noise, _noise_reader) = wire(port);
    for _ in 0..3000 {
        line(&mut noise, r#"{"type":"inject","source":"inbox","at":1,"payload":1}"#);
    }
    std::thread::sleep(std::time::Duration::from_millis(500));
    let (mut sock, mut reader) = wire(port);
    sock.set_read_timeout(Some(std::time::Duration::from_secs(10)))
        .expect("a read timeout");
    let input = format!("{{\\\"pad\\\":\\\"{}\\\"}}", "x".repeat(1500));
    for id in 1..=12 {
        line(
            &mut sock,
            &format!(r#"{{"type":"call","id":{id},"node":"x","argv":[],"env":[],"input":"{input}","timeout":5000}}"#),
        );
        let mut done = String::new();
        reader
            .read_line(&mut done)
            .unwrap_or_else(|e| panic!("call {id} is not answered: {e}"));
        assert!(done.contains("\"answer\""), "{done}");
    }
    drop(noise);
    let message = loop {
        let l = worker.stderr_line();
        assert!(!l.is_empty(), "the worker ended");
        if l.contains("the stream") {
            break l;
        }
    };
    assert!(message.contains("the stream cannot be written"), "{message}");
}

/// One hosted file is both called and fed: the call is answered on the wire
/// with the first reply of `exit`, the injection is answered to nobody, and
/// the worker's stream has both traces, the call's from the caller's door.
#[test]
fn a_hosted_file_is_called_and_fed() {
    let temp = Temp::new("graph-both");
    let file = temp.write("both.network.json", FED_AND_CALLED);
    let stream = temp.path("stream.jsonl");
    let port = free_port();
    let _peer = start_worker(
        port,
        TOKEN,
        "b",
        &[],
        &[
            "--network",
            file.to_str().expect("a path"),
            "--stream",
            stream.to_str().expect("a path"),
        ],
    );
    let (mut sock, mut reader) = wire(port);
    line(&mut sock, r#"{"type":"inject","source":"inbox","payload":{"fed":1}}"#);
    line(
        &mut sock,
        r#"{"type":"call","id":3,"node":"x","argv":[],"env":[],"input":"{\"called\":1}","timeout":5000}"#,
    );
    let mut done = String::new();
    reader.read_line(&mut done).expect("the call replies");
    let done = json::parse(done.trim()).expect("the reply is JSON");
    let out = done.get("out").expect("an outcome");
    assert_eq!(out.get("kind").and_then(Value::as_str), Some("answer"), "the call: {done:?}");
    assert_eq!(
        json::write(out.get("payload").expect("a payload")),
        "{\"tagged\":{\"called\":1}}",
        "the call is answered with its own payload, not the injection's"
    );

    let events = stream_until(&stream, "finished", 2);
    let roots: Vec<&str> = events
        .iter()
        .filter(|e| field(e, "type") == "signal" && e.get("hops").and_then(Value::as_i64) == Some(0))
        .map(|e| field(e, "from"))
        .collect();
    assert!(roots.contains(&"inbox"), "a trace from the source: {events:?}");
    assert!(roots.contains(&"__call"), "a trace from the caller's door: {events:?}");
    let answers = events.iter().filter(|e| field(e, "type") == "answer").count();
    assert_eq!(answers, 2, "each trace has its answer in the worker's stream: {events:?}");
    let traces: std::collections::HashSet<&str> = events
        .iter()
        .filter(|e| field(e, "type") != "note")
        .map(|e| field(e, "trace"))
        .collect();
    assert_eq!(traces.len(), 2, "two traces, each its own: {events:?}");
    // The work that answered the call was not cut: nothing in the worker's
    // stream says a neuron was dropped or cancelled.
    assert!(
        !events.iter().any(|e| field(e, "type") == "drop" || field(e, "type") == "note"),
        "the answering work is over, not cut: {events:?}"
    );
}

/// A hosted file whose `exit` is one serve with one slot, which takes 200 ms.
fn one_slot_file() -> String {
    format!(
        r#"{{
  "version": 0,
  "name": "one-slot",
  "neurons": [
    {{"id": "srv", "description": "one call at a time", "serve": ["python3", "{}", "200", "1"]}}
  ],
  "links": [],
  "entry": "srv",
  "exit": "srv"
}}
"#,
        progs("serve.py")
    )
}

/// Two calls into a hosted file whose `exit` takes one at a time: the first
/// reply is in the worker's stream before its trace's `finished`, and the
/// queued call starts after both (6.2 rule 8).
#[test]
fn a_hosted_trace_finishes_after_its_answer_when_a_call_waits() {
    let temp = Temp::new("graph-one-slot");
    let file = temp.write("one.network.json", &one_slot_file());
    let stream = temp.path("stream.jsonl");
    let port = free_port();
    let _peer = start_worker(
        port,
        TOKEN,
        "b",
        &[],
        &[
            "--network",
            file.to_str().expect("a path"),
            "--stream",
            stream.to_str().expect("a path"),
        ],
    );
    let (mut first, mut first_reader) = wire(port);
    let (mut second, mut second_reader) = wire(port);
    line(
        &mut first,
        r#"{"type":"call","id":1,"node":"x","argv":[],"env":[],"input":"{\"n\":1}","timeout":5000}"#,
    );
    line(
        &mut second,
        r#"{"type":"call","id":2,"node":"x","argv":[],"env":[],"input":"{\"n\":2}","timeout":5000}"#,
    );
    for reader in [&mut first_reader, &mut second_reader] {
        let mut done = String::new();
        reader.read_line(&mut done).expect("the call replies");
        assert!(done.contains("\"answer\""), "{done}");
    }
    let events = stream_until(&stream, "finished", 2);
    let shown: Vec<String> = events
        .iter()
        .map(|e| format!("{} {}", field(e, "type"), field(e, "trace")))
        .collect();
    for (i, e) in events.iter().enumerate() {
        if field(e, "type") != "finished" {
            continue;
        }
        let trace = field(e, "trace");
        let later = events[i + 1..]
            .iter()
            .any(|x| field(x, "type") != "note" && field(x, "trace") == trace);
        assert!(!later, "trace {trace} has events after its finished: {shown:?}");
    }
    let order: Vec<&str> = events
        .iter()
        .filter(|e| field(e, "type") != "note")
        .map(|e| field(e, "type"))
        .collect();
    let first_answer = order.iter().position(|t| *t == "answer").expect("an answer");
    let first_finished = order.iter().position(|t| *t == "finished").expect("a finished");
    assert!(first_answer < first_finished, "{shown:?}");
    assert_eq!(order.iter().filter(|t| **t == "answer").count(), 2, "{shown:?}");
}

/// An injection the engine cannot take is refused on the worker's stderr and
/// nothing else changes: the connection stays, and the next one is taken.
#[test]
fn a_refused_injection_is_a_line_on_the_workers_stderr() {
    let temp = Temp::new("graph-refused");
    let file = temp.write("fed.network.json", FED);
    let stream = temp.path("stream.jsonl");
    let port = free_port();
    let mut peer = start_worker(
        port,
        TOKEN,
        "b",
        &[],
        &[
            "--network",
            file.to_str().expect("a path"),
            "--stream",
            stream.to_str().expect("a path"),
        ],
    );
    let (mut sock, _reader) = wire(port);
    line(&mut sock, r#"{"type":"inject","source":"inbox","payload":{},"at":5}"#);
    let said = peer.stderr_line();
    assert!(said.contains("refused an injection") && said.contains("`at`"), "an `at`: {said}");
    line(&mut sock, r#"{"type":"inject","source":"nowhere","payload":{}}"#);
    let said = peer.stderr_line();
    assert!(
        said.contains("refused an injection") && said.contains("nowhere"),
        "an unknown source: {said}"
    );
    line(&mut sock, r#"{"type":"inject","source":"inbox","payload":{"n":9}}"#);
    let events = stream_until(&stream, "finished", 1);
    assert_eq!(
        events.iter().filter(|e| field(e, "type") == "finished").count(),
        1,
        "only the injection that was taken ran: {events:?}"
    );
}

/// A file nothing can reach is not hosted, and a stream belongs to a hosted
/// file: the worker refuses its own invocation for both.
#[test]
fn a_worker_refuses_a_file_nothing_can_reach() {
    let temp = Temp::new("graph-unreachable");
    let file = temp.write(
        "alone.network.json",
        r#"{
  "version": 0,
  "name": "alone",
  "neurons": [{"id": "tag", "description": "tags it", "run": ["/bin/cat"]}],
  "links": []
}
"#,
    );
    let out = Command::new(engine())
        .args(["peer", "--listen", "127.0.0.1:0", "--token", TOKEN, "--network"])
        .arg(&file)
        .output()
        .expect("the engine runs");
    assert_eq!(out.status.code(), Some(1), "refused: {}", stderr(&out));
    assert!(stderr(&out).contains("nothing can reach it"), "the reason: {}", stderr(&out));

    let out = Command::new(engine())
        .args(["peer", "--listen", "127.0.0.1:0", "--token", TOKEN, "--stream", "s.jsonl"])
        .output()
        .expect("the engine runs");
    assert_eq!(
        out.status.code(),
        Some(2),
        "a stream with no hosted file is a usage error: {}",
        stderr(&out)
    );
}

// ---------------------------------------------------------------------------
// The engine's cap (decision 0021, L1): `--at-once <n>`
// ---------------------------------------------------------------------------

/// Two neurons whose programs count how many of them are alive: each makes a
/// directory of its own under `live`, counts the directories, waits, and
/// removes its own. The count it answers is what was on the machine with it.
fn counting_net(live: &Path) -> String {
    let prog = format!(
        "read line; mkdir {live}/$$; n=$(ls {live} | wc -l | tr -d ' '); sleep 0.1; rmdir {live}/$$; printf '{{\"alive\":%s}}' \"$n\"",
        live = live.to_string_lossy(),
    );
    format!(
        r#"{{
  "version": 0,
  "name": "counting",
  "neurons": [
    {{"id": "src", "description": "in", "source": true}},
    {{"id": "one", "description": "counts", "run": ["/bin/sh", "-c", "{prog}"], "timeout": 5000}},
    {{"id": "two", "description": "counts too", "run": ["/bin/sh", "-c", "{prog}"], "timeout": 5000}}
  ],
  "links": [{{"from": "src", "to": "one"}}, {{"from": "src", "to": "two"}}]
}}
"#,
        prog = prog.replace('\\', "\\\\").replace('"', "\\\""),
    )
}

/// The numbers after `"alive":` in a run's answers.
fn alive_counts(answers: &str) -> Vec<u64> {
    answers
        .split("\"alive\":")
        .skip(1)
        .map(|rest| {
            let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            digits.parse().expect("a count")
        })
        .collect()
}

/// With `--at-once 5`, a burst of 100 calls across two neurons never has more
/// than 5 programs alive, by the programs' own count, and every call answers.
/// A call's timeout counts from its start: the last call waits about two
/// seconds for its place and its 5 s timeout never fires. Without the flag
/// the same burst runs all at once, as it always did.
#[test]
fn a_run_never_has_more_programs_at_once_than_its_cap() {
    let temp = Temp::new("cap");
    let live = temp.path("live");
    std::fs::create_dir_all(&live).expect("the live directory");
    let net = temp.write("net.json", &counting_net(&live));
    let burst: String = (0..50)
        .map(|n| format!("{{\"at\": 0, \"source\": \"src\", \"payload\": {{\"n\": {n}}}}}\n"))
        .collect();
    let inputs = temp.write("inputs.jsonl", &burst);

    let capped = run(&temp, &net, &inputs, &temp.path("capped.json"), &["--at-once", "5"], &[]);
    assert!(capped.status.success(), "the capped run failed: {}", stderr(&capped));
    let counts = alive_counts(&stdout(&capped));
    assert_eq!(counts.len(), 100, "every call answered: {}", stdout(&capped));
    let most = counts.iter().copied().max().unwrap_or(0);
    assert!(most <= 5, "at most 5 programs were alive at once, and one saw {most}");
    assert!(most >= 2, "the cap is not one at a time: the most alive was {most}");
    let text = std::fs::read_to_string(temp.path("capped.json")).expect("the trace");
    assert_eq!(count(&text, "\"type\":\"error\""), 0, "no call failed: {text}");

    let free = run(&temp, &net, &inputs, &temp.path("free.json"), &[], &[]);
    assert!(free.status.success(), "the uncapped run failed: {}", stderr(&free));
    let counts = alive_counts(&stdout(&free));
    assert_eq!(counts.len(), 100, "every call answered: {}", stdout(&free));
    assert!(
        counts.iter().copied().max().unwrap_or(0) > 5,
        "without the flag nothing is held back: {counts:?}"
    );
}

/// A call that goes stale while it waits for a place is dropped as `waiting`
/// and its program never starts (5.4, with level 1's meaning of queued).
#[test]
fn a_call_that_goes_stale_waiting_for_a_place_never_starts() {
    let temp = Temp::new("cap-stale");
    let log = temp.path("log.txt");
    let net = temp.write(
        "net.json",
        &format!(
            r#"{{
  "version": 0,
  "name": "stale",
  "neurons": [
    {{"id": "src", "description": "in", "source": true}},
    {{"id": "slow", "description": "slow", "run": ["/bin/sh", "-c", "read line; echo \"begin $line\" >> {log}; sleep 0.6; printf '{{\"did\":%s}}' \"$line\""], "timeout": 5000}}
  ],
  "links": [{{"from": "src", "to": "slow"}}]
}}
"#,
            log = log.to_string_lossy(),
        ),
    );
    // The first holds the one place. The second waits; the third replaces it
    // while it waits, and takes the place when the first ends.
    let inputs = temp.write(
        "inputs.jsonl",
        "{\"at\": 0, \"source\": \"src\", \"payload\": {\"n\": 1}}\n\
         {\"at\": 100, \"source\": \"src\", \"payload\": {\"n\": 2}, \"replaces\": \"k\"}\n\
         {\"at\": 200, \"source\": \"src\", \"payload\": {\"n\": 3}, \"replaces\": \"k\"}\n",
    );
    let out = run(&temp, &net, &inputs, &temp.path("trace.json"), &["--at-once", "1"], &[]);
    assert!(out.status.success(), "the run failed: {}", stderr(&out));
    let begun = std::fs::read_to_string(&log).expect("the programs' log");
    assert_eq!(count(&begun, "begin"), 2, "two programs started: {begun}");
    assert!(!begun.contains("\"n\":2"), "the replaced call never started: {begun}");
    let answers = stdout(&out);
    assert!(answers.contains("{\"did\":{\"n\":1}}"), "the first answered: {answers}");
    assert!(answers.contains("{\"did\":{\"n\":3}}"), "the newest answered: {answers}");
    let drops: Vec<Value> = events(&temp.path("trace.json"))
        .into_iter()
        .filter(|e| field(e, "type") == "drop")
        .collect();
    assert_eq!(drops.len(), 1, "one drop: {drops:?}");
    assert_eq!(field(&drops[0], "reason"), "replaced");
    assert_eq!(field(&drops[0], "phase"), "waiting", "it had not started: {:?}", drops[0]);
    let text = std::fs::read_to_string(temp.path("trace.json")).expect("the trace");
    assert_eq!(count(&text, "\"what\":\"cancel\""), 0, "nothing running was cut: {text}");
}

/// A hosted file takes the worker's cap: with `--at-once 1` three calls that
/// would overlap run one at a time, and each is still answered.
#[test]
fn a_hosted_file_holds_the_workers_cap() {
    let temp = Temp::new("cap-graph");
    let log = temp.path("log.txt");
    let inner = temp.write("inner.network.json", &logging_inner(&log));
    let outer = temp.write("outer.network.json", OUTER_MANY);
    let inputs = temp.write(
        "inputs.jsonl",
        "{\"at\": 0, \"source\": \"src\", \"payload\": {\"n\": 1}}\n\
         {\"at\": 0, \"source\": \"src\", \"payload\": {\"n\": 2}}\n\
         {\"at\": 0, \"source\": \"src\", \"payload\": {\"n\": 3}}\n",
    );
    let port = free_port();
    let _peer = start_worker(
        port,
        TOKEN,
        "b",
        &[],
        &["--network", inner.to_str().expect("a path"), "--at-once", "1"],
    );
    let peers = temp.write("peers.json", &peers_text(port, TOKEN, "{\"graph\": \"b\"}"));
    let out = run(
        &temp,
        &outer,
        &inputs,
        &temp.path("trace.json"),
        &["--peers", peers.to_str().expect("a path")],
        &[],
    );
    assert!(out.status.success(), "the run failed: {}", stderr(&out));
    for n in 1..=3 {
        assert!(
            stdout(&out).contains(&format!("{{\"did\":{{\"n\":{n}}}}}")),
            "call {n} was not answered: {}",
            stdout(&out)
        );
    }
    let lines: Vec<String> = std::fs::read_to_string(&log)
        .expect("the programs' log")
        .lines()
        .map(|l| l.to_string())
        .collect();
    assert_eq!(lines, ["begin", "end", "begin", "end", "begin", "end"], "one program at a time");
}

/// A worker that runs programs holds its own cap: with `--at-once 1` three
/// placed calls sent at once run one at a time, in the order they arrived.
#[test]
fn a_program_worker_holds_its_cap() {
    let temp = Temp::new("cap-worker");
    let log = temp.path("log.txt");
    let net = temp.write(
        "net.json",
        &format!(
            r#"{{
  "version": 0,
  "name": "placed",
  "neurons": [
    {{"id": "src", "description": "in", "source": true}},
    {{"id": "worker", "description": "slow", "run": ["/bin/sh", "-c", "read line; echo begin >> {log}; sleep 0.5; echo end >> {log}; printf '{{\"did\":%s}}' \"$line\""], "timeout": 20000}}
  ],
  "links": [{{"from": "src", "to": "worker"}}]
}}
"#,
            log = log.to_string_lossy(),
        ),
    );
    let inputs = temp.write(
        "inputs.jsonl",
        "{\"at\": 0, \"source\": \"src\", \"payload\": {\"n\": 1}}\n\
         {\"at\": 0, \"source\": \"src\", \"payload\": {\"n\": 2}}\n\
         {\"at\": 0, \"source\": \"src\", \"payload\": {\"n\": 3}}\n",
    );
    let port = free_port();
    let _peer = start_worker(port, TOKEN, "b", &[], &["--at-once", "1"]);
    let peers = temp.write("peers.json", &peers_text(port, TOKEN, "{\"worker\": \"b\"}"));
    let out = run(
        &temp,
        &net,
        &inputs,
        &temp.path("trace.json"),
        &["--peers", peers.to_str().expect("a path")],
        &[],
    );
    assert!(out.status.success(), "the run failed: {}", stderr(&out));
    assert_eq!(count(&stdout(&out), "\"did\""), 3, "three answers: {}", stdout(&out));
    let lines: Vec<String> = std::fs::read_to_string(&log)
        .expect("the programs' log")
        .lines()
        .map(|l| l.to_string())
        .collect();
    assert_eq!(lines, ["begin", "end", "begin", "end", "begin", "end"], "one program at a time");
}

/// The cap is an integer of at least 1; anything else is a usage error, and
/// so is a cap on a serve host, which has no level 0 programs to count.
#[test]
fn a_cap_that_is_not_a_count_is_refused() {
    let temp = Temp::new("cap-usage");
    let net = temp.write("net.json", NET);
    let inputs = temp.write("inputs.jsonl", INPUTS);
    for bad in ["0", "-1", "many"] {
        let out = run(&temp, &net, &inputs, &temp.path("trace.json"), &["--at-once", bad], &[]);
        assert_eq!(out.status.code(), Some(2), "run --at-once {bad}: {}", stderr(&out));
        let out = Command::new(engine())
            .args(["peer", "--listen", "127.0.0.1:0", "--token", TOKEN, "--at-once", bad])
            .output()
            .expect("the engine runs");
        assert_eq!(out.status.code(), Some(2), "peer --at-once {bad}: {}", stderr(&out));
    }
    let out = Command::new(engine())
        .args(["peer", "--listen", "127.0.0.1:0", "--token", TOKEN, "--serve", "--at-once", "2"])
        .output()
        .expect("the engine runs");
    assert_eq!(out.status.code(), Some(2), "peer --serve --at-once: {}", stderr(&out));
}

// ---------------------------------------------------------------------------
// A neuron's own limit (decision 0021, L2): the `maxInflight` option
// ---------------------------------------------------------------------------

/// Two neurons whose programs count who is alive with them, each among its
/// own neuron's programs (`one`, `two`) and among all of them (`all`). `one`
/// states `max_inflight`; `two` states no limit.
fn limited_net(live: &Path, max_inflight: u64) -> String {
    for dir in ["one", "two", "all"] {
        std::fs::create_dir_all(live.join(dir)).expect("a live directory");
    }
    let prog = |own: &str| {
        format!(
            "read line; mkdir {live}/{own}/$$ {live}/all/$$; n=$(ls {live}/{own} | wc -l | tr -d ' '); m=$(ls {live}/all | wc -l | tr -d ' '); sleep 0.1; rmdir {live}/{own}/$$ {live}/all/$$; printf '{{\"{own}\":%s,\"all\":%s}}' \"$n\" \"$m\"",
            live = live.to_string_lossy(),
        )
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
    };
    format!(
        r#"{{
  "version": 0,
  "name": "limited",
  "neurons": [
    {{"id": "src", "description": "in", "source": true}},
    {{"id": "one", "description": "counts", "run": ["/bin/sh", "-c", "{one}"], "timeout": 5000, "maxInflight": {max_inflight}}},
    {{"id": "two", "description": "counts too", "run": ["/bin/sh", "-c", "{two}"], "timeout": 5000}}
  ],
  "links": [{{"from": "src", "to": "one"}}, {{"from": "src", "to": "two"}}]
}}
"#,
        one = prog("one"),
        two = prog("two"),
    )
}

/// The numbers after `"<key>":` in a run's answers.
fn counts_of(answers: &str, key: &str) -> Vec<u64> {
    answers
        .split(&format!("\"{key}\":"))
        .skip(1)
        .map(|rest| {
            let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            digits.parse().expect("a count")
        })
        .collect()
}

/// `maxInflight` 2 on one neuron of two: in a burst of 20 inputs that neuron
/// never has more than 2 programs alive, by the programs' own count, while
/// the neuron beside it runs its calls all at once; every call answers, and
/// the last one's timeout, counted from its start, never fires.
#[test]
fn a_neuron_never_has_more_calls_at_once_than_its_max_inflight() {
    let temp = Temp::new("inflight");
    let net = temp.write("net.json", &limited_net(&temp.path("live"), 2));
    let burst: String = (0..20)
        .map(|n| format!("{{\"at\": 0, \"source\": \"src\", \"payload\": {{\"n\": {n}}}}}\n"))
        .collect();
    let inputs = temp.write("inputs.jsonl", &burst);
    let out = run(&temp, &net, &inputs, &temp.path("trace.json"), &[], &[]);
    assert!(out.status.success(), "the run failed: {}", stderr(&out));
    let (one, two) = (counts_of(&stdout(&out), "one"), counts_of(&stdout(&out), "two"));
    assert_eq!((one.len(), two.len()), (20, 20), "every call answered: {}", stdout(&out));
    let most = one.iter().copied().max().unwrap_or(0);
    assert_eq!(most, 2, "the limited neuron ran two at once and never more: {one:?}");
    assert!(
        two.iter().copied().max().unwrap_or(0) > 2,
        "the neuron with no limit is not held back: {two:?}"
    );
    let text = std::fs::read_to_string(temp.path("trace.json")).expect("the trace");
    assert_eq!(count(&text, "\"type\":\"error\""), 0, "no call failed: {text}");
}

/// Both limits hold for one call: with `maxInflight` 3 on a neuron and
/// `--at-once 2` on the engine, the neuron never has more than 2 programs
/// alive (the engine's cap is the lower) and nor has the engine; with
/// `maxInflight` 1 and `--at-once 3` the neuron runs one at a time and the
/// engine never more than 3. Every call answers either way.
#[test]
fn a_call_waits_for_its_neurons_place_and_for_the_engines() {
    for (max_inflight, at_once, most_one, most_all) in [(3, "2", 2, 2), (1, "3", 1, 3)] {
        let temp = Temp::new("inflight-cap");
        let net = temp.write("net.json", &limited_net(&temp.path("live"), max_inflight));
        let burst: String = (0..12)
            .map(|n| format!("{{\"at\": 0, \"source\": \"src\", \"payload\": {{\"n\": {n}}}}}\n"))
            .collect();
        let inputs = temp.write("inputs.jsonl", &burst);
        let out = run(&temp, &net, &inputs, &temp.path("trace.json"), &["--at-once", at_once], &[]);
        assert!(out.status.success(), "the run failed: {}", stderr(&out));
        let (one, all) = (counts_of(&stdout(&out), "one"), counts_of(&stdout(&out), "all"));
        assert_eq!((one.len(), all.len()), (12, 24), "every call answered: {}", stdout(&out));
        assert!(
            one.iter().copied().max().unwrap_or(0) <= most_one,
            "maxInflight {max_inflight}, --at-once {at_once}: the neuron had {one:?} alive"
        );
        assert!(
            all.iter().copied().max().unwrap_or(0) <= most_all,
            "maxInflight {max_inflight}, --at-once {at_once}: the engine had {all:?} alive"
        );
        let text = std::fs::read_to_string(temp.path("trace.json")).expect("the trace");
        assert_eq!(count(&text, "\"type\":\"error\""), 0, "no call failed: {text}");
    }
}

/// A call that goes stale while it waits for its neuron's place is dropped as
/// `waiting` and its program never starts (5.4); the calls run in the order
/// they arrived.
#[test]
fn a_call_that_goes_stale_waiting_for_its_neurons_place_never_starts() {
    let temp = Temp::new("inflight-stale");
    let log = temp.path("log.txt");
    let net = temp.write(
        "net.json",
        &format!(
            r#"{{
  "version": 0,
  "name": "stale",
  "neurons": [
    {{"id": "src", "description": "in", "source": true}},
    {{"id": "slow", "description": "slow", "run": ["/bin/sh", "-c", "read line; echo \"begin $line\" >> {log}; sleep 0.6; printf '{{\"did\":%s}}' \"$line\""], "timeout": 5000, "maxInflight": 1}}
  ],
  "links": [{{"from": "src", "to": "slow"}}]
}}
"#,
            log = log.to_string_lossy(),
        ),
    );
    let inputs = temp.write(
        "inputs.jsonl",
        "{\"at\": 0, \"source\": \"src\", \"payload\": {\"n\": 1}}\n\
         {\"at\": 100, \"source\": \"src\", \"payload\": {\"n\": 2}, \"replaces\": \"k\"}\n\
         {\"at\": 200, \"source\": \"src\", \"payload\": {\"n\": 3}, \"replaces\": \"k\"}\n",
    );
    let out = run(&temp, &net, &inputs, &temp.path("trace.json"), &[], &[]);
    assert!(out.status.success(), "the run failed: {}", stderr(&out));
    let begun = std::fs::read_to_string(&log).expect("the programs' log");
    assert_eq!(count(&begun, "begin"), 2, "two programs started: {begun}");
    assert!(!begun.contains("\"n\":2"), "the replaced call never started: {begun}");
    let answers = stdout(&out);
    assert!(answers.contains("{\"did\":{\"n\":1}}"), "the first answered: {answers}");
    assert!(answers.contains("{\"did\":{\"n\":3}}"), "the newest answered: {answers}");
    let drops: Vec<Value> = events(&temp.path("trace.json"))
        .into_iter()
        .filter(|e| field(e, "type") == "drop")
        .collect();
    assert_eq!(drops.len(), 1, "one drop: {drops:?}");
    assert_eq!(field(&drops[0], "reason"), "replaced");
    assert_eq!(field(&drops[0], "phase"), "waiting", "it had not started: {:?}", drops[0]);
    let text = std::fs::read_to_string(temp.path("trace.json")).expect("the trace");
    assert_eq!(count(&text, "\"what\":\"cancel\""), 0, "nothing running was cut: {text}");
}

/// The limit of a neuron placed on a peer is held by the engine that holds
/// its calls: with `maxInflight` 1 three calls sent at once reach the worker
/// one at a time, though the worker has no cap of its own.
#[test]
fn a_placed_neurons_limit_is_held_by_its_driver() {
    let temp = Temp::new("inflight-placed");
    let log = temp.path("log.txt");
    let net = temp.write(
        "net.json",
        &format!(
            r#"{{
  "version": 0,
  "name": "placed",
  "neurons": [
    {{"id": "src", "description": "in", "source": true}},
    {{"id": "worker", "description": "slow", "run": ["/bin/sh", "-c", "read line; echo begin >> {log}; sleep 0.3; echo end >> {log}; printf '{{\"did\":%s}}' \"$line\""], "timeout": 20000, "maxInflight": 1}}
  ],
  "links": [{{"from": "src", "to": "worker"}}]
}}
"#,
            log = log.to_string_lossy(),
        ),
    );
    let inputs = temp.write(
        "inputs.jsonl",
        "{\"at\": 0, \"source\": \"src\", \"payload\": {\"n\": 1}}\n\
         {\"at\": 0, \"source\": \"src\", \"payload\": {\"n\": 2}}\n\
         {\"at\": 0, \"source\": \"src\", \"payload\": {\"n\": 3}}\n",
    );
    let port = free_port();
    let _peer = start_worker(port, TOKEN, "b", &[], &[]);
    let peers = temp.write("peers.json", &peers_text(port, TOKEN, "{\"worker\": \"b\"}"));
    let out = run(
        &temp,
        &net,
        &inputs,
        &temp.path("trace.json"),
        &["--peers", peers.to_str().expect("a path")],
        &[],
    );
    assert!(out.status.success(), "the run failed: {}", stderr(&out));
    assert_eq!(count(&stdout(&out), "\"did\""), 3, "three answers: {}", stdout(&out));
    let lines: Vec<String> = std::fs::read_to_string(&log)
        .expect("the programs' log")
        .lines()
        .map(|l| l.to_string())
        .collect();
    assert_eq!(lines, ["begin", "end", "begin", "end", "begin", "end"], "one program at a time");
}

// -- Decision 0030, step 4: the wire carries many calls ---------------------

/// What the driver wrote on the wire, line by line, and how many connections
/// it opened.
struct Tap {
    port: u16,
    lines: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    conns: std::sync::Arc<AtomicUsize>,
}

impl Tap {
    /// How many of the driver's lines were of this `type`.
    fn of(&self, kind: &str) -> usize {
        let want = format!("\"type\":\"{kind}\"");
        self.lines.lock().expect("lines").iter().filter(|l| l.contains(&want)).count()
    }
}

impl Tap {
    /// The targets the driver's `call` and `calls` lines named, in all.
    fn targets(&self) -> usize {
        let lines = self.lines.lock().expect("lines");
        lines
            .iter()
            .filter(|l| l.contains("\"type\":\"call")) // call, calls
            .map(|l| l.matches("\"node\":").count())
            .sum()
    }
}

/// A forwarder in front of a worker that counts connections and keeps the
/// driver's lines.
fn tap(to: u16) -> Tap {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("the tap listens");
    let port = listener.local_addr().expect("its address").port();
    let lines = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let conns = std::sync::Arc::new(AtomicUsize::new(0));
    let (l2, c2) = (lines.clone(), conns.clone());
    std::thread::spawn(move || {
        for a in listener.incoming().map_while(Result::ok) {
            let Ok(b) = TcpStream::connect(("127.0.0.1", to)) else { continue };
            c2.fetch_add(1, Ordering::SeqCst);
            let (mut back_from, mut back_to) = (b.try_clone().expect("clone"), a.try_clone().expect("clone"));
            std::thread::spawn(move || {
                let _ = std::io::copy(&mut back_from, &mut back_to);
                let _ = back_to.shutdown(std::net::Shutdown::Both);
            });
            let (l3, mut out) = (l2.clone(), b);
            std::thread::spawn(move || {
                let mut r = BufReader::new(a);
                let mut text = String::new();
                while matches!(r.read_line(&mut text), Ok(n) if n > 0) {
                    if out.write_all(text.as_bytes()).is_err() {
                        break;
                    }
                    l3.lock().expect("lines").push(text.clone());
                    text.clear();
                }
                let _ = out.shutdown(std::net::Shutdown::Both);
            });
        }
    });
    Tap { port, lines, conns }
}

/// A peer written by hand that speaks version 2: it states `max`, holds calls
/// until `batch` are open (or the line goes quiet), answers them in reverse,
/// and reports the most it ever had open and the order of the answers.
fn fake_v2(max: u64, batch: usize) -> (u16, std::thread::JoinHandle<(usize, Vec<i64>, usize)>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a listener");
    let port = listener.local_addr().expect("its address").port();
    let h = std::thread::spawn(move || {
        let (mut sock, _) = listener.accept().expect("the driver connects");
        sock.set_read_timeout(Some(std::time::Duration::from_millis(400))).expect("timeout");
        let mut reader = BufReader::new(sock.try_clone().expect("a clone"));
        let mut hello = String::new();
        reader.read_line(&mut hello).expect("a hello");
        line(
            &mut sock,
            &format!(r#"{{"type":"hello","v":2,"peer":"b","mode":"program","ok":true,"maxInflight":{max}}}"#),
        );
        let (mut held, mut most, mut order, mut calls) = (Vec::<i64>::new(), 0usize, Vec::new(), 0usize);
        let mut text = String::new();
        loop {
            let mut quiet = false;
            match reader.read_line(&mut text) {
                Ok(0) => break,
                Ok(_) => {
                    let v = json::parse(text.trim()).expect("json");
                    text.clear();
                    if v.get("type").and_then(Value::as_str) == Some("call") {
                        held.push(v.get("id").and_then(Value::as_i64).expect("id"));
                        calls += 1;
                        most = most.max(held.len());
                    }
                }
                Err(_) => quiet = true,
            }
            if held.len() >= batch || (quiet && !held.is_empty()) {
                while let Some(id) = held.pop() {
                    order.push(id);
                    line(
                        &mut sock,
                        &format!(r#"{{"type":"done","id":{id},"out":{{"kind":"answer","payload":{{"k":{id}}}}},"started":true}}"#),
                    );
                }
            }
        }
        (most, order, calls)
    });
    (port, h)
}

const MANY_INPUTS: &str = "{\"at\": 0, \"source\": \"src\", \"payload\": {\"n\": 1}}\n\
{\"at\": 0, \"source\": \"src\", \"payload\": {\"n\": 2}}\n\
{\"at\": 0, \"source\": \"src\", \"payload\": {\"n\": 3}}\n\
{\"at\": 0, \"source\": \"src\", \"payload\": {\"n\": 4}}\n\
{\"at\": 0, \"source\": \"src\", \"payload\": {\"n\": 5}}\n";

/// Five calls to one neuron on a peer that states `maxInflight` 2: never more
/// than two open, none lost, each answered in the order the peer chose.
#[test]
fn a_v2_peer_gets_calls_at_once_up_to_its_max_inflight() {
    let temp = Temp::new("v2-max");
    let net = temp.write("net.json", NET);
    let inputs = temp.write("inputs.jsonl", MANY_INPUTS);
    let (port, peer) = fake_v2(2, 2);
    let peers = temp.write("peers.json", &peers_text(port, TOKEN, "{\"worker\": \"b\"}"));
    let out = run(
        &temp,
        &net,
        &inputs,
        &temp.path("t.json"),
        &["--peers", peers.to_str().expect("a path")],
        &[],
    );
    assert!(out.status.success(), "the run failed: {}", stderr(&out));
    assert_eq!(count(&stdout(&out), "\"k\""), 5, "five answers: {}", stdout(&out));
    let (most, order, calls) = peer.join().expect("the peer");
    assert_eq!(calls, 5, "every call arrived, once");
    assert_eq!(most, 2, "two open at once, never more");
    assert_eq!(order.len(), 5);
    assert!(order.windows(2).any(|w| w[0] > w[1]), "answered out of order: {order:?}");
    let text = std::fs::read_to_string(temp.path("t.json")).expect("the trace");
    assert_eq!(count(&text, "\"type\":\"error\""), 0, "no call failed for waiting: {text}");
}

const SLOW: &str = r#"{
  "version": 0,
  "name": "slow",
  "neurons": [
    {"id": "src", "description": "in", "source": true},
    {"id": "worker", "description": "slow", "run": ["/bin/sh", "-c", "read line; sleep 0.8; printf '{\"did\":%s}' \"$line\""], "timeout": 10000}
  ],
  "links": [{"from": "src", "to": "worker"}]
}
"#;

/// A call cut while others are open on the connection ends alone: the others
/// answer, over the same one connection.
#[test]
fn a_cancel_on_the_shared_connection_leaves_the_other_calls() {
    let temp = Temp::new("v2-cancel");
    let net = temp.write("net.json", SLOW);
    let inputs = temp.write(
        "inputs.jsonl",
        "{\"at\": 0, \"source\": \"src\", \"payload\": {\"n\": 1}, \"replaces\": \"a\"}\n\
         {\"at\": 0, \"source\": \"src\", \"payload\": {\"n\": 2}, \"replaces\": \"b\"}\n\
         {\"at\": 300, \"source\": \"src\", \"payload\": {\"n\": 3}, \"replaces\": \"a\"}\n",
    );
    let port = free_port();
    let _peer = start_worker(port, TOKEN, "b", &[], &[]);
    let tap = tap(port);
    let peers = temp.write("peers.json", &peers_text(tap.port, TOKEN, "{\"worker\": \"b\"}"));
    let out = run(
        &temp,
        &net,
        &inputs,
        &temp.path("t.json"),
        &["--peers", peers.to_str().expect("a path")],
        &[],
    );
    assert!(out.status.success(), "the run failed: {}", stderr(&out));
    let answers = stdout(&out);
    assert!(answers.contains("{\"did\":{\"n\":2}}"), "the other call answered: {answers}");
    assert!(answers.contains("{\"did\":{\"n\":3}}"), "the newer call answered: {answers}");
    assert!(!answers.contains("{\"did\":{\"n\":1}}"), "the cut call did not: {answers}");
    assert_eq!(tap.conns.load(Ordering::SeqCst), 1, "one connection");
    assert_eq!(tap.of("cancel"), 1, "one cancel crossed");
}

/// A v2 worker states its limit in the hello, and still takes a v1 driver as
/// before; a v1 hello is answered in version 1.
#[test]
fn a_v2_worker_answers_each_version_in_its_own() {
    let port = free_port();
    let _peer = start_worker(port, TOKEN, "b", &[], &["--at-once", "3"]);
    for (v, max) in [(1, false), (2, true)] {
        let mut sock = TcpStream::connect(("127.0.0.1", port)).expect("the peer accepts");
        let mut reader = BufReader::new(sock.try_clone().expect("a clone"));
        let hello = Obj::new()
            .str("type", "hello")
            .int("v", v)
            .str("peer", "t")
            .str("token", TOKEN)
            .build();
        line(&mut sock, &json::write(&hello));
        let mut reply = String::new();
        reader.read_line(&mut reply).expect("a reply");
        let reply = json::parse(reply.trim()).expect("JSON");
        assert_eq!(reply.get("v").and_then(Value::as_i64), Some(v), "{}", json::write(&reply));
        assert_eq!(reply.get("maxInflight").and_then(Value::as_i64), max.then_some(3));
    }
}

/// A peer that refuses version 2 by its version is driven the old way: one
/// connection for each call.
#[test]
fn a_v1_peer_is_driven_one_call_to_a_connection() {
    let temp = Temp::new("v1-peer");
    let net = temp.write("net.json", NET);
    let inputs = temp.write(
        "inputs.jsonl",
        "{\"at\": 0, \"source\": \"src\", \"payload\": {\"n\": 1}}\n{\"at\": 300, \"source\": \"src\", \"payload\": {\"n\": 2}}\n",
    );
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a listener");
    let port = listener.local_addr().expect("its address").port();
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let seen2 = seen.clone();
    std::thread::spawn(move || {
        for s in listener.incoming().map_while(Result::ok) {
            let seen = seen2.clone();
            std::thread::spawn(move || {
                let mut sock = s;
                let mut reader = BufReader::new(sock.try_clone().expect("a clone"));
                let mut hello = String::new();
                if reader.read_line(&mut hello).unwrap_or(0) == 0 {
                    return;
                }
                if hello.contains("\"v\":2") {
                    seen.lock().expect("seen").push("v2".into());
                    line(
                        &mut sock,
                        r#"{"type":"hello","v":1,"ok":false,"error":"this peer speaks wire version 1"}"#,
                    );
                    return;
                }
                seen.lock().expect("seen").push("v1".into());
                line(&mut sock, r#"{"type":"hello","v":1,"peer":"b","mode":"program","ok":true}"#);
                let mut call = String::new();
                reader.read_line(&mut call).expect("a call");
                let v = json::parse(call.trim()).expect("JSON");
                let input = v.get("input").and_then(Value::as_str).unwrap_or("null").to_string();
                let payload = json::parse(&input).expect("input");
                let done = Obj::new()
                    .str("type", "done")
                    .int("id", 1)
                    .set("out", Obj::new().str("kind", "answer").set("payload", payload).build())
                    .set("started", Value::Bool(true))
                    .build();
                line(&mut sock, &json::write(&done));
            });
        }
    });
    let peers = temp.write("peers.json", &peers_text(port, TOKEN, "{\"worker\": \"b\"}"));
    let out = run(
        &temp,
        &net,
        &inputs,
        &temp.path("t.json"),
        &["--peers", peers.to_str().expect("a path")],
        &[],
    );
    assert!(out.status.success(), "the run failed: {}", stderr(&out));
    assert!(
        stdout(&out).contains("\"n\":1") && stdout(&out).contains("\"n\":2"),
        "{}",
        stdout(&out)
    );
    let seen = seen.lock().expect("seen").clone();
    assert_eq!(
        seen.iter().filter(|s| *s == "v2").count(),
        1,
        "version 2 was offered once: {seen:?}"
    );
    assert_eq!(
        seen.iter().filter(|s| *s == "v1").count(),
        2,
        "a connection for each call: {seen:?}"
    );
}

/// A connection that dies with calls open: each is the dead wire's outcome
/// (`unknown` for an effect), and the next call opens a new connection.
#[test]
fn a_connection_that_dies_with_calls_open_fails_them_and_is_reopened() {
    let temp = Temp::new("v2-dies");
    let net = temp.write(
        "net.json",
        r#"{
  "version": 0,
  "name": "dies",
  "neurons": [
    {"id": "src", "description": "in", "source": true},
    {"id": "worker", "description": "echo", "run": ["/bin/cat"]},
    {"id": "charge", "description": "an effect", "run": ["/bin/cat"], "effect": true}
  ],
  "links": [{"from": "src", "to": "worker"}, {"from": "src", "to": "charge"}]
}
"#,
    );
    let inputs = temp.write(
        "inputs.jsonl",
        "{\"at\": 0, \"source\": \"src\", \"payload\": {\"n\": 1}}\n{\"at\": 1500, \"source\": \"src\", \"payload\": {\"n\": 2}}\n",
    );
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a listener");
    let port = listener.local_addr().expect("its address").port();
    let conns = std::sync::Arc::new(AtomicUsize::new(0));
    let conns2 = conns.clone();
    std::thread::spawn(move || {
        for s in listener.incoming().map_while(Result::ok) {
            let first = conns2.fetch_add(1, Ordering::SeqCst) == 0;
            let mut sock = s;
            let mut reader = BufReader::new(sock.try_clone().expect("a clone"));
            let mut text = String::new();
            let _ = reader.read_line(&mut text);
            line(
                &mut sock,
                r#"{"type":"hello","v":2,"peer":"b","mode":"program","ok":true,"maxInflight":8}"#,
            );
            if first {
                // Both calls arrive, as one line, and the connection ends
                // without a word.
                text.clear();
                let _ = reader.read_line(&mut text);
                let _ = sock.shutdown(std::net::Shutdown::Both);
            } else {
                // The new connection answers what it is asked, as the
                // program would (the payload, whole).
                std::thread::spawn(move || loop {
                    let mut text = String::new();
                    if reader.read_line(&mut text).unwrap_or(0) == 0 {
                        return;
                    }
                    let v = json::parse(text.trim()).expect("JSON");
                    let ids: Vec<i64> = match v.get("targets").and_then(Value::as_arr) {
                        Some(t) => t.iter().filter_map(|t| t.get("id").and_then(Value::as_i64)).collect(),
                        None => vec![v.get("id").and_then(Value::as_i64).unwrap_or(0)],
                    };
                    let input = v.get("input").and_then(Value::as_str).unwrap_or("null").to_string();
                    for id in ids {
                        let done = Obj::new()
                            .str("type", "done")
                            .int("id", id)
                            .set(
                                "out",
                                Obj::new()
                                    .str("kind", "answer")
                                    .set("payload", json::parse(&input).expect("input"))
                                    .build(),
                            )
                            .set("started", Value::Bool(true))
                            .build();
                        line(&mut sock, &json::write(&done));
                    }
                });
            }
        }
    });
    let peers = temp.write("peers.json", &peers_text(port, TOKEN, "{\"worker\": \"b\", \"charge\": \"b\"}"));
    let out = run(
        &temp,
        &net,
        &inputs,
        &temp.path("t.json"),
        &["--peers", peers.to_str().expect("a path")],
        &[],
    );
    assert!(out.status.success(), "the run failed: {}", stderr(&out));
    let text = std::fs::read_to_string(temp.path("t.json")).expect("the trace");
    assert_eq!(count(&text, "\"type\":\"unknown\""), 1, "the effect call is unknown: {text}");
    assert_eq!(count(&text, "\"type\":\"error\""), 1, "the plain call is an error: {text}");
    assert_eq!(
        count(&stdout(&out), "\"n\":2"),
        2,
        "both calls of the second input answered: {}",
        stdout(&out)
    );
    assert_eq!(conns.load(Ordering::SeqCst), 2, "one connection, then one more");
}

/// A shared serve (2.10) placed on a peer is one process there and one
/// connection to it, whatever the number of entries; the signals of one
/// forward, which share a payload, cross as one `signals` line.
#[test]
fn a_shared_serve_on_a_peer_is_one_process_and_one_connection() {
    let temp = Temp::new("v2-shared");
    let log = temp.path("hellos.log");
    temp.write(
        "w.neuron.json",
        &format!(
            "{{\"version\": 0, \"description\": \"keeps a state for each entry\", \"share\": true, \"serve\": [\"python3\", \"{}\", \"{}\"]}}",
            progs("share_serve.py"),
            log.to_string_lossy()
        ),
    );
    let net = temp.write(
        "network.json",
        r#"{
  "version": 0, "name": "share-peer", "description": "three copies, one process",
  "neurons": [
    {"id": "src", "source": true},
    {"id": "d", "neuron": "w.neuron.json", "count": 3, "args": ["--n", "{i}"]}
  ],
  "links": [{"from": "src", "to": "d", "group": true}]
}
"#,
    );
    let inputs = temp.write("inputs.jsonl", INPUTS);
    let port = free_port();
    let _peer = start_worker(port, TOKEN, "b", &[], &["--serve"]);
    let tap = tap(port);
    let peers = temp.write(
        "peers.json",
        &peers_text(tap.port, TOKEN, "{\"d-0\": \"b\", \"d-1\": \"b\", \"d-2\": \"b\"}"),
    );
    let out = run(
        &temp,
        &net,
        &inputs,
        &temp.path("t.json"),
        &["--peers", peers.to_str().expect("a path")],
        &[],
    );
    assert!(out.status.success(), "the run failed: {}", stderr(&out));
    let said = stdout(&out);
    for i in 0..3 {
        let l = format!("\"as\":\"d-{i}\",\"args\":[\"--n\",\"{i}\"],\"calls\":1");
        assert_eq!(count(&said, &l), 1, "{said}");
    }
    let pids: std::collections::BTreeSet<&str> = said
        .split("\"pid\":")
        .skip(1)
        .map(|rest| rest.split(',').next().unwrap_or(""))
        .collect();
    assert_eq!(pids.len(), 1, "one process id: {said}");
    assert_eq!(std::fs::read_to_string(&log).unwrap_or_default(), "hello\n");
    assert_eq!(tap.conns.load(Ordering::SeqCst), 1, "one connection");
    assert_eq!(tap.of("serve_start"), 1, "one process started");
    assert_eq!(tap.of("signals"), 1, "the three signals crossed as one line");
}

/// Four neurons placed on one peer, fed by one forward: the call crosses the
/// wire once, with its four targets, on one connection, and the trace is the
/// local run's, event for event.
#[test]
fn a_forward_to_many_neurons_on_a_peer_crosses_once() {
    let temp = Temp::new("v2-multicast");
    let neuron = |id: &str, secs: &str| {
        format!(
            r#"{{"id": "{id}", "description": "echo", "run": ["/bin/sh", "-c", "read line; sleep {secs}; printf '{{\"who\":\"{id}\",\"got\":%s}}' \"$line\""]}}"#
        )
    };
    let net = temp.write(
        "net.json",
        &format!(
            r#"{{
  "version": 0,
  "name": "fan",
  "neurons": [{{"id": "src", "description": "in", "source": true}}, {}, {}, {}, {}],
  "links": [{{"from": "src", "to": "m1"}}, {{"from": "src", "to": "m2"}}, {{"from": "src", "to": "m3"}}, {{"from": "src", "to": "m4"}}]
}}
"#,
            neuron("m1", "0.1"),
            neuron("m2", "1.1"),
            neuron("m3", "2.1"),
            neuron("m4", "3.1")
        ),
    );
    let inputs = temp.write("inputs.jsonl", INPUTS);
    let local = run(&temp, &net, &inputs, &temp.path("local.json"), &[], &[]);
    assert!(local.status.success(), "the local run failed: {}", stderr(&local));

    let port = free_port();
    let _peer = start_worker(port, TOKEN, "b", &[], &[]);
    let tap = tap(port);
    let peers = temp.write(
        "peers.json",
        &peers_text(tap.port, TOKEN, "{\"m1\": \"b\", \"m2\": \"b\", \"m3\": \"b\", \"m4\": \"b\"}"),
    );
    let remote = run(
        &temp,
        &net,
        &inputs,
        &temp.path("remote.json"),
        &["--peers", peers.to_str().expect("a path")],
        &[],
    );
    assert!(remote.status.success(), "the peer run failed: {}", stderr(&remote));
    assert_eq!(stdout(&local), stdout(&remote), "the answers differ");
    assert_eq!(count(&stdout(&remote), "\"who\""), 4, "{}", stdout(&remote));
    assert_eq!(tap.conns.load(Ordering::SeqCst), 1, "one connection");
    assert_eq!(tap.of("calls"), 1, "one line carried the forward");
    assert_eq!(tap.of("call"), 0, "no call crossed alone");
    let (a, b) = (events(&temp.path("local.json")), events(&temp.path("remote.json")));
    assert_eq!(a.len(), b.len(), "the event counts differ");
    for (i, (x, y)) in a.iter().zip(&b).enumerate() {
        assert!(
            x.deep_eq(y),
            "event {i} differs:\n  local: {}\n  peer:  {}",
            json::write(x),
            json::write(y)
        );
    }
}

/// A large count of neurons placed on one peer use one connection. (Each
/// lingers 0.3 s after it answers: programs ending in one instant can outrun
/// the 100 ms settle's reader on a loaded machine, issue #100.) The count is
/// 300, not a thousand: the worker is one process and holds four threads for
/// each call at once (the call's, its stdout, stderr and wait; a fifth while
/// the input is written), about 1,200 sampled at 300 copies, and a macOS
/// runner is thought to allow about 2,048 a process. The programs are one process each
/// (`exec`: no `cat` and `sleep` after the shell), with about 1,300 processes
/// a user there.
#[test]
fn a_large_count_of_neurons_on_a_peer_use_one_connection() {
    let temp = Temp::new("v2-thousand");
    let net = temp.write(
        "net.json",
        r#"{
  "version": 0,
  "name": "thousand",
  "neurons": [
    {"id": "src", "description": "in", "source": true},
    {"id": "d", "description": "echo", "run": ["/bin/sh", "-c", "read -r x; echo \"$x\"; exec sleep 0.3"], "count": 300, "timeout": 60000}
  ],
  "links": [{"from": "src", "to": "d", "group": true}]
}
"#,
    );
    let inputs = temp.write("inputs.jsonl", INPUTS);
    let port = free_port();
    let _peer = start_worker(port, TOKEN, "b", &[], &[]);
    let tap = tap(port);
    let placed: Vec<String> = (0..300).map(|i| format!("\"d-{i}\": \"b\"")).collect();
    let peers = temp.write("peers.json", &peers_text(tap.port, TOKEN, &format!("{{{}}}", placed.join(", "))));
    let out = run(
        &temp,
        &net,
        &inputs,
        &temp.path("t.json"),
        &["--peers", peers.to_str().expect("a path")],
        &[],
    );
    assert!(out.status.success(), "the run failed: {}", stderr(&out));
    let trace = std::fs::read_to_string(temp.path("t.json")).expect("the trace");
    let errors: Vec<&str> = trace.lines().filter(|l| l.contains("\"type\":\"error\"")).take(3).collect();
    assert_eq!(
        count(&stdout(&out), "\"n\":1"),
        300,
        "all answers: {errors:?} answer events {} quiet {} unknown {} drops {} stderr {}",
        count(&trace, "\"type\":\"answer\""),
        count(&trace, "\"type\":\"quiet\""),
        count(&trace, "\"type\":\"unknown\""),
        count(&trace, "\"type\":\"drop\""),
        stderr(&out)
    );
    assert_eq!(tap.conns.load(Ordering::SeqCst), 1, "one connection for all the neurons");
    assert_eq!(tap.of("calls"), 1, "one line for the forward");
    assert_eq!(tap.of("call"), 0, "no call crossed alone");
}

/// A worker that states `maxInflight` 4 gets twelve neurons' calls four at a
/// time: the first line carries four targets and every call crosses once on
/// one connection. Whether later places that free together share a line
/// depends on timing, so it is not asserted here; the bound is what is waiting
/// and free when the link sends, not the whole forward.
#[test]
fn a_capped_peers_calls_cross_as_the_places_free() {
    let temp = Temp::new("v2-capped");
    let net = temp.write(
        "net.json",
        r#"{
  "version": 0,
  "name": "capped",
  "neurons": [
    {"id": "src", "description": "in", "source": true},
    {"id": "d", "description": "echo", "run": ["/bin/sh", "-c", "cat; sleep 0.3"], "count": 12, "timeout": 20000}
  ],
  "links": [{"from": "src", "to": "d", "group": true}]
}
"#,
    );
    let inputs = temp.write("inputs.jsonl", INPUTS);
    let port = free_port();
    let _peer = start_worker(port, TOKEN, "b", &[], &["--at-once", "4"]);
    let tap = tap(port);
    let placed: Vec<String> = (0..12).map(|i| format!("\"d-{i}\": \"b\"")).collect();
    let peers = temp.write("peers.json", &peers_text(tap.port, TOKEN, &format!("{{{}}}", placed.join(", "))));
    let out = run(
        &temp,
        &net,
        &inputs,
        &temp.path("t.json"),
        &["--peers", peers.to_str().expect("a path")],
        &[],
    );
    assert!(out.status.success(), "the run failed: {}", stderr(&out));
    assert_eq!(count(&stdout(&out), "\"n\":1"), 12, "twelve answers: {}", stdout(&out));
    assert_eq!(tap.conns.load(Ordering::SeqCst), 1, "one connection");
    assert_eq!(tap.targets(), 12, "every call crossed once");
    let lines = tap.of("call") + tap.of("calls");
    assert!(
        lines <= 9,
        "the first line carried four, so at most nine lines: {lines} lines for 12 calls"
    );
    let first = tap
        .lines
        .lock()
        .expect("lines")
        .iter()
        .find(|l| l.contains("\"type\":\"calls\""))
        .cloned()
        .expect("a calls line");
    assert_eq!(first.matches("\"node\":").count(), 4, "the first line fills the four places");
}

/// A worker that states no `maxInflight` has no driver queue in front of it: a
/// hundred slow calls are all open at once, none waits for a place, and the
/// forward is one line. (The timeout is for a busy machine, which can take over
/// 10 s to start them all.)
#[test]
fn a_peer_without_a_cap_has_every_call_open_at_once() {
    let temp = Temp::new("v2-uncapped");
    let net = temp.write(
        "net.json",
        r#"{
  "version": 0,
  "name": "uncapped",
  "neurons": [
    {"id": "src", "description": "in", "source": true},
    {"id": "d", "description": "echo", "run": ["/bin/sh", "-c", "cat; sleep 1.5"], "count": 250, "timeout": 40000}
  ],
  "links": [{"from": "src", "to": "d", "group": true}]
}
"#,
    );
    let inputs = temp.write("inputs.jsonl", INPUTS);
    let port = free_port();
    let _peer = start_worker(port, TOKEN, "b", &[], &[]);
    let tap = tap(port);
    let placed: Vec<String> = (0..250).map(|i| format!("\"d-{i}\": \"b\"")).collect();
    let peers = temp.write("peers.json", &peers_text(tap.port, TOKEN, &format!("{{{}}}", placed.join(", "))));
    let out = run(
        &temp,
        &net,
        &inputs,
        &temp.path("t.json"),
        &["--peers", peers.to_str().expect("a path")],
        &[],
    );
    assert!(out.status.success(), "the run failed: {}", stderr(&out));
    assert_eq!(count(&stdout(&out), "\"n\":1"), 250, "answers: {}", {
        let t = std::fs::read_to_string(temp.path("t.json")).unwrap_or_default();
        t.lines()
            .filter(|l| l.contains("\"type\":\"error\""))
            .take(2)
            .map(|l| l.chars().take(300).collect::<String>())
            .collect::<Vec<_>>()
            .join(" | ")
    });
    assert_eq!((tap.of("calls"), tap.of("call")), (1, 0), "one line for the forward");
    assert_eq!(tap.targets(), 250, "which carried every call: none waited for a place");
}

// -- Decision 0032: the copies of a counted entry across peers --------------

/// Six copies that answer, placed by `placement` on peers `b` and `c` (a tap
/// in front of each): how many calls each peer was sent, and the answers.
fn placed_copies(placement: &str) -> (usize, usize, usize) {
    let temp = Temp::new("copies");
    let net = temp.write(
        "net.json",
        r#"{
  "version": 0,
  "name": "copies",
  "neurons": [
    {"id": "src", "description": "in", "source": true},
    {"id": "d", "description": "echo", "run": ["/bin/cat"], "count": 6}
  ],
  "links": [{"from": "src", "to": "d", "group": true}]
}
"#,
    );
    let inputs = temp.write("inputs.jsonl", INPUTS);
    let (pb, pc) = (free_port(), free_port());
    let _b = start_worker(pb, TOKEN, "b", &[], &[]);
    let _c = start_worker(pc, TOKEN, "c", &[], &[]);
    let (tb, tc) = (tap(pb), tap(pc));
    let peers = temp.write("peers.json", &peers_file("a", &[("b", tb.port), ("c", tc.port)], placement));
    let out = run(
        &temp,
        &net,
        &inputs,
        &temp.path("t.json"),
        &["--peers", peers.to_str().expect("a path")],
        &[],
    );
    assert!(out.status.success(), "the run failed: {}", stderr(&out));
    (tb.targets(), tc.targets(), count(&stdout(&out), "\"n\":1"))
}

/// A key naming a counted entry places all its copies; a range key places a
/// span (inclusive); a key naming one copy still works. Where keys overlap the
/// most specific wins: a copy over a range over the entry.
#[test]
fn copies_are_placed_by_entry_by_range_and_by_copy() {
    assert_eq!(placed_copies(r#"{"d": "b"}"#), (6, 0, 6), "the entry");
    assert_eq!(placed_copies(r#"{"d-0..d-3": "b", "d-4..d-5": "c"}"#), (4, 2, 6), "two ranges");
    assert_eq!(
        placed_copies(r#"{"d-0": "c", "d-1": "b", "d-2..d-2": "b"}"#),
        (2, 1, 6),
        "a copy, a one-copy range, the rest here"
    );
    // The entry for all, a range over it, one copy over the range.
    assert_eq!(
        placed_copies(r#"{"d": "b", "d-4..d-5": "c", "d-5": "b"}"#),
        (5, 1, 6),
        "a copy beats a range beats the entry"
    );
}

/// Two counted entries paired by a group link (decision 0037), `d` placed on
/// peer `b` and `e` on peer `c`: each copy of `d` still reaches only its own
/// pair, so each peer is sent four calls and four answers come back.
#[test]
fn paired_copies_on_different_peers_reach_only_their_pair() {
    let temp = Temp::new("paired");
    let net = temp.write(
        "net.json",
        r#"{
  "version": 0,
  "name": "paired",
  "neurons": [
    {"id": "src", "description": "in", "source": true},
    {"id": "d", "description": "echo", "run": ["/bin/cat"], "count": 4},
    {"id": "e", "description": "echo", "run": ["/bin/cat"], "count": 4}
  ],
  "links": [{"from": "src", "to": "d", "group": true}, {"from": "d", "to": "e", "group": true}]
}
"#,
    );
    let inputs = temp.write("inputs.jsonl", INPUTS);
    let (pb, pc) = (free_port(), free_port());
    let _b = start_worker(pb, TOKEN, "b", &[], &[]);
    let _c = start_worker(pc, TOKEN, "c", &[], &[]);
    let (tb, tc) = (tap(pb), tap(pc));
    let peers = temp.write(
        "peers.json",
        &peers_file("a", &[("b", tb.port), ("c", tc.port)], r#"{"d": "b", "e": "c"}"#),
    );
    let trace = temp.path("t.json");
    let out = run(&temp, &net, &inputs, &trace, &["--peers", peers.to_str().expect("a path")], &[]);
    assert!(out.status.success(), "the run failed: {}", stderr(&out));
    assert_eq!((tb.targets(), tc.targets()), (4, 4), "four copies on each peer, none more");
    assert_eq!(count(&stdout(&out), "\"n\":1"), 4, "four answers, one from each e copy");
    let text = std::fs::read_to_string(&trace).expect("the trace");
    for i in 0..4 {
        let from_d = format!("\"from\":\"d-{i}\",\"to\":[\"e-{i}\"]");
        assert!(text.contains(&from_d), "d-{i} reaches e-{i}");
        assert!(
            !text.contains(&format!("\"from\":\"d-{i}\",\"to\":[\"e-{}\"", (i + 1) % 4)),
            "d-{i} reaches no other copy"
        );
    }
}

/// What the engine says of a placement it cannot keep: the run is refused and
/// nothing starts.
#[test]
fn a_placement_of_copies_that_cannot_be_kept_is_refused() {
    let temp = Temp::new("copies-refused");
    let net = temp.write(
        "net.json",
        r#"{
  "version": 0,
  "name": "refused",
  "neurons": [
    {"id": "src", "description": "in", "source": true},
    {"id": "d", "description": "echo", "run": ["/bin/cat"], "count": 4},
    {"id": "e", "description": "echo", "run": ["/bin/cat"], "count": 4},
    {"id": "w", "description": "echo", "run": ["/bin/cat"]}
  ],
  "links": [{"from": "src", "to": "d", "group": true}]
}
"#,
    );
    let inputs = temp.write("inputs.jsonl", INPUTS);
    let cases = [
        (r#"{"d-0..d-4": "b"}"#, "'d' has 4 copies (0 to 3)"),
        (r#"{"d-3..d-1": "b"}"#, "is reversed"),
        (r#"{"w-0..w-1": "b"}"#, "'w' is not a counted entry"),
        (r#"{"d-0..d-2": "b", "d-2..d-3": "b"}"#, "overlaps the range 'd-0..d-2'"),
        (r#"{"d-0..e-3": "b"}"#, "spans two entries, 'd' and 'e'"),
        (r#"{"d-0..d-": "b"}"#, "is not a range of copies"),
        (r#"{"d-00..d-01": "b"}"#, "is not a range of copies"),
        (r#"{"d-0..d-3..d-5": "b"}"#, "is not a range of copies"),
        (r#"{"d-9": "b"}"#, "does not declare"),
    ];
    for (placement, says) in cases {
        let peers = temp.write("peers.json", &peers_text(free_port(), TOKEN, placement));
        let out = run(
            &temp,
            &net,
            &inputs,
            &temp.path("t.json"),
            &["--peers", peers.to_str().expect("a path")],
            &[],
        );
        assert!(!out.status.success(), "{placement} must refuse the run");
        assert!(stderr(&out).contains(says), "{placement}: the refusal reads: {}", stderr(&out));
    }
}

/// Compare two traces event for event (t zeroed, ids renormalised).
fn same_trace(a: &Path, b: &Path) {
    let (a, b) = (events(a), events(b));
    assert_eq!(a.len(), b.len(), "the event counts differ: {:?} vs {:?}", a, b);
    for (i, (x, y)) in a.iter().zip(&b).enumerate() {
        assert!(
            x.deep_eq(y),
            "event {} differs:\n  local: {}\n  peers: {}",
            i,
            json::write(x),
            json::write(y)
        );
    }
}

/// A counted entry split over two peers is the local run: the same answers and
/// the same events. The copies wait a second times their number, so the
/// answers come in one order wherever they run (0.1 s was too close for a
/// macOS runner, issue #110).
#[test]
fn a_counted_entry_split_over_two_peers_is_the_local_run() {
    let temp = Temp::new("copies-split");
    let net = temp.write(
        "net.json",
        r#"{
  "version": 0,
  "name": "split",
  "neurons": [
    {"id": "src", "description": "in", "source": true},
    {"id": "d", "description": "echo", "run": ["/bin/sh", "-c", "read line; sleep {i}; printf '{\"c\":{i},\"got\":%s}' \"$line\""], "count": 4, "timeout": 20000}
  ],
  "links": [{"from": "src", "to": "d", "group": true}]
}
"#,
    );
    let inputs = temp.write("inputs.jsonl", INPUTS);
    let local = run(&temp, &net, &inputs, &temp.path("local.json"), &[], &[]);
    assert!(local.status.success(), "the local run failed: {}", stderr(&local));
    let (pb, pc) = (free_port(), free_port());
    let _b = start_worker(pb, TOKEN, "b", &[], &[]);
    let _c = start_worker(pc, TOKEN, "c", &[], &[]);
    let peers = temp.write(
        "peers.json",
        &peers_file("a", &[("b", pb), ("c", pc)], r#"{"d-0..d-1": "b", "d-2..d-3": "c"}"#),
    );
    let split = run(
        &temp,
        &net,
        &inputs,
        &temp.path("split.json"),
        &["--peers", peers.to_str().expect("a path")],
        &[],
    );
    assert!(split.status.success(), "the split run failed: {}", stderr(&split));
    assert_eq!(count(&stdout(&split), "\"got\""), 4, "{}", stdout(&split));
    assert_eq!(stdout(&local), stdout(&split));
    same_trace(&temp.path("local.json"), &temp.path("split.json"));
}

/// A shared serve (2.10) whose copies are placed apart is one process for
/// each place, one connection to each peer, and the local shared run's trace.
/// `placement` is for four copies; `peers` how many places are peers, and
/// `here` whether any place is this machine.
fn shared_split(placement: &str, peers: usize, here: bool) {
    let temp = Temp::new("shared-split");
    let log = temp.path("starts.log");
    temp.write(
        "w.neuron.json",
        &format!(
            "{{\"version\": 0, \"description\": \"keeps a state for each entry\", \"share\": true, \"serve\": [\"python3\", \"{}\", \"{}\"]}}",
            progs("share_echo.py"),
            log.to_string_lossy()
        ),
    );
    let net = temp.write(
        "network.json",
        r#"{
  "version": 0, "name": "shared-split", "description": "four copies, one process a place",
  "neurons": [
    {"id": "src", "source": true},
    {"id": "d", "neuron": "w.neuron.json", "count": 4, "args": ["--n", "{i}"]}
  ],
  "links": [{"from": "src", "to": "d", "group": true}]
}
"#,
    );
    let inputs = temp.write("inputs.jsonl", INPUTS);
    let local = run(&temp, &net, &inputs, &temp.path("local.json"), &[], &[]);
    assert!(local.status.success(), "the local run failed: {}", stderr(&local));
    assert_eq!(std::fs::read_to_string(&log).unwrap_or_default(), "start\n", "one process locally");
    std::fs::remove_file(&log).expect("the log");

    let (pb, pc) = (free_port(), free_port());
    let _b = start_worker(pb, TOKEN, "b", &[], &["--serve"]);
    let _c = start_worker(pc, TOKEN, "c", &[], &["--serve"]);
    let (tb, tc) = (tap(pb), tap(pc));
    let file = temp.write("peers.json", &peers_file("a", &[("b", tb.port), ("c", tc.port)], placement));
    let split = run(
        &temp,
        &net,
        &inputs,
        &temp.path("split.json"),
        &["--peers", file.to_str().expect("a path")],
        &[],
    );
    assert!(split.status.success(), "the split run failed: {}", stderr(&split));
    assert_eq!(count(&stdout(&split), "\"calls\":1"), 4, "{}", stdout(&split));
    let places = peers + here as usize;
    let started = std::fs::read_to_string(&log).unwrap_or_default();
    assert_eq!(started.lines().count(), places, "one process a place: {started:?}");
    let taps = [&tb, &tc];
    for (i, t) in taps.iter().enumerate() {
        let used = i < peers;
        assert_eq!(
            t.conns.load(Ordering::SeqCst),
            used as usize,
            "one connection to a peer that has copies"
        );
        assert_eq!(t.of("serve_start"), used as usize, "one process on it");
    }
    same_trace(&temp.path("local.json"), &temp.path("split.json"));
}

#[test]
fn a_shared_serve_split_over_two_peers_is_two_processes() {
    shared_split(r#"{"d-0..d-1": "b", "d-2..d-3": "c"}"#, 2, false);
    // The entry's key, and a range taking part of it elsewhere.
    shared_split(r#"{"d": "b", "d-2..d-3": "c"}"#, 2, false);
}

#[test]
fn a_shared_serve_split_between_a_peer_and_this_machine_is_two_processes() {
    shared_split(r#"{"d-0..d-1": "b"}"#, 1, true);
}

/// A large count of neurons over four peers by four range keys: one
/// connection to each, and every call answered. The count is 300 (see the one
/// peer's test above): its programs are one process each, and a runner allows
/// about 1,300 processes a user.
#[test]
fn a_large_count_of_copies_over_four_peers_use_four_connections() {
    let temp = Temp::new("copies-thousand");
    let net = temp.write(
        "net.json",
        r#"{
  "version": 0,
  "name": "thousand",
  "neurons": [
    {"id": "src", "description": "in", "source": true},
    {"id": "d", "description": "echo", "run": ["/bin/sh", "-c", "read -r x; echo \"$x\"; exec sleep 0.3"], "count": 300, "timeout": 60000}
  ],
  "links": [{"from": "src", "to": "d", "group": true}]
}
"#,
    );
    let inputs = temp.write("inputs.jsonl", INPUTS);
    let names = ["p", "q", "r", "s"];
    let workers: Vec<(Worker, u16)> = names
        .iter()
        .map(|n| {
            let port = free_port();
            (start_worker(port, TOKEN, n, &[], &[]), port)
        })
        .collect();
    let taps: Vec<Tap> = workers.iter().map(|(_, port)| tap(*port)).collect();
    let list: Vec<(&str, u16)> = names.iter().zip(&taps).map(|(n, t)| (*n, t.port)).collect();
    let placement = r#"{"d-0..d-74": "p", "d-75..d-149": "q", "d-150..d-224": "r", "d-225..d-299": "s"}"#;
    let peers = temp.write("peers.json", &peers_file("a", &list, placement));
    let out = run(
        &temp,
        &net,
        &inputs,
        &temp.path("t.json"),
        &["--peers", peers.to_str().expect("a path")],
        &[],
    );
    assert!(out.status.success(), "the run failed: {}", stderr(&out));
    assert_eq!(count(&stdout(&out), "\"n\":1"), 300, "all answers");
    for t in &taps {
        assert_eq!(t.conns.load(Ordering::SeqCst), 1, "one connection to each peer");
        assert_eq!(t.targets(), 75, "each peer was sent its span");
    }
}

/// The processes of a split shared serve are independent: a crash on one
/// place fails its open call, restarts it there, and the entries of the other
/// place go on answering; the restarted process answers its place's next call.
#[test]
fn a_crash_on_one_place_of_a_shared_serve_leaves_the_other_alone() {
    let temp = Temp::new("shared-crash");
    let log = temp.path("starts.log");
    temp.write(
        "w.neuron.json",
        &format!(
            "{{\"version\": 0, \"description\": \"crashes when asked for x\", \"share\": true, \"serve\": [\"python3\", \"{}\", \"{}\"]}}",
            progs("share_crash.py"),
            log.to_string_lossy()
        ),
    );
    let net = temp.write(
        "network.json",
        r#"{
  "version": 0, "name": "shared-crash", "description": "x and z on a peer, y here",
  "neurons": [
    {"id": "sx", "source": true}, {"id": "sy", "source": true}, {"id": "sz", "source": true},
    {"id": "x", "neuron": "w.neuron.json"}, {"id": "y", "neuron": "w.neuron.json"}, {"id": "z", "neuron": "w.neuron.json"}
  ],
  "links": [{"from": "sx", "to": "x"}, {"from": "sy", "to": "y"}, {"from": "sz", "to": "z"}]
}
"#,
    );
    // z is asked well after the crash and the restart's backoff.
    let inputs = temp.write(
        "inputs.jsonl",
        "{\"at\": 0, \"source\": \"sx\", \"payload\": 1}\n{\"at\": 0, \"source\": \"sy\", \"payload\": 1}\n{\"at\": 3000, \"source\": \"sz\", \"payload\": 1}\n",
    );
    let port = free_port();
    let _peer = start_worker(port, TOKEN, "b", &[], &["--serve"]);
    let peers = temp.write("peers.json", &peers_text(port, TOKEN, r#"{"x": "b", "z": "b"}"#));
    let out = run(
        &temp,
        &net,
        &inputs,
        &temp.path("t.json"),
        &["--peers", peers.to_str().expect("a path")],
        &[],
    );
    assert!(out.status.success(), "the run failed: {}", stderr(&out));
    let said = stdout(&out);
    assert_eq!(count(&said, "\"as\":\"y\""), 1, "y answered: {said}");
    assert_eq!(count(&said, "\"as\":\"z\""), 1, "z answered after the restart: {said}");
    assert_eq!(count(&said, "\"as\":\"x\""), 0, "x never answered: {said}");
    let trace = std::fs::read_to_string(temp.path("t.json")).expect("the trace");
    assert_eq!(count(&trace, "\"code\":\"crash\""), 1, "one call crashed: {trace}");
    assert_eq!(count(&trace, "\"what\":\"restart\""), 1, "one restart, on the peer: {trace}");
    // Started once here, once on the peer, and once more on the peer.
    assert_eq!(std::fs::read_to_string(&log).unwrap_or_default().lines().count(), 3);
}

/// A worker whose stderr reader went away (a supervisor that closed its
/// pipe) still serves: its log lines are lost, not a panic that ends it.
#[test]
fn a_peer_with_a_dead_stderr_still_serves() {
    let temp = Temp::new("deadlog");
    let net = temp.write("net.json", NET);
    let inputs = temp.write("inputs.jsonl", INPUTS);
    let home = Temp::new("deadlog-worker");
    let port = free_port();
    let mut child = Command::new(engine())
        .current_dir(&home.dir)
        .args(["peer", "--listen", &format!("127.0.0.1:{}", port), "--token", TOKEN, "--name", "b"])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the peer starts");
    // The read end of stderr closes before the peer's first line: every write
    // to it fails from here.
    drop(child.stderr.take());
    let deadline = Instant::now() + Duration::from_secs(20);
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        if let Some(s) = child.try_wait().expect("wait") {
            panic!("the peer ended before listening: {s:?}");
        }
        assert!(Instant::now() < deadline, "the peer did not listen");
        std::thread::sleep(Duration::from_millis(20));
    }
    let peers = temp.write("peers.json", &peers_text(port, TOKEN, "{\"worker\": \"b\"}"));
    let out = run(
        &temp,
        &net,
        &inputs,
        &temp.path("t.json"),
        &["--peers", peers.to_str().expect("a path")],
        &[],
    );
    let alive = child.try_wait().expect("wait").is_none();
    let _ = child.kill();
    let _ = child.wait();
    assert!(out.status.success(), "the peer run failed: {}", stderr(&out));
    assert!(stdout(&out).contains("\"n\":1"), "the answer: {}", stdout(&out));
    assert!(alive, "the peer ended");
}

/// A hosted file's ground is the worker's own (decision 0035): with `--journal`
/// each deposit is a line in the worker's file, and a second worker started
/// on the same file carries it.
#[test]
fn a_hosted_graph_keeps_its_ground_in_a_journal() {
    let temp = Temp::new("graph-journal");
    // The simplest vault: one program that is both `entry` and `exit`; its
    // reply is the call's answer and deposits like any reply of the outer network.
    // The driver's copy of the file declares no ground (4.5 refuses one in a
    // composed file); the worker's, which is its own network, does.
    temp.write("inner.network.json", INNER);
    let inner = temp.write(
        "vault.network.json",
        r#"{
  "version": 0,
  "name": "vault",
  "neurons": [
    {"id": "vault", "description": "read", "run": ["/bin/sh", "-c", "read line; printf '{\"place\":\"notes/a.md\",\"amount\":1}'"]}
  ],
  "links": [],
  "entry": "vault",
  "exit": "vault",
  "ground": {"deposit": {"on": "place", "add": "amount"}, "evaporate": 0}
}
"#,
    );
    let outer = temp.write("outer.network.json", OUTER);
    let inputs = temp.write("inputs.jsonl", INPUTS);
    let journal = temp.path("vault.journal");
    let stream = temp.path("vault.stream");
    for expected in ["1", "2"] {
        let port = free_port();
        let _peer = start_worker(
            port,
            TOKEN,
            "b",
            &[],
            &[
                "--network",
                inner.to_str().expect("a path"),
                "--journal",
                journal.to_str().expect("a path"),
                "--stream",
                stream.to_str().expect("a path"),
            ],
        );
        let peers = temp.write("peers.json", &peers_text(port, TOKEN, "{\"graph\": \"b\"}"));
        let remote = run(
            &temp,
            &outer,
            &inputs,
            &temp.path("remote.json"),
            &["--peers", peers.to_str().expect("a path")],
            &[],
        );
        assert!(remote.status.success(), "the peer run failed: {}", stderr(&remote));
        // The deposit is an event of the worker's stream, like any outer reply.
        stream_until(&stream, "ground", 1);
        drop(_peer);
        // The worker is gone (its lock with it) before the file is read; the
        // second worker's file holds the first's deposit, compacted, and its own.
        let text = std::fs::read_to_string(&journal).expect("the journal");
        let last = text
            .lines()
            .rfind(|l| l.contains("\"ground\""))
            .unwrap_or_else(|| panic!("no ground line: {text} / {}", stderr(&remote)));
        assert!(last.contains(&format!("\"v\":{expected}")), "after worker {expected}: {text}");
    }
}

// -- Calls longer than an hour (decision 0042) ---------------------------------

fn long_call_net(temp: &Temp) -> PathBuf {
    temp.write(
        "network.json",
        r#"{"version": 0, "name": "long", "neurons": [
    {"id": "src", "source": true},
    {"id": "job", "run": ["/bin/sh", "-c", "read line; printf '{\"ok\":1}'"], "timeout": 7200000}
  ], "links": [{"from": "src", "to": "job"}]}"#,
    )
}

/// A worker runs a call that may take longer than an hour.
#[test]
fn a_peer_takes_a_call_that_may_last_longer_than_an_hour() {
    let temp = Temp::new("long-call");
    let port = free_port();
    let _peer = start_worker(port, TOKEN, "b", &[], &[]);
    let net = long_call_net(&temp);
    let inputs = temp.write("inputs.jsonl", "{\"at\":0,\"source\":\"src\",\"payload\":1}\n");
    let peers = temp.write("peers.json", &peers_text(port, TOKEN, r#"{"job": "b"}"#));
    let trace = temp.path("trace.json");
    let out = run(&temp, &net, &inputs, &trace, &["--peers", peers.to_str().unwrap()], &[]);
    assert!(stdout(&out).contains("\"ok\":1"), "{} {}", stdout(&out), stderr(&out));
}

/// A worker from before decision 0042 says no `longest` and would cut the call
/// to an hour, so it is not sent: the call fails at once and never started, in
/// either wire version.
#[test]
fn a_call_a_peer_would_cut_short_is_not_sent() {
    let why = "it runs a call for at most 3600000 ms, and 'job' may take 7200000 ms";
    not_sent_to_an_older_worker("cut-short", why, long_call_net);
}

/// A worker from before decision 0047 gives the program no descriptor 3, and
/// one that writes there would fail for it.
#[test]
fn a_call_that_may_claim_is_not_sent_to_an_older_worker() {
    let why = "its engine does not know `claims`, and 'job' may say what it used: update the peer's engine";
    not_sent_to_an_older_worker("deaf", why, |temp| {
        temp.write(
            "net.json",
            r#"{"version": 0, "name": "deaf", "budget": {"cents": 9}, "neurons": [{"id": "src", "source": true},
  {"id": "job", "run": ["/bin/cat"], "cost": {"cents": 2}, "claims": true}], "links": [{"from": "src", "to": "job"}]}"#,
        )
    });
}

fn not_sent_to_an_older_worker(tag: &str, why: &str, net: impl Fn(&Temp) -> PathBuf) {
    for v in [1u64, 2] {
        let temp = Temp::new(&format!("{tag}-{v}"));
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("a port");
        let port = listener.local_addr().expect("its address").port();
        let (tx, sent) = std::sync::mpsc::channel::<String>();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut writer = stream.try_clone().expect("a second handle");
                let mut lines = BufReader::new(stream).lines();
                let offered = lines.next().and_then(Result::ok).unwrap_or_default();
                let offer = json::parse(&offered)
                    .ok()
                    .and_then(|h| h.get("v").and_then(Value::as_u64))
                    .unwrap_or(0);
                if offer > v {
                    let _ = writer.write_all(b"{\"type\":\"hello\",\"ok\":false,\"error\":\"this peer speaks wire version 1\"}\n");
                    continue;
                }
                let ok = format!("{{\"type\":\"hello\",\"v\":{v},\"peer\":\"b\",\"mode\":\"program\",\"ok\":true}}\n");
                let _ = writer.write_all(ok.as_bytes());
                // A line that does come closes the connection, which ends the
                // call: nothing here would answer it for two hours.
                if let Some(Ok(line)) = lines.next() {
                    let _ = tx.send(line);
                }
            }
        });
        let net = net(&temp);
        let inputs = temp.write("inputs.jsonl", "{\"at\":0,\"source\":\"src\",\"payload\":1}\n");
        let peers = temp.write("peers.json", &peers_text(port, TOKEN, r#"{"job": "b"}"#));
        let trace = temp.path("trace.json");
        run(&temp, &net, &inputs, &trace, &["--peers", peers.to_str().unwrap()], &[]);
        let said = std::fs::read_to_string(&trace).expect("a trace");
        assert!(said.contains(why), "v{v}: {said}");
        assert!(sent.try_recv().is_err(), "v{v}: the call was sent");
    }
}
