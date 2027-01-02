//! Machines that are started for a run and stopped after it (decision 0052, C). Here a machine is a file, `up-<name>`: `start` makes it,
//! `stop` removes it, and the way through works only while it is there. Whatever ends the run, no such file may be left.
#![cfg(unix)]
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

const START: &str = r#"echo "start $NEURON_MACHINE [$NEURON_MACHINE_AT] $NEURON_MACHINE_UNTIL" >> log; : > "up-$NEURON_MACHINE"; echo starting; echo "at-$NEURON_MACHINE""#;
const STOP: &str = r#"echo "stop $NEURON_MACHINE [$NEURON_MACHINE_AT] $NEURON_MACHINE_UNTIL" >> log; rm "up-$NEURON_MACHINE""#;
const THROUGH: &str = r#"[ -f "up-$NEURON_MACHINE" ] && [ "$NEURON_MACHINE_AT" = "at-$NEURON_MACHINE" ] || exit 9; exec "$E" peer --stdio"#;
const QUICK: &str = "cat >/dev/null; echo 1";

struct Temp(PathBuf);

impl Temp {
    /// A network of a source and `a`, with `a` on the machine `big`.
    fn new(a: &str) -> Temp {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("neuron-machines-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let temp = Temp(dir);
        temp.net(a, "cat >/dev/null");
        temp.write("in.jsonl", "{\"at\": 0, \"source\": \"s\", \"payload\": 1}\n");
        temp.scripts("", START, STOP, THROUGH);
        temp.peers(&[("big", "", 60_000)], r#""a": "big""#);
        temp
    }
    fn write(&self, name: &str, text: &str) {
        std::fs::write(self.0.join(name), text).expect("write");
    }
    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.0.join(name)).unwrap_or_default()
    }
    fn net(&self, a: &str, b: &str) {
        self.write("a.sh", a);
        self.write("b.sh", b);
        self.write(
            "net.json",
            r#"{"version": 0, "name": "t", "neurons": [{"id": "s", "source": true}, {"id": "a", "run": ["sh", "a.sh"]}, {"id": "b", "run": ["sh", "b.sh"]}],
                "links": [{"from": "s", "to": "a"}, {"from": "s", "to": "b"}]}"#,
        );
    }
    /// The three commands of the machines whose scripts begin with `p`.
    fn scripts(&self, p: &str, start: &str, stop: &str, through: &str) {
        for (name, text) in [("start", start), ("stop", stop), ("through", through)] {
            let engine = env!("CARGO_BIN_EXE_neuron-engine");
            self.write(&format!("{p}{name}.sh"), &format!("E='{engine}'\n{text}\n"));
        }
    }
    /// Peers by name, the beginning of their scripts, and `atMost`.
    fn peers(&self, list: &[(&str, &str, u64)], placement: &str) {
        let one = |(name, p, most): &(&str, &str, u64)| {
            format!(
                r#"{{"name": "{name}", "start": ["sh", "{p}start.sh"], "stop": ["sh", "{p}stop.sh"], "through": ["sh", "{p}through.sh"], "atMost": {most}}}"#
            )
        };
        let all: Vec<String> = list.iter().map(one).collect();
        self.write(
            "peers.json",
            &format!(r#"{{"version": 0, "peers": [{}], "placement": {{{placement}}}}}"#, all.join(", ")),
        );
    }
    fn engine(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_neuron-engine"));
        c.args(args).current_dir(&self.0).stdin(Stdio::null());
        c
    }
    fn command(&self) -> Command {
        self.engine(&[
            "run",
            "net.json",
            "--inputs",
            "in.jsonl",
            "--peers",
            "peers.json",
            "--start-machines",
            "--stream",
            "s.jsonl",
        ])
    }
    fn run(&self) -> Output {
        self.command().output().expect("the engine runs")
    }
    fn spawn(&self) -> Child {
        self.command()
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("the engine starts")
    }
    fn files(&self, begins: &str) -> Vec<String> {
        let names = std::fs::read_dir(&self.0).expect("the folder").flatten();
        let names = names.map(|e| e.file_name().to_string_lossy().to_string());
        names.filter(|n| n.starts_with(begins)).collect()
    }
    fn count(&self, what: &str) -> usize {
        self.read("log").lines().filter(|l| l.starts_with(what)).count()
    }
    /// Every machine that was started was stopped, and nothing is on the list.
    fn nothing_left(&self) {
        assert!(
            self.files("up-").is_empty(),
            "left running: {:?}\n{}",
            self.files("up-"),
            self.read("log")
        );
        assert!(self.files("peers.json.open").is_empty(), "left on the list");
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
    let end = Instant::now() + Duration::from_secs(12);
    while !done() {
        assert!(Instant::now() < end, "never: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn signal(child: &Child, name: &str) {
    let sent = Command::new("kill").args([name, &child.id().to_string()]).status().expect("kill");
    assert!(sent.success());
}

#[test]
fn a_machine_is_started_used_and_stopped() {
    let temp = Temp::new(QUICK);
    let out = temp.run();
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(text(&out.stdout), "1\n");
    let log = temp.read("log");
    let lines: Vec<Vec<&str>> = log.lines().map(|l| l.split(' ').collect()).collect();
    let [start, stop] = &lines[..] else { panic!("{log}") };
    let name = start[1];
    assert!(name.starts_with("neuron-") && name.len() == 19, "{name}");
    assert_eq!((start[0], start[2]), ("start", "[]"));
    assert_eq!(stop[..3], ["stop", name, &format!("[at-{name}]")]);
    assert_eq!(start[3], stop[3], "both are told the same end");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("a time")
        .as_secs();
    let end: u64 = start[3].parse().expect("seconds since 1970");
    assert!((now + 20..=now + 61).contains(&end), "{end}, and it is {now}");
    temp.nothing_left();
}

#[test]
fn no_machine_is_started_unasked_or_for_nothing() {
    let temp = Temp::new(QUICK);
    let plain = ["run", "net.json", "--inputs", "in.jsonl", "--peers", "peers.json"];
    let out = temp.engine(&plain).output().expect("the engine runs");
    assert!(
        !out.status.success() && text(&out.stderr).contains("say --start-machines"),
        "{}",
        text(&out.stderr)
    );
    // A run that is refused anyway is refused before it costs anything.
    temp.peers(&[("big", "", 60_000)], r#""a": "big", "nobody": "big""#);
    let out = temp.run();
    assert!(
        !out.status.success() && text(&out.stderr).contains("places 'nobody'"),
        "{}",
        text(&out.stderr)
    );
    // Nothing is placed on it.
    temp.peers(&[("big", "", 60_000)], "");
    assert!(temp.run().status.success());
    // Asking who is there starts nothing either.
    let out = temp.engine(&["peers", "peers.json"]).output().expect("the engine runs");
    assert!(
        out.status.success() && text(&out.stdout).starts_with("new  big: "),
        "{}",
        text(&out.stdout)
    );
    assert_eq!(temp.read("log"), "");
    temp.nothing_left();
}

#[test]
fn one_that_fails_stops_the_others_and_refuses_the_run() {
    let temp = Temp::new("touch ran; cat >/dev/null; echo 1");
    temp.scripts(
        "bad-",
        "echo no more of these >&2; sleep 0.5; exit 3",
        "echo \"stop bad\" >> log",
        THROUGH,
    );
    // One is up by then, and one would have taken a minute.
    temp.scripts(
        "slow-",
        "echo \"start slow\" >> log; sleep 60",
        "echo \"stop slow\" >> log",
        THROUGH,
    );
    temp.write(
        "net.json",
        &temp.read("net.json").replace(
            r#"{"id": "s", "source": true}"#,
            r#"{"id": "s", "source": true}, {"id": "c", "run": ["cat"]}"#,
        ),
    );
    temp.peers(
        &[("big", "", 60_000), ("bad", "bad-", 60_000), ("slow", "slow-", 60_000)],
        r#""a": "big", "b": "bad", "c": "slow""#,
    );
    let began = Instant::now();
    let out = temp.run();
    let said = text(&out.stderr);
    assert_eq!(out.status.code(), Some(1));
    assert!(said.contains("machine bad: no more of these\n"), "{said}");
    assert!(said.contains("cannot run: machine bad: `start` failed (exit status: 3)"), "{said}");
    assert!(began.elapsed() < Duration::from_secs(10), "{:?}", began.elapsed());
    assert_eq!(
        temp.count("stop"),
        3,
        "a start that failed may have made something too: {}",
        temp.read("log")
    );
    assert!(temp.files("ran").is_empty());
    temp.nothing_left();
}

#[test]
fn a_machine_gets_time_to_answer() {
    let temp = Temp::new(QUICK);
    let slow = format!("echo x >> tries; [ $(wc -l < tries) -gt 2 ] || {{ echo 'not yet' >&2; exit 255; }}\n{THROUGH}");
    temp.scripts("", START, STOP, &slow);
    let out = temp.run();
    assert_eq!(text(&out.stdout), "1\n", "{}", text(&out.stderr));
    temp.nothing_left();
    // What will not get better is not waited for.
    temp.scripts("", START, STOP, "echo Welcome; cat >/dev/null");
    let out = temp.run();
    assert!(
        !out.status.success() && text(&out.stderr).contains("printed \"Welcome\""),
        "{}",
        text(&out.stderr)
    );
    temp.nothing_left();
}

#[test]
fn a_signal_stops_the_machines_first() {
    for name in ["-INT", "-TERM", "-HUP"] {
        let temp = Temp::new("touch ran; sleep 30");
        let mut run = temp.spawn();
        until("the program runs", || !temp.files("ran").is_empty());
        signal(&run, name);
        let code = run.wait().expect("it ends").code();
        assert_eq!(code, Some(if name == "-HUP" { 129 } else { 130 }));
        assert_eq!(temp.count("stop"), 1);
        temp.nothing_left();
    }
    // In the middle of a start, something may be there already.
    let temp = Temp::new(QUICK);
    temp.scripts("", &format!("{START}; sleep 30"), STOP, THROUGH);
    let mut run = temp.spawn();
    until("it is being started", || !temp.files("up-").is_empty());
    signal(&run, "-INT");
    run.wait().expect("it ends");
    temp.nothing_left();
}

#[test]
fn what_a_crash_leaves_is_on_the_list() {
    let temp = Temp::new("touch ran; sleep 30");
    let mut run = temp.spawn();
    until("the program runs", || !temp.files("ran").is_empty());
    let stop = || temp.engine(&["peers", "stop", "peers.json"]).output().expect("the engine runs");
    let out = stop();
    assert!(
        out.status.success() && text(&out.stdout).starts_with("kept big: "),
        "{}",
        text(&out.stdout)
    );
    assert_eq!(temp.count("stop"), 0, "a run is using it");
    run.kill().expect("killed");
    run.wait().expect("it ends");
    assert_eq!(temp.files("up-").len(), 1);

    // The next run says so, and minds its own.
    temp.net(QUICK, "cat >/dev/null");
    let out = temp.run();
    assert!(
        out.status.success() && text(&out.stderr).contains("was left by a run that is gone"),
        "{}",
        text(&out.stderr)
    );
    assert_eq!(temp.files("up-").len(), 1);
    let out = temp.engine(&["peers", "peers.json"]).output().expect("the engine runs");
    assert!(text(&out.stdout).contains("\nleft big: neuron-"), "{}", text(&out.stdout));

    // Where it was is remembered, and the peers file is not needed.
    std::fs::remove_file(temp.0.join("peers.json")).expect("removed");
    let out = stop();
    assert!(
        out.status.success() && text(&out.stdout).starts_with("ok   big: "),
        "{}",
        text(&out.stdout)
    );
    let log = temp.read("log");
    let last: Vec<&str> = log.lines().last().expect("a line").split(' ').collect();
    assert_eq!(last[2], format!("[at-{}]", last[1]));
    temp.nothing_left();
    assert!(text(&stop().stdout).starts_with("no machine of "));
}

#[test]
fn a_stop_that_fails_is_tried_again_and_then_said() {
    let temp = Temp::new(QUICK);
    temp.scripts(
        "",
        START,
        &format!("echo x >> tries; [ $(wc -l < tries) -gt 1 ] || exit 4\n{STOP}"),
        THROUGH,
    );
    let out = temp.run();
    assert!(
        out.status.success() && text(&out.stderr).contains("`stop` failed (exit status: 4), try 1 of 3"),
        "{}",
        text(&out.stderr)
    );
    temp.nothing_left();

    temp.scripts("", START, "echo 'the cloud is away' >&2; echo x >> tried; exit 4", THROUGH);
    let out = temp.run();
    assert_eq!(text(&out.stdout), "1\n", "the run itself went well");
    assert_eq!(out.status.code(), Some(1));
    assert!(text(&out.stderr).contains("IS PERHAPS STILL RUNNING"), "{}", text(&out.stderr));
    assert_eq!(temp.read("tried").lines().count(), 3);
    temp.write("log", "");
    // The list has the command of then, and its script is mended now.
    temp.scripts("", START, STOP, THROUGH);
    let out = temp.engine(&["peers", "stop", "peers.json"]).output().expect("the engine runs");
    assert!(out.status.success(), "{}", text(&out.stdout));
    temp.nothing_left();
}

#[test]
fn at_its_time_a_machine_is_stopped_and_the_run_goes_on() {
    let temp = Temp::new("sleep 30; echo 1");
    temp.net(
        "sleep 30; echo 1",
        "cat >/dev/null; sleep 5; echo \"\\\"$(ls up-* 2>/dev/null)\\\"\"",
    );
    temp.peers(&[("big", "", 3000)], r#""a": "big""#);
    let began = Instant::now();
    let out = temp.run();
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(text(&out.stdout), "\n", "it was gone while the run went on");
    assert!(text(&out.stderr).contains("machine big: its time is over"), "{}", text(&out.stderr));
    assert!(temp.read("s.jsonl").contains("peer big: "), "{}", temp.read("s.jsonl"));
    assert!(began.elapsed() < Duration::from_secs(15), "{:?}", began.elapsed());
    assert_eq!(temp.count("stop"), 1);
    temp.nothing_left();

    // A start that takes all of it is ended too.
    temp.scripts("", "sleep 30", "echo stop >> log", THROUGH);
    temp.peers(&[("big", "", 1000)], r#""a": "big""#);
    let out = temp.run();
    assert!(text(&out.stderr).contains("was over before `start` was"), "{}", text(&out.stderr));
    temp.nothing_left();
}

#[test]
fn a_machine_has_all_three_and_a_way_through() {
    let temp = Temp::new(QUICK);
    let way = r#""through": ["a"]"#;
    for (peer, want) in [
        (
            format!(r#"{way}, "start": ["a"], "stop": ["a"]"#),
            "the longest it may run, in milliseconds",
        ),
        (
            format!(r#"{way}, "start": ["a"], "stop": ["a"], "atMost": 10"#),
            "the longest it may run, in milliseconds",
        ),
        (format!(r#"{way}, "start": ["a"], "atMost": 5000"#), "it has no `stop`"),
        (format!(r#"{way}, "stop": ["a"]"#), "it has no `start`"),
        (
            format!(r#"{way}, "start": "a", "stop": ["a"], "atMost": 5000"#),
            "`start` is not a command",
        ),
        (
            r#""address": "127.0.0.1:1", "token": "0123456789abcdef", "atMost": 5000"#.to_string(),
            "goes with a `through`",
        ),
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
