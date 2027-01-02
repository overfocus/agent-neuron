//! Peers reached through a command (decision 0052): the wire on the input and output of something like
//! `ssh box neuron-engine peer --stdio`. Here the command is the engine itself, or a small `sh` around it.
use rust_engine::json::{self, Value};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

struct Temp(PathBuf);

impl Temp {
    fn new() -> Temp {
        let dir = std::env::temp_dir().join(format!(
            "neuron-through-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        Temp(dir)
    }
    fn write(&self, name: &str, text: &str) {
        std::fs::write(self.0.join(name), text).expect("write");
    }
    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.0.join(name)).unwrap_or_default()
    }
    /// A peers file whose one peer, `box`, is this `sh` script with the engine as `$E`, and `w` placed on it.
    fn through(&self, script: &str) {
        self.write("way.sh", &format!("E='{}'\n{script}\n", env!("CARGO_BIN_EXE_neuron-engine")));
        self.write(
            "peers.json",
            r#"{"version": 0, "peers": [{"name": "box", "through": ["sh", "way.sh"]}], "placement": {"w": "box"}}"#,
        );
    }
    /// A network of a source and `w`, whose other members are these, and this many inputs at once.
    fn net(&self, w: &str, inputs: usize) {
        self.write(
            "net.json",
            &format!(r#"{{"version": 0, "name": "t", "neurons": [{{"id": "s", "source": true}}, {{"id": "w", {w}}}], "links": [{{"from": "s", "to": "w"}}]}}"#),
        );
        let lines: String = (0..inputs)
            .map(|i| format!("{{\"at\": 0, \"source\": \"s\", \"payload\": {i}}}\n"))
            .collect();
        self.write("in.jsonl", &lines);
    }
    fn engine(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_neuron-engine"));
        c.args(args).current_dir(&self.0).stdin(Stdio::null());
        c
    }
    fn run(&self, extra: &[&str]) -> Output {
        let args = ["run", "net.json", "--inputs", "in.jsonl", "--trace", "trace.json"];
        self.engine(&[&args, extra].concat()).output().expect("the engine runs")
    }
    fn placed(&self) -> Output {
        self.run(&["--peers", "peers.json"])
    }
    /// The trace's events, but for the times.
    fn events(&self) -> Vec<Value> {
        let trace = json::parse(&self.read("trace.json")).expect("a trace");
        let events = trace.get("events").and_then(Value::as_arr).expect("events").to_vec();
        let timeless = |e: Value| match e {
            Value::Obj(m) => Value::Obj(m.into_iter().filter(|(k, _)| k != "t" && k != "ms").collect()),
            other => other,
        };
        events.into_iter().map(timeless).collect()
    }
    fn error(&self) -> String {
        let of = |e: &Value, k: &str| e.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let events = self.events();
        let error = events.iter().find(|e| of(e, "type") == "error").expect("an error");
        of(error, "message")
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).to_string()
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(8);
    while !done() {
        assert!(Instant::now() < end, "never: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn alive(pid: &str) -> bool {
    assert!(!pid.trim().is_empty(), "no process id was written");
    let out = Command::new("ps").args(["-o", "stat=", "-p", pid.trim()]).output().expect("ps");
    let stat = text(&out.stdout);
    !stat.trim().is_empty() && !stat.trim().starts_with('Z')
}

const PEER: &str = "echo $$ >> pids\nexec \"$E\" peer --stdio --name box";

#[test]
fn twenty_calls_through_one_command_are_the_local_calls() {
    let temp = Temp::new();
    temp.net(r#""run": ["sh", "-c", "read n; echo \"{\\\"n\\\":$n}\""], "maxInflight": 1"#, 20);
    temp.through(PEER);
    let local = temp.run(&[]);
    let here = temp.events();
    let there = temp.placed();
    assert!(there.status.success(), "{}", text(&there.stderr));
    assert_eq!(text(&there.stdout), text(&local.stdout));
    assert_eq!(temp.events(), here);
    assert_eq!(temp.read("pids").lines().count(), 1, "one connection, so one command");
    assert!(!alive(temp.read("pids").trim()), "the peer outlived the run");
}

#[test]
fn a_serve_neuron_and_a_whole_network_work_through_a_command() {
    let temp = Temp::new();
    temp.write(
        "w.sh",
        r#"read hello; echo '{"v":1,"type":"ready"}'; echo $$ > w.pid
while read l; do re=${l#*\"re\":}; echo "{\"type\":\"answer\",\"re\":${re%%[!0-9]*},\"payload\":\"hi\"}"; done"#,
    );
    temp.net(r#""serve": ["sh", "w.sh"]"#, 2);
    temp.through("exec \"$E\" peer --stdio --serve");
    let out = temp.placed();
    assert_eq!(text(&out.stdout), "hi\nhi\n", "{}", text(&out.stderr));
    until("the serve program is gone", || !alive(&temp.read("w.pid")));

    temp.write(
        "inner.json",
        r#"{"version": 0, "name": "i", "neurons": [{"id": "a", "run": ["sh", "-c", "cat >/dev/null; echo 7"]}], "links": [], "entry": "a", "exit": "a"}"#,
    );
    temp.net(r#""network": "inner.json""#, 1);
    temp.through("exec \"$E\" peer --stdio --network inner.json");
    let out = temp.placed();
    assert_eq!(text(&out.stdout), "7\n", "{}", text(&out.stderr));
}

/// What made a tunnel leave its peers behind: nothing ended them when the driver was gone.
#[test]
fn a_driver_that_is_killed_leaves_nothing_running() {
    let temp = Temp::new();
    temp.net(r#""run": ["sh", "-c", "echo $$ > w.pid; sleep 30; echo 1"]"#, 1);
    temp.through(PEER);
    let mut driver = temp
        .engine(&["run", "net.json", "--inputs", "in.jsonl", "--peers", "peers.json"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("the engine starts");
    until("the program runs", || temp.read("w.pid").ends_with('\n'));
    assert!(alive(&temp.read("pids")) && alive(&temp.read("w.pid")));
    driver.kill().expect("killed");
    let _ = driver.wait();
    until("the peer is gone", || !alive(&temp.read("pids")));
    until("its program is gone", || !alive(&temp.read("w.pid")));
}

/// The command dies in a call (the link is cut): the call fails at once, and the next one starts it again.
#[test]
fn a_command_that_dies_fails_its_calls_and_is_started_again() {
    let temp = Temp::new();
    temp.net(
        r#""maxInflight": 1, "run": ["sh", "-c", "[ -f cut ] && echo 2 && exit; touch cut; kill -9 $(cat pids); sleep 30"]"#,
        2,
    );
    temp.through(PEER);
    let began = Instant::now();
    let out = temp.placed();
    assert_eq!(text(&out.stdout), "2\n", "{}", text(&out.stderr));
    assert!(temp.error().contains("peer box: "), "{}", temp.error());
    assert!(began.elapsed() < Duration::from_secs(10));
    assert_eq!(temp.read("pids").lines().count(), 2);
}

#[test]
fn a_command_that_does_not_end_is_ended() {
    let temp = Temp::new();
    temp.net(r#""run": ["sh", "-c", "cat >/dev/null; echo 1"]"#, 1);
    temp.through("trap '' TERM\necho $$ > pids\n\"$E\" peer --stdio\nsleep 30 & echo $! > sleep.pid\nwait");
    let began = Instant::now();
    let out = temp.placed();
    assert_eq!(text(&out.stdout), "1\n", "{}", text(&out.stderr));
    assert!(began.elapsed() < Duration::from_secs(8), "{:?}", began.elapsed());
    until("the command is gone", || !alive(&temp.read("pids")));
    until("and what it started", || !alive(&temp.read("sleep.pid")));
}

#[test]
fn what_went_wrong_is_said_in_the_commands_own_words() {
    let temp = Temp::new();
    temp.net(r#""run": ["cat"]"#, 1);
    temp.through("echo 'box: Connection refused' >&2; exit 255");
    let out = temp.placed();
    assert_eq!(
        temp.error(),
        "exit 127: peer box: `sh` ended (exit status: 255): box: Connection refused"
    );
    assert!(
        text(&out.stderr).contains("peer box: box: Connection refused\n"),
        "{}",
        text(&out.stderr)
    );

    temp.through("printf 'Welcome to \\033[1mbox\\n'; exec \"$E\" peer --stdio");
    temp.placed();
    assert_eq!(
        temp.error(),
        "exit 127: peer box: `sh` printed \"Welcome to [1mbox\" where the peer should answer"
    );

    temp.write(
        "peers.json",
        r#"{"version": 0, "peers": [{"name": "box", "through": ["./not-here"]}], "placement": {"w": "box"}}"#,
    );
    temp.placed();
    assert!(temp.error().contains("cannot start `./not-here`"), "{}", temp.error());
}

#[test]
fn a_command_starts_in_the_folder_of_the_peers_file() {
    let temp = Temp::new();
    temp.net(r#""run": ["sh", "-c", "cat >/dev/null; cat here"]"#, 1);
    std::fs::create_dir(temp.0.join("sub")).expect("a folder");
    temp.write("sub/here", "5");
    temp.write(
        "sub/way",
        &format!("#!/bin/sh\nexec '{}' peer --stdio\n", env!("CARGO_BIN_EXE_neuron-engine")),
    );
    Command::new("chmod")
        .args(["755", "sub/way"])
        .current_dir(&temp.0)
        .status()
        .expect("chmod");
    temp.write(
        "sub/peers.json",
        r#"{"version": 0, "peers": [{"name": "box", "through": ["./way"]}], "placement": {"w": "box"}}"#,
    );
    let out = temp.run(&["--peers", "sub/peers.json"]);
    assert_eq!(text(&out.stdout), "5\n", "{}", text(&out.stderr));
}

#[test]
fn a_confined_run_asks_through_the_command_first() {
    let temp = Temp::new();
    temp.net(r#""run": ["/bin/sh", "-c", "cat secret 2>/dev/null || echo 3"]"#, 1);
    temp.write("secret", "4");
    temp.write("confine.json", r#"{"version": 0, "tools": []}"#);
    temp.through("exec \"$E\" peer --stdio");
    let open = temp.run(&["--peers", "peers.json", "--confine", "confine.json"]);
    assert!(!open.status.success() && text(&open.stdout).is_empty());
    let why = text(&open.stderr);
    // A kernel that cannot confine refuses the run for that, before any peer is asked.
    if cfg!(target_os = "linux") && !why.contains("peer box") {
        return;
    }
    assert!(why.contains("does not confine what it runs"), "{why}");
    temp.through("exec \"$E\" peer --stdio --confine confine.json");
    let held = temp.run(&["--peers", "peers.json", "--confine", "confine.json"]);
    assert_eq!(text(&held.stdout), "3\n", "{}", text(&held.stderr));
}

#[test]
fn peers_says_who_answers_and_runs_nothing() {
    let temp = Temp::new();
    temp.through("exec \"$E\" peer --stdio --at-once 3");
    let out = temp.engine(&["peers", "peers.json"]).output().expect("the engine runs");
    let said = text(&out.stdout);
    let want = format!(
        "ok   box: program, engine {}, does not confine, at most 3 at once, answered in ",
        env!("CARGO_PKG_VERSION")
    );
    assert!(out.status.success() && said.starts_with(&want), "{said}");

    temp.write(
        "peers.json",
        r#"{"version": 0, "placement": {}, "peers": [{"name": "a", "through": ["sh", "way.sh"]}, {"name": "b", "through": ["false"]}]}"#,
    );
    let out = temp.engine(&["peers", "peers.json"]).output().expect("the engine runs");
    let said = text(&out.stdout);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        said.starts_with("ok   a: ") && said.contains("\nfail b: `false` ended (exit status: 1)\n"),
        "{said}"
    );
}

#[test]
fn a_peer_is_an_address_or_a_command() {
    let temp = Temp::new();
    for (peer, want) in [
        (r#""through": ["a"], "token": "0123456789abcdef""#, "no `address` or `token`"),
        (r#""through": ["a"], "address": "127.0.0.1:1""#, "no `address` or `token`"),
        (r#""through": []"#, "`through` is not a command"),
        (r#""through": "ssh box""#, "`through` is not a command"),
        (r#""through": ["ssh", 1]"#, "`through` is not a command"),
        (r#""token": "0123456789abcdef""#, "has no `address` (or `through`)"),
    ] {
        temp.write(
            "peers.json",
            &format!(r#"{{"version": 0, "peers": [{{"name": "b", {peer}}}], "placement": {{}}}}"#),
        );
        let out = temp.engine(&["peers", "peers.json"]).output().expect("the engine runs");
        assert!(
            !out.status.success() && text(&out.stderr).contains(want),
            "{peer}: {}",
            text(&out.stderr)
        );
    }
}

#[test]
fn a_worker_has_one_way_in_and_reads_its_token_from_a_file() {
    let temp = Temp::new();
    temp.write("token", "0123456789abcdef\n");
    for wrong in [
        &["peer", "--stdio", "--token-file", "token"][..],
        &["peer", "--stdio", "--listen", "127.0.0.1:0"],
        &["peer", "--listen", "127.0.0.1:0"],
        &[
            "peer",
            "--listen",
            "127.0.0.1:0",
            "--token-file",
            "token",
            "--token",
            "0123456789abcdef",
        ],
    ] {
        let out = temp.engine(wrong).output().expect("the engine runs");
        assert_eq!(out.status.code(), Some(2), "{wrong:?}");
    }
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .expect("a port")
        .port();
    let at = format!("127.0.0.1:{port}");
    let mut worker = temp
        .engine(&["peer", "--listen", &at, "--token-file", "token"])
        .stderr(Stdio::null())
        .spawn()
        .expect("the worker starts");
    let ask = |token: &str| {
        let peers = format!(r#"{{"version": 0, "peers": [{{"name": "b", "address": "{at}", "token": "{token}"}}], "placement": {{}}}}"#);
        std::fs::write(Path::new(&temp.0).join("peers.json"), peers).expect("write");
        temp.engine(&["peers", "peers.json"])
            .output()
            .expect("the engine runs")
            .status
            .success()
    };
    until("the worker answers", || ask("0123456789abcdef"));
    let other = ask("0123456789abcdee");
    let _ = worker.kill();
    let _ = worker.wait();
    assert!(!other, "another token was taken");
}
