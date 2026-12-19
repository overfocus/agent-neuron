// The journal file (SPEC 4.5.2, decision 0035) through the engine binary: a
// second run starts from what the first wrote, aged across a day; a second
// engine on a held journal is refused; a killed run's journal reloads; and a
// load keeps one line per place.
use rust_engine::json::{self, Value};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

struct Temp(PathBuf);

impl Temp {
    fn new() -> Temp {
        let dir = std::env::temp_dir().join(format!(
            "neuron-journal-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        Temp(dir)
    }
    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const EVAPORATE: &str = "0.00001";

/// A source linked to a neuron that deposits 1 on `notes/a.md`, and, when
/// `slow` is set, to one that sleeps 5 s (a run that is still going).
fn network(temp: &Temp, deposits: bool, slow: bool) -> PathBuf {
    let reply = if deposits {
        r#"{\"place\":\"notes/a.md\",\"amount\":1}"#
    } else {
        r#"{\"nothing\":1}"#
    };
    let mut neurons = format!(r#"{{"id":"r","description":"r","run":["sh","-c","read -r x; echo '{reply}'"]}}"#);
    let mut links = r#"{"from":"src","to":"r"}"#.to_string();
    if slow {
        neurons += r#",{"id":"slow","description":"slow","run":["sh","-c","read -r x; sleep 5; echo '{\"done\":1}'"]}"#;
        links += r#",{"from":"src","to":"slow"}"#;
    }
    let text = format!(
        r#"{{"version":0,"name":"journal-test","description":"a journal test","neurons":[{{"id":"src","description":"in","source":true}},{neurons}],
"links":[{links}],"ground":{{"deposit":{{"on":"place","add":"amount"}},"evaporate":{EVAPORATE}}}}}"#
    );
    let p = temp.path(if slow {
        "slow.json"
    } else if deposits {
        "net.json"
    } else {
        "quiet.json"
    });
    std::fs::write(&p, text).expect("network");
    p
}

fn command(temp: &Temp, net: &Path, journal: &Path, trace: Option<&Path>) -> Command {
    let inputs = temp.path("inputs.jsonl");
    std::fs::write(&inputs, "{\"at\": 0, \"source\": \"src\", \"payload\": 1}\n").expect("inputs");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_neuron-engine"));
    cmd.arg("run").arg(net).arg("--inputs").arg(inputs).arg("--journal").arg(journal);
    if let Some(t) = trace {
        cmd.arg("--trace").arg(t);
    }
    cmd.current_dir(&temp.0);
    cmd
}

fn run(temp: &Temp, net: &Path, journal: &Path, trace: Option<&Path>) -> Output {
    command(temp, net, journal, trace).output().expect("the engine runs")
}

fn lines(journal: &Path) -> Vec<Value> {
    let text = std::fs::read_to_string(journal).expect("the journal");
    text.lines().map(|l| json::parse(l).expect("a journal line is JSON")).collect()
}

fn kind<'a>(lines: &'a [Value], k: &str) -> Vec<&'a Value> {
    lines.iter().filter(|l| l.get("k").and_then(Value::as_str) == Some(k)).collect()
}

fn number(v: &Value) -> f64 {
    match v {
        Value::Int(n) => *n as f64,
        Value::Float(f) => f.get(),
        _ => panic!("not a number"),
    }
}

/// The `v` of the trace's first `ground` event, and the header's `carried`.
fn trace_ground(trace: &Path) -> (f64, Option<i64>) {
    let t = json::parse(&std::fs::read_to_string(trace).expect("trace")).expect("a trace is JSON");
    let ev = t.get("events").and_then(Value::as_arr).expect("events");
    let g = ev
        .iter()
        .find(|e| e.get("type").and_then(Value::as_str) == Some("ground"))
        .expect("a ground event");
    (number(g.get("v").expect("v")), t.get("carried").and_then(Value::as_i64))
}

fn wait_for(what: &str, mut ready: impl FnMut() -> bool) {
    let until = Instant::now() + Duration::from_secs(10);
    while !ready() {
        assert!(Instant::now() < until, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A run's journal as a day-old one: every wall instant moved back a day.
fn a_day_older(journal: &Path) {
    const DAY: i64 = 86_400_000;
    let moved: String = lines(journal)
        .into_iter()
        .map(|mut l| {
            if let Value::Obj(entries) = &mut l {
                for (k, v) in entries.iter_mut() {
                    if (k == "at" || k == "start") && v.as_i64().is_some() {
                        *v = Value::Int(v.as_i64().unwrap() - DAY);
                    }
                }
            }
            json::write(&l) + "\n"
        })
        .collect();
    std::fs::write(journal, moved).expect("the journal moved back");
}

#[test]
fn a_second_run_carries_the_trail_aged_across_the_gap() {
    let temp = Temp::new();
    let (net, journal, trace) = (network(&temp, true, false), temp.path("j.jsonl"), temp.path("t.json"));
    let first = run(&temp, &net, &journal, Some(&trace));
    assert!(first.status.success(), "{}", String::from_utf8_lossy(&first.stderr));
    let written = lines(&journal);
    assert_eq!(kind(&written, "house").len(), 1);
    assert_eq!(kind(&written, "run").len(), 1);
    assert_eq!(kind(&written, "ground").len(), 1);
    assert_eq!(trace_ground(&trace), (1.0, None), "a run with a new journal carries nothing");

    a_day_older(&journal);
    let second = run(&temp, &net, &journal, Some(&trace));
    assert!(second.status.success(), "{}", String::from_utf8_lossy(&second.stderr));
    let (v, carried) = trace_ground(&trace);
    // 1 carried, aged a day at 1e-5 a second, plus the 1 deposited.
    let expected = 1.0 + (-(EVAPORATE.parse::<f64>().unwrap()) * 86_400.0).exp();
    assert!((v - expected).abs() < 0.01, "{v} is not about {expected}");
    assert_eq!(carried, Some(1));
}

#[test]
fn a_second_engine_on_a_held_journal_is_refused() {
    let temp = Temp::new();
    let (slow, quiet, journal) = (network(&temp, true, true), network(&temp, true, false), temp.path("j.jsonl"));
    let mut holder: Child = command(&temp, &slow, &journal, None)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn");
    // The run line is written once the engine holds the lock and is running.
    wait_for("the run's line", || {
        std::fs::read_to_string(&journal).is_ok_and(|t| t.contains("\"run\""))
    });
    let refused = run(&temp, &quiet, &journal, None);
    let _ = holder.kill();
    let _ = holder.wait();
    assert!(!refused.status.success());
    let err = String::from_utf8_lossy(&refused.stderr);
    assert!(err.contains("held by another engine"), "{err}");
}

#[test]
fn a_killed_runs_journal_reloads() {
    let temp = Temp::new();
    let (slow, net, journal, trace) = (
        network(&temp, true, true),
        network(&temp, true, false),
        temp.path("j.jsonl"),
        temp.path("t.json"),
    );
    let mut dying: Child = command(&temp, &slow, &journal, None)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn");
    wait_for("the deposit's line", || {
        std::fs::read_to_string(&journal).is_ok_and(|t| t.contains("\"ground\""))
    });
    dying.kill().expect("kill");
    let _ = dying.wait();
    let after = run(&temp, &net, &journal, Some(&trace));
    assert!(after.status.success(), "{}", String::from_utf8_lossy(&after.stderr));
    let (v, carried) = trace_ground(&trace);
    assert!(v > 1.99 && v < 2.0001, "{v}: the killed run's deposit, carried, plus this run's");
    assert_eq!(carried, Some(1));
}

#[test]
fn a_load_keeps_one_line_per_place() {
    let temp = Temp::new();
    let (net, journal) = (network(&temp, false, false), temp.path("j.jsonl"));
    let ground = |p: &str, v: i64, at: i64| format!("{{\"k\":\"ground\",\"place\":\"{p}\",\"v\":{v},\"at\":{at}}}\n");
    let text = format!(
        "{{\"k\":\"house\",\"v\":1,\"id\":\"j-1\",\"net\":\"journal-test\",\"evaporate\":{EVAPORATE}}}\n{}{}{}{{\"k\":\"run\",\"start\":4,\"place\":\"p\"}}\n{}",
        ground("p", 5, 1),
        ground("q", 1, 2),
        ground("p", 7, 3),
        // A torn last line, as a process killed mid-write leaves it.
        "{\"k\":\"ground\",\"pla",
    );
    std::fs::write(&journal, text).expect("a journal");
    let out = run(&temp, &net, &journal, None);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let after = lines(&journal);
    let places: Vec<(&str, f64)> = kind(&after, "ground")
        .iter()
        .map(|l| (l.get("place").and_then(Value::as_str).unwrap(), number(l.get("v").unwrap())))
        .collect();
    assert_eq!(
        places,
        vec![("q", 1.0), ("p", 7.0)],
        "the last line of each place, in the order those lines stood"
    );
    assert_eq!(
        kind(&after, "run").len(),
        1,
        "the old run line goes, this run's stays (and its `place` member keys nothing)"
    );
    assert_eq!(after[0].get("id").and_then(Value::as_str), Some("j-1"));
}

#[test]
fn a_missing_journal_starts_new_and_keeps_its_id() {
    let temp = Temp::new();
    let (net, journal) = (network(&temp, false, false), temp.path("none.jsonl"));
    assert!(run(&temp, &net, &journal, None).status.success());
    let id = |j: &Path| lines(j)[0].get("id").and_then(Value::as_str).unwrap().to_string();
    let first = id(&journal);
    assert_eq!(first.len(), 32);
    assert!(run(&temp, &net, &journal, None).status.success());
    assert_eq!(id(&journal), first);
}

#[test]
fn a_journal_of_another_network_is_refused_and_left_alone() {
    let temp = Temp::new();
    let (net, journal) = (network(&temp, false, false), temp.path("j.jsonl"));
    let text = "{\"k\":\"house\",\"v\":1,\"id\":\"j-1\",\"net\":\"another\",\"evaporate\":0.00001}\n";
    std::fs::write(&journal, text).expect("a journal");
    let out = run(&temp, &net, &journal, None);
    assert!(!out.status.success());
    assert_eq!(std::fs::read_to_string(&journal).unwrap(), text);
}

#[test]
fn a_peer_takes_a_journal_only_with_a_network_it_agrees_with() {
    let temp = Temp::new();
    let (net, journal) = (network(&temp, false, false), temp.path("j.jsonl"));
    let peer = |network: Option<&Path>| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_neuron-engine"));
        cmd.args(["peer", "--listen", "127.0.0.1:0", "--token", &"ab".repeat(16), "--journal"])
            .arg(&journal);
        if let Some(n) = network {
            cmd.arg("--network").arg(n);
        }
        cmd.output().expect("the peer runs")
    };
    assert_eq!(peer(None).status.code(), Some(2), "a journal is a hosted network's");
    std::fs::write(
        &journal,
        "{\"k\":\"house\",\"v\":1,\"id\":\"j-1\",\"net\":\"another\",\"evaporate\":0.00001}\n",
    )
    .unwrap();
    let out = peer(Some(&net));
    assert_eq!(out.status.code(), Some(1), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("another network name"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn blank_lines_and_a_torn_fragment_alone_are_a_new_journal() {
    let temp = Temp::new();
    let (net, journal) = (network(&temp, false, false), temp.path("j.jsonl"));
    std::fs::write(&journal, "\n  \n{\"k\":\"hou").unwrap();
    // A leftover temporary file does not keep its looser mode, or its words.
    let leftover = temp.path("j.jsonl.new");
    std::fs::write(&leftover, "junk").unwrap();
    std::fs::set_permissions(&leftover, std::os::unix::fs::PermissionsExt::from_mode(0o644)).unwrap();
    let out = run(&temp, &net, &journal, None);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let after = lines(&journal);
    assert_eq!(kind(&after, "house").len(), 1);
    assert_eq!(after[0].get("net").and_then(Value::as_str), Some("journal-test"));
    let mode = std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&journal).unwrap().permissions());
    assert_eq!(mode & 0o777, 0o600);
}
