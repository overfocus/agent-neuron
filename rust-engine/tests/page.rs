//! Decision 0033: the page host is the scripted host with its script asked
//! for. Every fixture it can host (no observer, no person, no composed file,
//! no shared process, no refusal) is run twice: by the conformance runner's
//! scripted host, and by the page host whose programs play the same script,
//! its injections made by `page_inject` as the page's clock reaches them. The
//! two runs' events must be the same, event for event.

use rust_engine::engine::{Engine, Programs};
use rust_engine::fixture;
use rust_engine::json::{self, Value};
use rust_engine::runner;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// The fixture's script, played as programs: a start by its number, a call by
/// the first unused entry whose `when` equals the input.
struct Played {
    starts: HashMap<String, Vec<Value>>,
    calls: HashMap<String, Vec<(Option<Value>, Value, bool)>>,
}

impl Programs for Played {
    fn start(&mut self, prog: &str, gen: usize) -> Value {
        self.starts
            .get(prog)
            .and_then(|s| s.get(gen - 1))
            .cloned()
            .unwrap_or(Value::Obj(Vec::new()))
    }
    fn call(&mut self, prog: &str, input: &Value, _t: i64) -> Value {
        let list = self.calls.get_mut(prog).unwrap_or_else(|| panic!("no program for {prog}"));
        let e = list
            .iter_mut()
            .find(|(when, _, used)| !used && when.as_ref().is_none_or(|w| w.deep_eq(input)))
            .unwrap_or_else(|| panic!("no entry of {prog} for {}", json::write(input)));
        e.2 = true;
        e.1.clone()
    }
}

fn played(raw: &Value) -> Played {
    let mut p = Played {
        starts: HashMap::new(),
        calls: HashMap::new(),
    };
    if let Some(Value::Obj(progs)) = raw.get("script") {
        for (prog, v) in progs {
            if let Some(Value::Arr(s)) = v.get("starts") {
                p.starts.insert(prog.clone(), s.clone());
            }
            if let Some(Value::Arr(calls)) = v.get("calls") {
                let entries = calls
                    .iter()
                    .map(|c| {
                        let fields = match c {
                            Value::Obj(f) => f.iter().filter(|(k, _)| k != "when").cloned().collect(),
                            _ => Vec::new(),
                        };
                        (c.get("when").cloned(), Value::Obj(fields), false)
                    })
                    .collect();
                p.calls.insert(prog.clone(), entries);
            }
        }
    }
    p
}

fn capture() -> (Arc<Mutex<Vec<Value>>>, rust_engine::run::StreamSink) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink = seen.clone();
    (seen, Box::new(move |ev: Value| sink.lock().unwrap().push(ev)))
}

/// The scripted host's events for the fixture, as the runner runs it.
fn scripted(fx: &fixture::Fixture, dir: &Path) -> Option<Vec<Value>> {
    let net = runner::load_network_tree(&dir.join(&fx.network_path)).ok()?;
    let mut eng = Engine::new(fx.inputs.clone(), fx.script.clone(), fx.script.clone(), fx.ping_every, Vec::new());
    let (seen, sink) = capture();
    eng.set_stream(sink);
    if let Some(lines) = &fx.journal {
        eng.carry(lines.clone(), 0);
    }
    eng.plant(&net.0, &net.1, Some(&dir.to_path_buf())).ok()?;
    eng.start_serves_err().is_none().then_some(())?;
    let out = eng.run();
    if out.refused.is_some() || out.harness.is_some() {
        return None;
    }
    let events = seen.lock().unwrap().clone();
    Some(events)
}

/// The same fixture on the page host: its events, and the journal's text at the end (a
/// fixture with a `journal` hands it in as the page's stored text, kept).
fn paged(fx: &fixture::Fixture, raw: &Value, dir: &Path) -> Result<(Vec<Value>, Option<String>), String> {
    let net = runner::load_network_tree(&dir.join(&fx.network_path)).map_err(|e| e.join("; "))?;
    let mut eng = Engine::paged(Box::new(played(raw)), fx.ping_every);
    let (seen, sink) = capture();
    eng.set_stream(sink);
    if let Some(lines) = &fx.journal {
        let stored: String = lines.iter().map(|l| json::write(l) + "\n").collect();
        eng.page_open_journal(&net.0, &stored, "page-id", 0, true)?;
    }
    eng.plant(&net.0, &net.1, Some(&dir.to_path_buf()))?;
    if let Some(why) = eng.refusal() {
        return Err(why.to_string());
    }
    if let Some(why) = eng.start_serves_err() {
        return Err(why);
    }
    let Some(Value::Arr(inputs)) = raw.get("inputs") else {
        return Err("no inputs".into());
    };
    for inp in inputs {
        let at = inp.get("at").and_then(Value::as_u64).unwrap_or(0);
        eng.advance(at);
        let fields = match inp {
            Value::Obj(f) => f.iter().filter(|(k, _)| k != "at").cloned().collect(),
            _ => Vec::new(),
        };
        eng.page_inject(Value::Obj(fields))?;
    }
    // On until nothing is open: a serve's pings go on for ever, so the page
    // host is settled, not empty.
    let mut steps = 0;
    while !eng.page_settled() {
        let Some(next) = eng.page_next() else { break };
        eng.advance(next + 1);
        steps += 1;
        if steps > 100_000 {
            return Err("never settled".into());
        }
    }
    // A record let go too early would have been written to.
    let stats = eng.page_stats();
    if stats.get("ghostWrites").and_then(Value::as_u64) != Some(0) {
        return Err(format!("a let-go work record was written to: {}", json::write(&stats)));
    }
    let events = seen.lock().unwrap().clone();
    Ok((events, eng.page_journal_text()))
}

fn fixtures(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            fixtures(&p, out);
        }
    }
    if dir.join("fixture.json").exists() {
        out.push(dir.to_path_buf());
    }
}

/// Can the page host run this fixture? It asks programs: no person, no
/// composed file, no shared process; and the runner's two-run rules and
/// failing stream are the runner's, not the host's. A `journal` fixture is its
/// (decision 0036): the lines are the page's stored text.
///
/// One fixture is not the page host's by design: its scripted run is over at a
/// kill (6.2 rule 6) and so never restarts the process that crashed, while the
/// page host is never over and restarts it, as a live run does.
const OVER_IS_NOT_PAGED: [&str; 1] = ["failures/l1-process-exits-and-leaves-a-survivor"];

fn hostable(dir: &Path, fx: &fixture::Fixture, raw: &Value) -> bool {
    !OVER_IS_NOT_PAGED.iter().any(|name| dir.ends_with(name))
        && fx.pending.is_none()
        && !fx.refuses
        && fx.observer.is_empty()
        && fx.expect_without.is_none()
        && !fx.stream_fails
        && !json::write(raw).contains("\"as\"")
}

#[test]
fn the_page_host_runs_every_fixture_it_can_host_as_the_scripted_host_does() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../spec");
    let mut dirs = Vec::new();
    fixtures(&root.join("fixtures"), &mut dirs);
    fixtures(&root.join("probes"), &mut dirs);
    dirs.sort();
    let (mut same, mut refused, mut journals, mut with_journal) = (0, 0, 0, 0);
    let mut differ = Vec::new();
    for dir in &dirs {
        let path = dir.join("fixture.json");
        let fx = fixture::load(&path.to_string_lossy()).unwrap();
        let raw = json::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
        if !hostable(dir, &fx, &raw) {
            continue;
        }
        let Some(want) = scripted(&fx, dir) else { continue };
        match paged(&fx, &raw, dir) {
            Err(why) if why.contains("page host does not run") => refused += 1,
            Err(why) => differ.push(format!("{}: {}", dir.display(), why)),
            Ok((got, journal)) => {
                if let Some(expected) = &fx.expect_journal {
                    let text = journal.unwrap_or_default();
                    let all: Vec<Value> = text.lines().map(|l| json::parse(l).unwrap()).collect();
                    let tail = &all[all.len().saturating_sub(expected.len())..];
                    if tail.len() != expected.len() || !tail.iter().zip(expected).all(|(a, b)| a.deep_eq(b)) {
                        differ.push(format!(
                            "{}: journal lines: expected {:?} / page {:?}",
                            dir.display(),
                            expected.iter().map(json::write).collect::<Vec<_>>(),
                            tail.iter().map(json::write).collect::<Vec<_>>()
                        ));
                        continue;
                    }
                    journals += 1;
                }
                with_journal += usize::from(fx.journal.is_some());
                let first = want.iter().zip(got.iter()).position(|(a, b)| !a.deep_eq(b));
                if got.len() == want.len() && first.is_none() {
                    same += 1;
                } else {
                    let i = first.unwrap_or(want.len().min(got.len()));
                    differ.push(format!(
                        "{}: event {}: scripted {} / page {}",
                        dir.display(),
                        i,
                        want.get(i).map(json::write).unwrap_or_default(),
                        got.get(i).map(json::write).unwrap_or_default()
                    ));
                }
            }
        }
    }
    assert!(differ.is_empty(), "{} same, and these differ:\n{}", same, differ.join("\n"));
    assert!(
        journals >= 1 && with_journal >= 7,
        "{journals} journals compared, {with_journal} journal fixtures ran"
    );
    assert!(same >= 100, "only {same} fixtures ran on the page host ({refused} refused)");
    eprintln!("{same} fixtures ran the same on the page host; {refused} it refuses");
}

/// Answers every call of the long run: a worker answers at once with a place
/// to lay on (the ground draws its way), a side lays on its own place. The
/// calls are quick enough that nothing queues: every tick's trace finishes.
struct Busy;

impl Programs for Busy {
    fn start(&mut self, _: &str, _: usize) -> Value {
        Value::Obj(Vec::new())
    }
    fn call(&mut self, prog: &str, _: &Value, t: i64) -> Value {
        let after = if prog == "worker" { 5 } else { 2 + t % 3 };
        json::parse(&format!(
            r#"{{"after": {after}, "reply": {{"answer": {{"place": "{prog}", "add": 1}}}}}}"#
        ))
        .unwrap()
    }
}

/// Decision 0033: a page runs until it is closed, so the page host keeps what
/// its open traces need and lets the rest go. A page that makes twenty thousand
/// calls holds a few dozen work records at the end, as it did after the first
/// hundred, and no record it let go is ever named again.
#[test]
fn a_page_that_runs_for_ever_holds_only_what_its_open_traces_need() {
    let text = r#"{
      "version": "0.14", "name": "long-page",
      "ground": {"deposit": {"on": "place", "add": "add"}, "evaporate": 0.5, "select": true, "base": 1, "power": 1, "seed": 3},
      "neurons": [
        {"id": "clock", "source": true},
        {"id": "w", "serve": ["worker"], "count": 8},
        {"id": "left", "run": ["left"]},
        {"id": "right", "run": ["right"]}
      ],
      "links": [
        {"from": "clock", "to": "w", "group": true},
        {"from": "w", "to": "left", "group": true},
        {"from": "w", "to": "right", "group": true}
      ]
    }"#;
    let mut diags = Vec::new();
    let net = rust_engine::net::check_text(text, None, false, &mut diags);
    assert!(
        diags.iter().all(|d| !d.error),
        "{:?}",
        diags.iter().map(|d| &d.message).collect::<Vec<_>>()
    );
    let net = rust_engine::net::expand(net);
    let mut eng = Engine::paged(Box::new(Busy), 3_600_000);
    eng.plant(&net, &Default::default(), None).unwrap();
    assert!(eng.refusal().is_none() && eng.start_serves_err().is_none());
    let held = |eng: &Engine, k: &str| eng.page_stats().get(k).and_then(Value::as_u64).unwrap();
    let mut early = 0;
    for tick in 0..2500u64 {
        eng.advance(tick * 50);
        eng.page_inject(json::parse(&format!(r#"{{"source": "clock", "payload": {{"tick": {tick}}}}}"#)).unwrap())
            .unwrap();
        if tick == 100 {
            early = held(&eng, "held");
        }
    }
    eng.advance(2500 * 50 + 1000);
    let (made, kept) = (held(&eng, "works"), held(&eng, "held"));
    assert!(made >= 20_000, "only {made} calls were made");
    assert!(
        kept <= early.max(64),
        "{kept} work records held after {made} calls ({early} after 100 ticks): {}",
        json::write(&eng.page_stats())
    );
    assert_eq!(held(&eng, "ghostWrites"), 0);
    assert!(held(&eng, "signals") <= 64, "{}", json::write(&eng.page_stats()));
}

/// `pingEvery` as `run --ping` takes it: whole ms, at least 1 (a ping every
/// 0 ms would be due again at the instant it fired).
#[test]
fn the_page_ping_interval_is_at_least_a_millisecond() {
    assert_eq!(Engine::page_ping_every(3_600_000.0), Ok(3_600_000));
    assert_eq!(Engine::page_ping_every(1.0), Ok(1));
    for bad in [0.0, 0.5, -5.0, f64::NAN, f64::INFINITY] {
        assert!(Engine::page_ping_every(bad).is_err(), "{bad} was taken");
    }
}

/// A page host made with a ping interval of 0 still moves on: before, its
/// `serve` processes' pings fell due at the instant they fired, and the
/// first advance never returned.
#[test]
fn a_page_host_with_no_ping_interval_still_advances() {
    struct Quiet;
    impl Programs for Quiet {
        fn start(&mut self, _prog: &str, _gen: usize) -> Value {
            json::parse("{}").unwrap()
        }
        fn call(&mut self, _prog: &str, _input: &Value, _t: i64) -> Value {
            json::parse(r#"{"after":1,"reply":{"quiet":true}}"#).unwrap()
        }
    }
    let file = r#"{"version":0,"name":"p","neurons":[{"id":"s","source":true},{"id":"a","serve":["a"]}],"links":[{"from":"s","to":"a"}]}"#;
    let mut diags = Vec::new();
    let net = rust_engine::net::expand(rust_engine::net::check_text(file, None, false, &mut diags));
    let mut eng = Engine::paged(Box::new(Quiet), 0);
    eng.plant(&net, &Default::default(), None).expect("it plants");
    assert!(eng.start_serves_err().is_none());
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        eng.page_inject(json::parse(r#"{"source":"s","payload":1}"#).unwrap())
            .expect("inject");
        eng.advance(50);
        let _ = tx.send(eng.page_now());
    });
    let now = rx.recv_timeout(std::time::Duration::from_secs(20)).expect("advance(50) returned");
    assert_eq!(now, 50);
}

/// Decision 0036: the page host's open refuses what the stored lines or the network do not
/// agree with, as `run --journal` does, before a thing is stored. Each refusing journal fixture
/// is refused by the open, except the empty one: an empty stored text is a new journal there
/// (4.5.2), a page's `''`, where 4.5.1's empty carried ground is refused.
#[test]
fn the_page_host_refuses_the_journals_the_fixtures_refuse() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../spec/fixtures/journal");
    let mut dirs = Vec::new();
    fixtures(&root, &mut dirs);
    dirs.sort();
    let mut refused = 0;
    for dir in &dirs {
        let path = dir.join("fixture.json");
        let fx = fixture::load(&path.to_string_lossy()).unwrap();
        let raw = json::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let Some(lines) = &fx.journal else { continue };
        if !fx.refuses || lines.is_empty() {
            continue;
        }
        match paged(&fx, &raw, dir) {
            Err(e) if e.contains("journal") || e.contains("4.5") => refused += 1,
            Err(e) => panic!("{}: refused, but not for its journal: {e}", dir.display()),
            Ok(_) => panic!("{}: the page host ran a journal it must refuse", dir.display()),
        }
    }
    assert!(refused >= 9, "only {refused} refusals were checked");
}
