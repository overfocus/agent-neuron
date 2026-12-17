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
    eng.plant(&net.0, &net.1, Some(&dir.to_path_buf())).ok()?;
    eng.start_serves_err().is_none().then_some(())?;
    let out = eng.run();
    if out.refused.is_some() || out.harness.is_some() {
        return None;
    }
    let events = seen.lock().unwrap().clone();
    Some(events)
}

/// The same fixture on the page host.
fn paged(fx: &fixture::Fixture, raw: &Value, dir: &Path) -> Result<Vec<Value>, String> {
    let net = runner::load_network_tree(&dir.join(&fx.network_path)).map_err(|e| e.join("; "))?;
    let mut eng = Engine::paged(Box::new(played(raw)), fx.ping_every);
    let (seen, sink) = capture();
    eng.set_stream(sink);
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
    let events = seen.lock().unwrap().clone();
    Ok(events)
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
/// failing stream are the runner's, not the host's.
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
    let (mut same, mut refused) = (0, 0);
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
            Ok(got) => {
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
    assert!(same >= 100, "only {same} fixtures ran on the page host ({refused} refused)");
    eprintln!("{same} fixtures ran the same on the page host; {refused} it refuses");
}
