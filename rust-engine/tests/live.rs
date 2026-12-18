// A live run (decision 0020, S4b): `run <file> --inputs -` takes injections
// from standard input as they arrive and stays up until it closes. Tested
// through the engine binary, with the test as the producer: it writes a line,
// reads the answer while standard input is still open, and only then goes on.
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::time::Duration;

static COUNTER: AtomicUsize = AtomicUsize::new(0);

struct Temp {
    dir: PathBuf,
}

impl Temp {
    fn new(tag: &str) -> Temp {
        let dir = std::env::temp_dir().join(format!(
            "neuron-live-{}-{}-{}",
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

fn progs(name: &str) -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/progs")
        .join(name)
        .to_string_lossy()
        .to_string()
}

/// `src -> a`, where `a` is the neuron given (its kind and command, as JSON
/// members).
fn network(a: &str) -> String {
    format!(
        "{{\"version\": 0, \"name\": \"live\", \"neurons\": [{{\"id\": \"src\", \"source\": true}}, {{\"id\": \"a\", {}}}], \"links\": [{{\"from\": \"src\", \"to\": \"a\"}}]}}",
        a
    )
}

/// An echo in sh: the payload back, unchanged.
const ECHO: &str = "\"run\": [\"/bin/cat\"]";

struct Live {
    child: Child,
    stdin: Option<ChildStdin>,
    answers: Receiver<String>,
    refusals: Receiver<String>,
}

impl Live {
    fn start(temp: &Temp, net: &str, extra: &[&str]) -> Live {
        let net = temp.write("net.json", net);
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_neuron-engine"));
        cmd.arg("run").arg(&net).arg("--inputs").arg("-");
        for a in extra {
            cmd.arg(a);
        }
        let mut child = cmd
            .current_dir(&temp.dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("the engine starts");
        let lines = |r: Box<dyn std::io::Read + Send>| {
            let (tx, rx) = channel();
            std::thread::spawn(move || {
                for line in BufReader::new(r).lines().map_while(Result::ok) {
                    let _ = tx.send(line);
                }
            });
            rx
        };
        let answers = lines(Box::new(child.stdout.take().expect("stdout")));
        let refusals = lines(Box::new(child.stderr.take().expect("stderr")));
        let stdin = child.stdin.take();
        Live {
            child,
            stdin,
            answers,
            refusals,
        }
    }
    fn say(&mut self, line: &str) {
        let stdin = self.stdin.as_mut().expect("stdin is open");
        writeln!(stdin, "{}", line).expect("the engine reads");
        stdin.flush().expect("flush");
    }
    fn answer(&self) -> String {
        self.answers
            .recv_timeout(Duration::from_secs(10))
            .expect("an answer while the run is still up")
    }
    fn refusal(&self) -> String {
        loop {
            let line = self.refusals.recv_timeout(Duration::from_secs(10)).expect("a line on stderr");
            if line.starts_with("refused an injection") {
                return line;
            }
        }
    }
    fn running(&mut self) -> bool {
        self.child.try_wait().expect("try_wait").is_none()
    }
    /// Close standard input and wait for the run to end.
    fn finish(mut self) -> (i32, Vec<String>) {
        drop(self.stdin.take());
        let status = self.child.wait().expect("the run ends");
        let mut rest = Vec::new();
        while let Ok(line) = self.refusals.recv_timeout(Duration::from_millis(500)) {
            rest.push(line);
        }
        (status.code().unwrap_or(-1), rest)
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

#[test]
fn an_injection_is_answered_while_the_run_is_still_up() {
    let temp = Temp::new("answers");
    let stream = temp.path("stream.jsonl");
    let mut live = Live::start(&temp, &network(ECHO), &["--stream", &stream.to_string_lossy()]);
    live.say("{\"source\": \"src\", \"payload\": {\"n\": 1}}");
    assert_eq!(live.answer(), "{\"n\":1}");
    // Quiet now, and standard input is still open: the run waits.
    std::thread::sleep(Duration::from_millis(400));
    assert!(live.running(), "a quiet live run stays up");
    live.say("{\"source\": \"src\", \"payload\": \"second\"}");
    assert_eq!(live.answer(), "second");
    // The stream has the first trace's events before the run is over.
    let so_far = std::fs::read_to_string(&stream).expect("the stream");
    assert!(so_far.matches("\"type\":\"finished\"").count() >= 1, "{}", so_far);
    let (code, stderr) = live.finish();
    assert_eq!(code, 0, "{}", stderr.join("\n"));
    assert!(stderr.iter().any(|l| l.starts_with("ran live: ")), "{}", stderr.join("\n"));
    let all = std::fs::read_to_string(&stream).expect("the stream");
    assert_eq!(all.matches("\"type\":\"finished\"").count(), 2, "{}", all);
    assert_eq!(all.matches("\"type\":\"answer\"").count(), 2, "{}", all);
}

#[test]
fn a_serve_neuron_keeps_its_state_across_live_injections() {
    let temp = Temp::new("state");
    let stream = temp.path("stream.jsonl");
    let net = network(&format!("\"serve\": [\"python3\", \"{}\"]", progs("counter_serve.py")));
    let mut live = Live::start(&temp, &net, &["--stream", &stream.to_string_lossy()]);
    for want in 1..=3 {
        live.say("{\"source\": \"src\", \"payload\": 1}");
        assert_eq!(live.answer(), format!("{{\"count\":{}}}", want));
        std::thread::sleep(Duration::from_millis(100));
    }
    let (code, stderr) = live.finish();
    assert_eq!(code, 0, "{}", stderr.join("\n"));
}

/// A serve process that dies while nothing runs is restarted: the producer may
/// still inject, so the run is open (6.2 rule 6). No input asks for the
/// restart.
#[test]
fn a_serve_neuron_that_dies_idle_is_restarted_for_the_next_injection() {
    let temp = Temp::new("idle-death");
    let stream = temp.path("stream.jsonl");
    let net = network(&format!("\"serve\": [\"python3\", \"{}\"]", progs("serve_once.py")));
    let mut live = Live::start(&temp, &net, &["--stream", &stream.to_string_lossy()]);
    live.say("{\"source\": \"src\", \"payload\": 1}");
    let first = live.answer();
    // Wait for the restart itself: it comes with no input to ask for it.
    let restarted = || {
        let so_far = std::fs::read_to_string(&stream).expect("the stream");
        so_far.contains("\"what\":\"restart\"")
    };
    let mut waits = 0;
    while !restarted() {
        waits += 1;
        assert!(waits < 200, "no restart in 10 s");
        std::thread::sleep(Duration::from_millis(50));
    }
    live.say("{\"source\": \"src\", \"payload\": 2}");
    assert_ne!(live.answer(), first, "a new process answers");
    let (code, stderr) = live.finish();
    assert_eq!(code, 0, "{}", stderr.join("\n"));
}

/// The same while the run is still starting: `a` dies before `b` is ready,
/// and the start-up waits for both.
#[test]
fn a_serve_that_dies_while_another_starts_is_restarted() {
    let temp = Temp::new("start-death");
    let stream = temp.path("stream.jsonl");
    let prog = progs("serve_start.py");
    let net = format!(
        r#"{{"version": 0, "name": "live", "neurons": [{{"id": "src", "source": true}}, {{"id": "a", "serve": ["python3", "{prog}", "0", "{}"]}}, {{"id": "b", "serve": ["python3", "{prog}", "1500"]}}], "links": [{{"from": "src", "to": "a"}}, {{"from": "src", "to": "b"}}]}}"#,
        temp.path("marker").to_string_lossy()
    );
    let mut live = Live::start(&temp, &net, &["--stream", &stream.to_string_lossy()]);
    live.say("{\"source\": \"src\", \"payload\": 1}");
    assert_eq!(live.answer(), "up");
    let (code, stderr) = live.finish();
    assert_eq!(code, 0, "{}", stderr.join("\n"));
}

/// A serve that fails for good during the start-up ends it later than the last
/// `ready`: time zero is that end, so no input of an ordinary run is dated
/// before it and `b`, which is well, answers every one in time.
#[test]
fn a_serve_that_fails_for_good_in_the_start_up_does_not_date_the_run_back() {
    let temp = Temp::new("start-gone");
    let stream = temp.path("stream.jsonl");
    let prog = progs("serve_start.py");
    let net = temp.write(
        "net.json",
        &format!(
            r#"{{"version": 0, "name": "gone", "neurons": [{{"id": "src", "source": true}}, {{"id": "a", "serve": ["python3", "{prog}", "0", "{}", "gone"]}}, {{"id": "b", "serve": ["python3", "{prog}", "1000"], "timeout": 2000}}], "links": [{{"from": "src", "to": "a"}}, {{"from": "src", "to": "b"}}]}}"#,
            temp.path("marker").to_string_lossy()
        ),
    );
    let inputs = temp.write(
        "inputs.jsonl",
        "{\"at\": 0, \"source\": \"src\", \"payload\": 1}\n{\"at\": 500, \"source\": \"src\", \"payload\": 2}\n",
    );
    let out = Command::new(env!("CARGO_BIN_EXE_neuron-engine"))
        .arg("run")
        .arg(&net)
        .arg("--inputs")
        .arg(&inputs)
        .arg("--stream")
        .arg(&stream)
        .current_dir(&temp.dir)
        .output()
        .expect("the engine runs");
    let all = std::fs::read_to_string(&stream).expect("the stream");
    let said = String::from_utf8_lossy(&out.stderr);
    assert_eq!(all.matches("\"type\":\"quiet\"").count(), 2, "`b` answers both: {all}{said}");
    assert_eq!(all.matches("\"code\":\"start\"").count(), 2, "`a` is failed: {all}{said}");
    assert!(!all.contains("\"code\":\"timeout\""), "{all}");
}

/// The processes whose ids a test program wrote to `pids`, and those of them
/// that still live. What lives is killed, so a failing test leaves nothing.
fn left_behind(pids: &Path) -> (usize, Vec<String>) {
    let all = std::fs::read_to_string(pids).unwrap_or_default();
    let signal = |sig: &str, pid: &str| {
        Command::new("/bin/kill")
            .args([sig, pid])
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    };
    let alive: Vec<String> = all.lines().filter(|p| signal("-0", p)).map(str::to_string).collect();
    for pid in &alive {
        signal("-9", pid);
    }
    (all.lines().count(), alive)
}

/// Every crash leaves a group of its own to kill, also when the next crash
/// comes before the first group's 2 s are over (6.3).
#[test]
fn every_crash_of_a_serve_has_its_group_killed() {
    let temp = Temp::new("leaves");
    let stream = temp.path("stream.jsonl");
    let pids = temp.path("pids");
    let net = network(&format!(
        "\"serve\": [\"python3\", \"{}\", \"{}\", \"100\"]",
        progs("serve_leaves.py"),
        pids.to_string_lossy()
    ));
    let mut live = Live::start(&temp, &net, &["--stream", &stream.to_string_lossy()]);
    // The fifth short life fails the neuron, about 3 s after the first.
    let mut waits = 0;
    while std::fs::read_to_string(&pids).unwrap_or_default().lines().count() < 5 {
        waits += 1;
        assert!(waits < 400, "the serve was not started five times in 20 s");
        std::thread::sleep(Duration::from_millis(50));
    }
    live.say("{\"source\": \"src\", \"payload\": 1}");
    let (code, stderr) = live.finish();
    let (started, alive) = left_behind(&pids);
    assert_eq!(code, 0, "{}", stderr.join("\n"));
    assert_eq!((started, alive), (5, Vec::new()), "started, and still alive after the run");
    let all = std::fs::read_to_string(&stream).expect("the stream");
    assert_eq!(all.matches("\"what\":\"kill\"").count(), 5, "{}", all);
}

#[test]
fn a_line_the_engine_refuses_does_not_end_the_run() {
    let temp = Temp::new("refusals");
    let stream = temp.path("stream.jsonl");
    let mut live = Live::start(&temp, &network(ECHO), &["--stream", &stream.to_string_lossy()]);
    for (line, why) in [
        ("{ not json", "not JSON"),
        ("\u{a0}{\"source\": \"src\", \"payload\": 1}", "not JSON"),
        (
            "{\"at\": 5, \"source\": \"src\", \"payload\": 1}",
            "`at` counts from the start of a run",
        ),
        (
            "{\"source\": \"nobody\", \"payload\": 1}",
            "it names 'nobody', which is not a source",
        ),
        ("{\"source\": \"a\", \"payload\": 1}", "it names 'a', which is not a source"),
        (
            "{\"source\": \"src\", \"payload\": 1, \"budget\": {\"credits\": 1}}",
            "the injection carries a budget but the file has none",
        ),
    ] {
        live.say(line);
        let refusal = live.refusal();
        assert!(refusal.contains(why), "{} -> {}", line, refusal);
    }
    live.say("{\"source\": \"src\", \"payload\": \"still here\"}");
    assert_eq!(live.answer(), "still here");
    let (code, _) = live.finish();
    assert_eq!(code, 0);
    let all = std::fs::read_to_string(&stream).expect("the stream");
    assert_eq!(
        all.matches("\"type\":\"signal\"").count(),
        1,
        "only the good line was injected: {}",
        all
    );
}

#[test]
fn a_live_key_replaces_as_a_scheduled_one_does() {
    let temp = Temp::new("replaces");
    let stream = temp.path("stream.jsonl");
    // `a` takes a second to answer; a newer input with the same key cuts it.
    let slow = "\"run\": [\"/bin/sh\", \"-c\", \"/bin/sleep 1; /bin/cat\"]";
    let mut live = Live::start(&temp, &network(slow), &["--stream", &stream.to_string_lossy()]);
    live.say("{\"source\": \"src\", \"payload\": \"old\", \"replaces\": \"k\"}");
    std::thread::sleep(Duration::from_millis(200));
    live.say("{\"source\": \"src\", \"payload\": \"new\", \"replaces\": \"k\"}");
    assert_eq!(live.answer(), "new");
    let (code, _) = live.finish();
    assert_eq!(code, 0);
    let all = std::fs::read_to_string(&stream).expect("the stream");
    assert!(all.contains("\"reason\":\"replaced\",\"phase\":\"running\""), "{}", all);
    assert_eq!(all.matches("\"type\":\"answer\"").count(), 1, "{}", all);
}

#[test]
fn a_live_run_takes_a_stream_and_not_a_trace() {
    let temp = Temp::new("flags");
    let net = temp.write("net.json", &network(ECHO));
    let run = |extra: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_neuron-engine"))
            .arg("run")
            .arg(&net)
            .arg("--inputs")
            .arg("-")
            .args(extra)
            .current_dir(&temp.dir)
            .stdin(Stdio::null())
            .output()
            .expect("the engine runs")
    };
    for extra in [
        &[][..],
        &["--trace", "t.json"][..],
        &["--stream", "s.jsonl", "--trace", "t.json"][..],
    ] {
        let out = run(extra);
        assert_eq!(out.status.code(), Some(1), "{:?}", extra);
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("takes --stream <path> and not --trace"),
            "{:?}",
            extra
        );
    }
    // With a stream and standard input already closed: an empty run, over at once.
    let out = run(&["--stream", "s.jsonl"]);
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
}

fn signal(what: &str, pid: &str) -> bool {
    let status = Command::new("/bin/kill").args([what, pid]).stderr(Stdio::null()).status();
    status.expect("kill runs").success()
}

/// Whether the child that `serve_leaves.py` left is gone within a second. One
/// that is not is ended, so a failing test leaves nothing behind.
fn left_child_is_gone(pid: &str) -> bool {
    let gone = (0..100).any(|_| {
        std::thread::sleep(Duration::from_millis(10));
        !signal("-0", pid)
    });
    if !gone {
        signal("-KILL", pid);
    }
    gone
}

/// The pid `serve_leaves.py` wrote.
fn left_child(pids: &Path) -> String {
    let text = std::fs::read_to_string(pids).expect("the pids");
    text.lines().next().expect("a pid").to_string()
}

/// A signal to the engine ends what a program left behind as well: the leader
/// is gone and reaped, and its child, which ignores SIGTERM, waits for the
/// kill of its group. `life` is how long the leader lives by itself.
fn a_signal_ends_what_a_gone_leader_left(kind: &str, life: u64) {
    let temp = Temp::new("signal-leftover");
    let pids = temp.path("pids");
    let net = network(&format!(
        r#""{kind}": ["python3", "{}", "{}", "{life}"], "timeout": 1500"#,
        progs("serve_leaves.py"),
        pids.display()
    ));
    let stream = temp.path("stream.jsonl");
    let mut live = Live::start(&temp, &net, &["--stream", stream.to_str().expect("a path")]);
    live.say(r#"{"source": "src", "payload": 1}"#);
    let noted = (0..1000).any(|_| {
        std::thread::sleep(Duration::from_millis(10));
        std::fs::read_to_string(&stream).unwrap_or_default().contains(r#""term""#)
    });
    assert!(noted, "no term note: {:?}", std::fs::read_to_string(&stream));
    // The leader dies of the SIGTERM, if it was not gone already.
    std::thread::sleep(Duration::from_millis(300));
    let left = left_child(&pids);
    assert!(signal("-0", &left), "the child is there before the signal");
    assert!(signal("-TERM", &live.child.id().to_string()));
    assert_eq!(live.child.wait().expect("the engine ends").code(), Some(130));
    assert!(left_child_is_gone(&left), "the child outlived the engine");
}

#[test]
fn a_signal_ends_what_a_level_0_program_left() {
    a_signal_ends_what_a_gone_leader_left("run", 60_000);
}

#[test]
fn a_signal_ends_what_a_level_1_program_left() {
    a_signal_ends_what_a_gone_leader_left("serve", 300);
}

/// A level 0 call that ends takes what its program left with it (decision
/// 0001), while the run goes on.
#[test]
fn a_level_0_child_does_not_outlive_its_call() {
    let temp = Temp::new("call-leftover");
    let pids = temp.path("pids");
    let net = network(&format!(
        r#""run": ["python3", "{}", "{}", "0"]"#,
        progs("serve_leaves.py"),
        pids.display()
    ));
    let stream = temp.path("stream.jsonl");
    let mut live = Live::start(&temp, &net, &["--stream", stream.to_str().expect("a path")]);
    live.say(r#"{"source": "src", "payload": 1}"#);
    live.answer();
    assert!(left_child_is_gone(&left_child(&pids)), "the child outlived its call");
    assert!(live.running());
    assert_eq!(live.finish().0, 0);
}

/// The engine with what SIGHUP does set beforehand, whatever this test was
/// itself started under: `SIG_DFL`, or `SIG_IGN` as `nohup` does.
fn engine_with_sighup(temp: &Temp, what: &str, net: &str) -> Child {
    let net = temp.write("net.json", net);
    let inputs = temp.write("inputs.jsonl", "{\"at\": 0, \"source\": \"src\", \"payload\": 1}\n");
    let set = format!("import os, signal, sys; signal.signal(signal.SIGHUP, signal.{what}); os.execv(sys.argv[1], sys.argv[1:])");
    Command::new("python3")
        .args(["-c", &set, env!("CARGO_BIN_EXE_neuron-engine"), "run"])
        .arg(net)
        .arg("--inputs")
        .arg(inputs)
        .current_dir(&temp.dir)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("the engine starts")
}

/// Waits for a program to have written its line to `path`.
fn written(path: &Path) -> bool {
    (0..1000).any(|_| {
        std::thread::sleep(Duration::from_millis(10));
        std::fs::read_to_string(path).unwrap_or_default().contains('\n')
    })
}

/// Closing the terminal ends the programs with the engine.
#[test]
fn a_hangup_ends_the_programs_too() {
    let temp = Temp::new("hangup");
    let pid = temp.path("pid");
    let net = network(&format!(
        r#""run": ["/bin/sh", "-c", "echo $$ > {}; exec sleep 30"]"#,
        pid.display()
    ));
    let mut engine = engine_with_sighup(&temp, "SIG_DFL", &net);
    assert!(written(&pid), "the program starts");
    assert!(signal("-HUP", &engine.id().to_string()));
    let status = engine.wait().expect("the engine ends");
    assert!(left_child_is_gone(&left_child(&pid)), "the program outlived the engine");
    // As a shell reports a program that a hangup ended.
    assert_eq!(status.code(), Some(129), "{status}");
}

/// Started with the hangup ignored, the engine goes on ignoring it.
#[test]
fn a_run_under_nohup_outlives_a_hangup() {
    let temp = Temp::new("nohup");
    let (pid, done) = (temp.path("pid"), temp.path("done"));
    let net = network(&format!(
        r#""run": ["/bin/sh", "-c", "echo $$ > {}; sleep 1; echo done > {}"]"#,
        pid.display(),
        done.display()
    ));
    let mut engine = engine_with_sighup(&temp, "SIG_IGN", &net);
    assert!(written(&pid), "the program starts");
    assert!(signal("-HUP", &engine.id().to_string()));
    let status = engine.wait().expect("the engine ends");
    assert!(status.success() && done.exists(), "{status}");
}

/// A live run lets go of the work records of its forgotten traces, as the
/// page host does: what it holds stays bounded however long the producer
/// injects, and nothing writes to a record let go.
#[test]
fn a_live_run_lets_go_of_the_work_records_of_forgotten_traces() {
    use rust_engine::{engine::Engine, fixture::Input, host::Ev, json::Value};
    let temp = Temp::new("let-go");
    let file = temp.write("net.json", &network(r#""run": ["/bin/cat"]"#));
    let (outer, files) = rust_engine::runner::load_network_tree(&file).expect("the network loads");
    let mut eng = Engine::new_real(Vec::new(), 0);
    eng.plant(&outer, &files, Some(&temp.dir)).expect("it plants");
    eng.set_stream(Box::new(|_: Value| {}));
    assert!(eng.start_serves_err().is_none());
    let post = eng.go_live(Box::new(|_: &str| {}));
    let n = 400;
    let producer = std::thread::spawn(move || {
        for i in 0..n {
            let input = Input {
                at: 0,
                source: "src".into(),
                payload: Value::Int(i),
                replaces: None,
                budget: None,
            };
            post.post(Ev::Inject(Box::new(input)));
            std::thread::sleep(Duration::from_millis(3));
        }
        // The last calls end, and their traces are forgotten, while the run
        // is still live.
        std::thread::sleep(Duration::from_millis(1500));
        post.post(Ev::InputsClosed);
    });
    let _ = eng.run();
    producer.join().expect("the producer");
    let stats = eng.page_stats();
    let get = |k: &str| stats.get(k).and_then(Value::as_u64).unwrap_or(u64::MAX);
    assert_eq!(get("works"), n as u64, "{}", rust_engine::json::write(&stats));
    assert!(get("held") < 40, "most records let go: {}", rust_engine::json::write(&stats));
    assert_eq!(get("ghostWrites"), 0, "{}", rust_engine::json::write(&stats));
    // Each call was a process (level 0): its record goes too (issue #101).
    assert_eq!(get("procs"), n as u64, "{}", rust_engine::json::write(&stats));
    assert!(
        get("procsHeld") < 40,
        "most process records let go: {}",
        rust_engine::json::write(&stats)
    );
    assert_eq!(get("procGhostWrites"), 0, "{}", rust_engine::json::write(&stats));
}
