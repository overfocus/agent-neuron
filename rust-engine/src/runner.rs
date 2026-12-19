// The conformance runner (docs/CONFORMANCE.md): discover, load, run, compare.
//
// The runner is the one CONFORMANCE 3-7 describes: notes and `finished` flags
// on the compared lists, ids renormalised by first appearance, prefix
// comparison of messages, the live-stream consumer that keeps a copy of each
// event it is given and alters the event it was given (fail-open, and the
// trace unchanged), the two-run observer rule with the prefix-identity and
// independent-traces checks, refusals, and pending.
use crate::engine::{Engine, RunOutcome};
use crate::fixture::{self, Fixture};
use crate::json::{self, Value};
use crate::net::{self, NetFiles, Network};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};

pub enum Result {
    /// The first difference, as lines (printed indented by two spaces).
    Failed {
        diff: String,
    },
    Pending {
        reason: String,
    },
}

pub struct Discovered {
    pub name: String,
    pub dir: PathBuf,
}

/// Every directory under `root` that holds a fixture.json, in path order; the
/// name is the path under `root` with `/` (CONFORMANCE 1).
pub fn discover(root: &str) -> std::io::Result<Vec<Discovered>> {
    let mut out = Vec::new();
    let base = PathBuf::from(root);
    walk(&base, &base, &mut out)?;
    out.sort_by(|a, b| a.dir.cmp(&b.dir));
    Ok(out)
}

fn walk(base: &Path, dir: &Path, out: &mut Vec<Discovered>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            walk(base, &path, out)?;
        }
    }
    if dir.join("fixture.json").exists() {
        let name = dir.strip_prefix(base).unwrap_or(dir).to_string_lossy().replace('\\', "/");
        out.push(Discovered {
            name,
            dir: dir.to_path_buf(),
        });
    }
    Ok(())
}

/// The network file's tree: the file itself plus every composed file it
/// names, each validated (the errors of SPEC 2.7 whose lack is a refusal),
/// keyed by resolved path, each with its own directory (a neuron's `cwd`
/// defaults to it, 2.4). Composed paths are relative to the file that declares
/// the neuron.
pub fn load_network_tree(path: &Path) -> std::result::Result<(Network, NetFiles), Vec<String>> {
    load_network_tree_placed(path, None)
}

/// As `load_network_tree`, with the run's placement (decision 0038): a
/// `network` node the peers file places on a peer is neither loaded nor
/// folded, its file is the peer's, and its declared `may` and `effect` stand
/// for it. `Peers` is the argument (not a set of ids) so "placed" is exactly
/// what planting asks, `Peers::place` on the node's path in the tree.
pub fn load_network_tree_placed(path: &Path, peers: Option<&crate::peers::Peers>) -> std::result::Result<(Network, NetFiles), Vec<String>> {
    let placed = |node_path: &str| peers.is_some_and(|p| p.place(node_path, false).is_some());
    // A file's subtree is the same on every path unless the placement has a
    // key under the path: only such paths ("relevant") are walked again, so
    // the paths walked are at most the files plus the placement keys times the
    // depth, each costing the composed nodes of its file (and `under` scans
    // the keys on each call); a run with no peers file is main's: one walk
    // per file.
    let relevant = |prefix: &str| peers.is_some_and(|p| p.under(prefix));
    let root_key = net::normalized_path(path);
    let root = net::load(&root_key.to_string_lossy(), false)?;
    let empty = PathBuf::from(".");
    let base = root_key.parent().map(Path::to_path_buf).unwrap_or_else(|| empty.clone());
    let mut files = NetFiles::new();
    // The ancestors make a repeated file harmless but a repeated ancestor a
    // cycle; a cycle through a file already loaded on another path is found
    // after the load (`deepest_composed`). This stays iterative: a bad tree
    // never reaches recursive planting.
    // Each entry carries the tree path of the node that names it, which is
    // what the placement is keyed by.
    type Entry = (PathBuf, String, Vec<PathBuf>, String);
    let mut queue: VecDeque<Entry> = VecDeque::new();
    let expand = |network: &Network, dir: &Path, prefix: &str, nested: &[PathBuf], queue: &mut VecDeque<Entry>| {
        for (id, name) in composed_of(network).into_iter().filter(|(id, _)| !placed(&format!("{prefix}{id}"))) {
            queue.push_back((dir.to_path_buf(), name, nested.to_vec(), format!("{prefix}{id}/")));
        }
    };
    expand(&root, &base, "", std::slice::from_ref(&root_key), &mut queue);
    // The files whose every composed file has been named (a visit on a path
    // with no placement below it does that).
    let mut full: HashSet<PathBuf> = HashSet::new();
    while let Some((cur_base, declared, ancestors, prefix)) = queue.pop_front() {
        let key = net::composed_path(&cur_base, &declared);
        if ancestors.contains(&key) {
            let from = ancestors.last().unwrap_or(&root_key);
            return Err(vec![format!(
                "{}: composed file cycle: '{}' reaches '{}'",
                from.to_string_lossy(),
                from.to_string_lossy(),
                declared
            )]);
        }
        let walks_again = relevant(&prefix);
        if let Some(seen) = files.get(&key) {
            if full.contains(&key) {
                continue;
            }
            // Loaded on a path where placement dropped some of what it
            // names: name them again here, within the depth limit.
            if ancestors.len() > net::MAX_COMPOSED_DEPTH {
                return Err(vec![format!("{}: {}", root_key.to_string_lossy(), net::too_deep_message())]);
            }
            let mut nested = ancestors;
            nested.push(key.clone());
            expand(&seen.net, &seen.dir, &prefix, &nested, &mut queue);
            if !walks_again {
                full.insert(key);
            }
            continue;
        }
        // The ancestors hold the outer file, so their count is this file's
        // depth: stop a long chain here, before its ancestors are cloned
        // further (the longest path is measured once the tree is loaded).
        if ancestors.len() > net::MAX_COMPOSED_DEPTH {
            return Err(vec![format!("{}: {}", root_key.to_string_lossy(), net::too_deep_message())]);
        }
        let file_path = key.clone();
        let the_net = net::load(&file_path.to_string_lossy(), true)?;
        let the_dir = file_path.parent().map(Path::to_path_buf).unwrap_or_else(|| empty.clone());
        let mut nested = ancestors;
        nested.push(key.clone());
        expand(&the_net, &the_dir, &prefix, &nested, &mut queue);
        if !walks_again {
            full.insert(key.clone());
        }
        files.insert(
            key,
            crate::net::NetFile {
                net: the_net,
                dir: the_dir,
            },
        );
    }
    // Each file was loaded once, at its shallowest depth; planting walks
    // every path, so the limit is on the longest one, and a cycle through a
    // file loaded on another path is found here.
    if deepest_composed(&root_key, &root, &files, peers).map_err(|cycle| vec![cycle])? > net::MAX_COMPOSED_DEPTH {
        return Err(vec![format!("{}: {}", root_key.to_string_lossy(), net::too_deep_message())]);
    }
    // The folds (SPEC 2.7): resolve each declaration from its own lexical
    // directory, using exactly the identity planting will use; a placed node
    // is not folded (decision 0038). Depth is bounded and cycles are gone. A
    // file is folded once, unless the placement reaches below its path.
    struct Fold<'a> {
        files: &'a NetFiles,
        placed: &'a dyn Fn(&str) -> bool,
        relevant: &'a dyn Fn(&str) -> bool,
        done: HashSet<PathBuf>,
    }
    fn fold(f: &mut Fold, key: PathBuf, dir: &Path, network: &Network, prefix: &str) -> Option<String> {
        let again = (f.relevant)(prefix);
        if !again && !f.done.insert(key) {
            return None;
        }
        for n in &network.nodes {
            let net::Kind::Network(rel) = &n.kind else { continue };
            let here = format!("{prefix}{}", n.id);
            let inner_key = net::composed_path(dir, rel);
            let files = f.files;
            let Some(inner) = files.get(&inner_key).filter(|_| !(f.placed)(&here)) else {
                continue;
            };
            if let Some(why) = net::may_fold_error(n, &inner.net).or_else(|| net::effect_fold_error(n, &inner.net)) {
                return Some(why);
            }
            if let Some(why) = fold(f, inner_key, &inner.dir, &inner.net, &format!("{here}/")) {
                return Some(why);
            }
        }
        None
    }
    let mut f = Fold {
        files: &files,
        placed: &placed,
        relevant: &relevant,
        done: HashSet::new(),
    };
    if let Some(why) = fold(&mut f, root_key.clone(), &base, &root, "") {
        return Err(vec![format!("{}: {}", path.to_string_lossy(), why)]);
    }
    Ok((root, files))
}

fn load_networks(dir: &Path, fx: &Fixture) -> std::result::Result<(Network, NetFiles), Vec<String>> {
    load_network_tree(&dir.join(&fx.network_path))
}

/// The depth of the deepest composed file on any path from the outer file, in
/// a loaded tree (every file present), or the cycle the load pass could not
/// see: it skips a file already loaded, so a cycle that closes through a file
/// first reached on another path (the outer file names `b` and `c`, which
/// name each other) only shows here (2.6). Iterative depth-first, post-order:
/// a file's height is one more than its tallest composed file's, and a file
/// reached again while still open closes a cycle.
fn deepest_composed(
    root_key: &Path,
    root: &Network,
    files: &NetFiles,
    peers: Option<&crate::peers::Peers>,
) -> std::result::Result<usize, String> {
    let base = root_key.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."));
    // A placed node's file is the peer's: it is no level and no edge here.
    // `prefix` is the tree path of the file, the key of the placement.
    let kids = |dir: &Path, net: &Network, prefix: &str| -> Vec<(PathBuf, String, String)> {
        composed_of(net)
            .into_iter()
            .filter(|(id, _)| !peers.is_some_and(|p| p.place(&format!("{prefix}{id}"), false).is_some()))
            .map(|(id, d)| (net::composed_path(dir, &d), d, format!("{prefix}{id}/")))
            .collect()
    };
    // A height is the same on every path unless the placement reaches below
    // it: those are kept per path (bounded by the placement keys times the
    // depth), the rest once per file.
    let relevant = |prefix: &str| peers.is_some_and(|p| p.under(prefix));
    let mut height: HashMap<PathBuf, usize> = HashMap::new();
    let mut height_on_path: HashMap<(PathBuf, String), usize> = HashMap::new();
    let tall = |height: &HashMap<PathBuf, usize>, on_path: &HashMap<(PathBuf, String), usize>, k: &Path, prefix: &str| {
        1 + if relevant(prefix) {
            on_path.get(&(k.to_path_buf(), prefix.to_string())).copied()
        } else {
            height.get(k).copied()
        }
        .unwrap_or(0)
    };
    // The files on the path being walked: expanded, not yet given a height.
    let mut open: std::collections::HashSet<PathBuf> = std::collections::HashSet::from([root_key.to_path_buf()]);
    // (file, expanded, the file that names it, the name it is declared by, its tree path)
    let mut stack: Vec<(PathBuf, bool, PathBuf, String, String)> = kids(&base, root, "")
        .into_iter()
        .map(|(k, d, p)| (k, false, root_key.to_path_buf(), d, p))
        .collect();
    while let Some((key, expanded, from, declared, prefix)) = stack.pop() {
        let Some(file) = files.get(&key) else { continue };
        let on_path = relevant(&prefix);
        if expanded {
            let h = kids(&file.dir, &file.net, &prefix)
                .iter()
                .map(|(k, _, p)| tall(&height, &height_on_path, k, p))
                .max()
                .unwrap_or(0);
            if on_path {
                height_on_path.insert((key.clone(), prefix), h);
            } else {
                height.insert(key.clone(), h);
            }
            open.remove(&key);
            continue;
        }
        if !on_path && height.contains_key(&key) {
            continue;
        }
        if open.contains(&key) {
            let from = from.to_string_lossy();
            return Err(format!("{from}: composed file cycle: '{from}' reaches '{declared}'"));
        }
        open.insert(key.clone());
        stack.push((key.clone(), true, from, declared, prefix.clone()));
        stack.extend(
            kids(&file.dir, &file.net, &prefix)
                .into_iter()
                .map(|(k, d, p)| (k, false, key.clone(), d, p)),
        );
    }
    Ok(kids(&base, root, "")
        .iter()
        .map(|(k, _, p)| tall(&height, &height_on_path, k, p))
        .max()
        .unwrap_or(0))
}

fn composed_of(net: &Network) -> Vec<(String, String)> {
    net.nodes
        .iter()
        .filter_map(|n| match &n.kind {
            crate::net::Kind::Network(p) => Some((n.id.clone(), p.clone())),
            _ => None,
        })
        .collect()
}

// -- The two ways one run can fail before its events ------------------------

enum RunFail {
    /// The engine refused to run (the network does not check, an injection
    /// was refused to the producer, or a serve program failed its first
    /// start, 5.3): a fixture that expects a refusal passes.
    Refused(String),
    /// A harness failure (a call no script entry matches, say): the fixture
    /// is broken and fails either way.
    Harness(String),
}

/// One scripted run: the engine with the fixture's inputs, script and observer
/// (or no observer), the start-up phase, the run. A harness failure (a call no
/// script entry matches) is carried out as the panic payload of the engine.
fn one_run(
    fx: &Fixture,
    networks: &(Network, NetFiles),
    with_observer: bool,
    base: &Path,
) -> std::result::Result<(RunOutcome, Vec<Value>, Vec<Value>), RunFail> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let captured = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let consumer_events = captured.clone();
        let stream_fails = fx.stream_fails;
        let mut eng = Engine::new(
            fx.inputs.clone(),
            fx.script.clone(),
            fx.script.clone(),
            fx.ping_every,
            if with_observer { fx.observer.clone() } else { Vec::new() },
        );
        eng.set_stream(Box::new(move |mut ev: Value| {
            let copy = ev.clone();
            consumer_events.lock().unwrap_or_else(|p| p.into_inner()).push(copy);
            match &mut ev {
                Value::Obj(entries) => entries.push(("consumerMutated".into(), Value::Bool(true))),
                _ => ev = Value::Str("consumerMutated".into()),
            }
            if stream_fails {
                panic!("the conformance stream consumer fails on every event");
            }
        }));
        if let Some(lines) = &fx.journal {
            eng.carry(lines.clone(), 0);
        }
        let appended = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        if fx.expect_journal.is_some() {
            eng.set_journal(crate::journal::Journal::memory(appended.clone()));
        }
        eng.plant(&networks.0, &networks.1, Some(&base.to_path_buf()))
            .map_err(RunFail::Refused)?;
        if let Some(why) = eng.start_serves_err() {
            // A serve program that never becomes ready or fails its first
            // start is a refusal of the whole run (SPEC 3.2, 5.3).
            return Err(RunFail::Refused(why));
        }
        let outcome = eng.run();
        // A run that is over has finished every trace, and the engine forgets
        // a finished trace (decision 0020): every fixture checks it does.
        if outcome.refused.is_none() && outcome.harness.is_none() && outcome.kept != 0 {
            return Err(RunFail::Harness(format!(
                "the engine still held {} records of its traces when the run was over",
                outcome.kept
            )));
        }
        let streamed = captured.lock().unwrap_or_else(|p| p.into_inner()).clone();
        let appended = appended.lock().unwrap_or_else(|p| p.into_inner()).clone();
        Ok((outcome, streamed, appended))
    }))
    .map_err(|payload| {
        RunFail::Harness(
            payload
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| payload.downcast_ref::<&str>().map(|s| s.to_string()))
                .unwrap_or_else(|| "the engine panicked".to_string()),
        )
    })
    .and_then(|r| r)
}

/// Run one fixture directory (CONFORMANCE 3-7). `Ok(())` on a pass.
pub fn run_fixture(_root: &Path, found: &Discovered) -> std::result::Result<(), Result> {
    let fixture_path = found.dir.join("fixture.json");
    let fx = fixture::load(&fixture_path.to_string_lossy()).map_err(|e| Result::Failed { diff: e.concat() })?;
    if let Some(reason) = fx.pending.clone() {
        return Err(Result::Pending { reason });
    }
    let networks = match load_networks(&found.dir, &fx) {
        Ok(net) => net,
        Err(e) => {
            // A network that does not pass `check` is one of the refusals of
            // 4.3: the fixture passes when it expects one.
            if fx.refuses {
                return Ok(());
            }
            return Err(Result::Failed {
                diff: format!("the network file does not check: {}", e.join("; ")),
            });
        }
    };

    // The run with the scripted observer (of CONFORMANCE 6), if it has one.
    let base = found.dir.clone();
    let (first, first_stream, first_journal) = match one_run(&fx, &networks, true, &base) {
        Ok(run) => run,
        Err(RunFail::Refused(why)) => {
            // A refusal passes exactly the fixtures that expect one (4.3).
            return if fx.refuses {
                Ok(())
            } else {
                Err(Result::Failed {
                    diff: format!("the engine refused the run: {}", why),
                })
            };
        }
        Err(RunFail::Harness(why)) => {
            return Err(Result::Failed {
                diff: format!("harness failure: {}", why),
            });
        }
    };
    if let Some(why) = &first.refused {
        if fx.refuses {
            return Ok(()); // the engine refused: the fixture passes (4.3)
        }
        return Err(Result::Failed {
            diff: format!("the engine refused the run: {}", why),
        });
    }
    if fx.refuses {
        return Err(Result::Failed {
            diff: "the fixture expects a refusal, but the engine started the run".into(),
        });
    }
    check_stream(&first.events, &first_stream).map_err(|e| Result::Failed {
        diff: format!("the live stream is not the run's events, in order: {}", e),
    })?;
    let mut actual = first.events.clone();
    filter_flagged(&mut actual, fx.notes, fx.finished);
    let mut expected = fx.expect.clone();
    filter_flagged(&mut expected, fx.notes, fx.finished);
    compare(&actual, &expected).map_err(|e| Result::Failed { diff: e })?;
    if let Some(expected) = &fx.expect_journal {
        compare(&first_journal, expected).map_err(|e| Result::Failed {
            diff: format!("the journal lines the run appended: {}", e),
        })?;
    }

    // SPEC 8.5 / CONFORMANCE 6: the run without the observer (its rules
    // removed), when there is one, or the fixture pins two lists.
    if !fx.observer.is_empty() || fx.expect_without.is_some() {
        let (second, second_stream, _) = match one_run(&fx, &networks, false, &base) {
            Ok(run) => run,
            Err(RunFail::Refused(why)) => {
                return Err(Result::Failed {
                    diff: format!("the run without the observer was refused: {}", why),
                });
            }
            Err(RunFail::Harness(why)) => {
                return Err(Result::Failed {
                    diff: format!("harness failure without the observer: {}", why),
                });
            }
        };
        check_stream(&second.events, &second_stream).map_err(|e| Result::Failed {
            diff: format!("the second run's live stream is not its events: {}", e),
        })?;
        // Which list belongs to which run (CONFORMANCE 6 rule 2): always
        // `expectWithout` when the fixture has one; `expect` stands in for the
        // observer's own run only when the observer has no rules; with rules
        // and no `expectWithout` the without-run is judged by the two checks
        // of `check_observer` alone.
        if fx.expect_without.is_some() || fx.observer.is_empty() {
            let target = fx.expect_without.clone().unwrap_or_else(|| fx.expect.clone());
            let mut actual = second.events.clone();
            filter_flagged(&mut actual, fx.notes, fx.finished);
            let mut expected = target.clone();
            filter_flagged(&mut expected, fx.notes, fx.finished);
            compare(&actual, &expected).map_err(|e| Result::Failed {
                diff: format!("the run without the observer: {}", e),
            })?;
        }
        if !fx.observer.is_empty() {
            check_observer(&fx, &first.events, &second.events, &first.injected_traces).map_err(|e| Result::Failed { diff: e })?;
        }
    }
    Ok(())
}

// -- The live stream (SPEC 9.1, CONFORMANCE 3.6) ----------------------------

/// The consumer in `one_run` keeps a copy of each owned event it is given,
/// then alters the event and, when `streamFails`, panics. The engine swallows
/// that panic and owns a separate trace event. Compare the independent copies
/// event for event, in order, with notes and finished included.
fn check_stream(events: &[Value], streamed: &[Value]) -> std::result::Result<(), String> {
    if streamed.len() != events.len() {
        return Err(format!("{} events, {}", streamed.len(), events.len()));
    }
    for (i, (a, b)) in streamed.iter().zip(events.iter()).enumerate() {
        if !a.deep_eq(b) {
            return Err(format!(
                "event {}: the copy {} differs from the engine's event {}",
                i,
                json::write(a),
                json::write(b)
            ));
        }
    }
    Ok(())
}

// -- The two-run observer rule (SPEC 8.5, CONFORMANCE 6) --------------------

/// The events before the first `inject` note are identical in both runs, and,
/// when `independent` (or nothing was injected), removing the events of the
/// traces that start at an injection from the run with the observer leaves
/// exactly the events of the run without it. Notes take no part: a note names
/// a neuron, not a trace.
fn check_observer(fx: &Fixture, with: &[Value], without: &[Value], injected: &[u64]) -> std::result::Result<(), String> {
    let split = with
        .iter()
        .position(|e| e.get("what").and_then(|v| v.as_str()) == Some("inject"))
        .unwrap_or(with.len());
    let mut head = strip_notes(&with[..split]);
    let mut other = strip_notes(&without[..with[..split].len().min(without.len())]);
    if head.len() != other.len() {
        return Err(format!(
            "the runs differ before the first inject note: {} events there, {} without the observer",
            head.len(),
            other.len()
        ));
    }
    if let Err(d) = compare(&head, &other) {
        return Err(format!("the runs differ before the first inject note: {}", d));
    }
    let _ = &mut head;
    let _ = &mut other;
    if !fx.independent && !injected.is_empty() {
        return Ok(()); // only the prefix-identity check
    }
    if injected.is_empty() {
        // Nothing was injected: the whole lists are compared (notes removed).
        let a = strip_notes(with);
        let b = strip_notes(without);
        if a.len() != b.len() {
            return Err(format!(
                "the observer was not shown to change anything, yet the runs differ in length ({} vs {})",
                a.len(),
                b.len()
            ));
        }
        if let Err(d) = compare(&a, &b) {
            return Err(format!("the runs differ although nothing was injected: {}", d));
        }
        return Ok(());
    }
    let roots: Vec<String> = injected.iter().map(|t| t.to_string()).collect();
    let has_trace = |e: &Value| -> bool {
        e.get("trace")
            .and_then(|v| v.as_str())
            .map(|t| roots.iter().any(|r| r == t))
            .unwrap_or(false)
    };
    let kept: Vec<Value> = strip_notes(with).into_iter().filter(|e| !has_trace(e)).collect();
    let other = strip_notes(without);
    if kept.len() != other.len() {
        return Err(format!(
            "the injected traces removed, {} events remain, against {} without the observer",
            kept.len(),
            other.len()
        ));
    }
    if let Err(d) = compare(&kept, &other) {
        return Err(format!("the injected traces do not add only their own: {}", d));
    }
    Ok(())
}

fn strip_notes(events: &[Value]) -> Vec<Value> {
    events
        .iter()
        .filter(|e| e.get("type").and_then(|v| v.as_str()) != Some("note"))
        .cloned()
        .collect()
}

// -- Comparison (CONFORMANCE 3) ---------------------------------------------

/// Removes the events the fixture's `notes`/`finished` flags leave out, from
/// both lists, before anything else (3.1).
fn filter_flagged(events: &mut Vec<Value>, notes: bool, finished: bool) {
    events.retain(|e| {
        let t = e.get("type").and_then(|v| v.as_str()).unwrap_or("");
        if t == "note" {
            notes
        } else if t == "finished" {
            finished
        } else {
            true
        }
    });
}

/// Ids become `#1`, `#2`, ... by first appearance over the list; the fields
/// are scanned in the order id, trace, replyTo, cause, trigger (CONFORMANCE 3.2).
fn normalize(events: &mut [Value]) {
    let mut seen: HashMap<String, String> = HashMap::new();
    let mut next: usize = 1;
    for ev in events.iter_mut() {
        for field in ["id", "trace", "replyTo", "cause", "trigger"] {
            let Some(Value::Str(s)) = ev.get(field).cloned() else { continue };
            let map = match seen.get(&s) {
                Some(n) => n.clone(),
                None => {
                    let n = format!("#{}", next);
                    next += 1;
                    seen.insert(s.clone(), n.clone());
                    n
                }
            };
            if let Value::Obj(entries) = ev {
                for (k, v) in entries.iter_mut() {
                    if k == field {
                        *v = Value::Str(map.clone());
                    }
                }
            }
        }
    }
}

/// One by one, every field, `t` included (3.3); ids are renormalised by first
/// appearance over each list first (3.2), and an `error`'s or an `unknown`'s
/// message is compared as a prefix (3.4). Returns the first difference.
fn compare(actual: &[Value], expected: &[Value]) -> std::result::Result<(), String> {
    let mut actual_norm = actual.to_vec();
    let mut expected_norm = expected.to_vec();
    normalize(&mut actual_norm);
    normalize(&mut expected_norm);
    if actual_norm.len() != expected_norm.len() {
        let first_exp = expected_norm
            .get(actual_norm.len())
            .map(json::write)
            .unwrap_or_else(|| "(none)".to_string());
        return Err(format!(
            "expected {} events, got {}: the first event the actual list is missing is {}",
            expected_norm.len(),
            actual_norm.len(),
            first_exp
        ));
    }
    for (i, (exp, act)) in expected_norm.iter().zip(actual_norm.iter()).enumerate() {
        if let Some(why) = event_mismatch(exp, act) {
            return Err(format!(
                "at event {}: expected {}\n        got: {}\n        why: {}",
                i,
                json::write(exp),
                json::write(&actual_norm[i]),
                why
            ));
        }
    }
    Ok(())
}

/// One event against its expected event, every field (3.3): `via` absent
/// equals "emit"; a field the expected event does not have MUST NOT be in the
/// actual one; messages of error and unknown are prefixes.
fn event_mismatch(exp: &Value, act: &Value) -> Option<String> {
    let kind = |v: &Value| -> Option<&'static str> {
        match v.get("type").and_then(|t| t.as_str()) {
            Some("error") => Some("error"),
            Some("unknown") => Some("unknown"),
            _ => None,
        }
    };
    if exp == act {
        return None;
    }
    let expected_entries = match exp {
        Value::Obj(entries) => entries.clone(),
        _ => return Some("the expected event is not an object".into()),
    };
    let actual_entries = match act {
        Value::Obj(entries) => entries.clone(),
        _ => return Some("the actual event is not an object".into()),
    };
    for (k, v) in &expected_entries {
        let actual = actual_entries.iter().find(|(ak, _)| ak == k).map(|(_, av)| av);
        let Some(actual) = actual else {
            return Some(format!("the field '{}' is missing", k));
        };
        let is_message = k == "message" && kind(exp).is_some();
        if is_message {
            if let (Value::Str(p), Value::Str(m)) = (v, actual) {
                if !m.starts_with(p.as_str()) {
                    return Some(format!("\"{}\" does not start with \"{}\"", m, p));
                }
                continue;
            }
        }
        if !actual.deep_eq(v) {
            return Some(format!(
                "the field '{}': expected {}, got {}",
                k,
                json::write(v),
                json::write(actual)
            ));
        }
    }
    for (k, _) in &actual_entries {
        if !expected_entries.iter().any(|(ek, _)| ek == k) {
            return Some(format!("the field '{}' is not in the expected event", k));
        }
    }
    None
}

impl Engine {
    /// The start-up error, for the runner's single failure path; refusals are
    /// carried in the outcome instead.
    pub fn start_serves_err(&mut self) -> Option<String> {
        self.start_serves().err()
    }
}

/// The runner's `one_run`, exposed for the scratch harness while debugging.
#[doc(hidden)]
pub fn run_for_debug(fx: &crate::fixture::Fixture, networks: &(Network, NetFiles)) -> std::result::Result<RunOutcome, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut eng = Engine::new(
            fx.inputs.clone(),
            fx.script.clone(),
            fx.script.clone(),
            fx.ping_every,
            fx.observer.clone(),
        );
        eng.plant(&networks.0, &networks.1, None)
            .map_err(|e| format!("the engine did not start: {}", e))?;
        if let Some(why) = eng.start_serves_err() {
            return Err(why);
        }
        Ok(eng.run())
    }))
    .map_err(|payload| {
        payload
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| payload.downcast_ref::<&str>().map(|s| s.to_string()))
            .unwrap_or_else(|| "the engine panicked".to_string())
    })
    .and_then(|r| r)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_fixture(relative: &str) -> (Fixture, (Network, NetFiles), PathBuf) {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../spec/fixtures").join(relative);
        let fx = fixture::load(&dir.join("fixture.json").to_string_lossy()).expect("fixture loads");
        let networks = load_networks(&dir, &fx).expect("network loads");
        (fx, networks, dir)
    }

    #[test]
    fn every_run_has_an_independent_live_stream() {
        let (fx, networks, base) = test_fixture("budget/removing-an-observer-changes-nothing-before-its-injection");
        for with_observer in [true, false] {
            let (outcome, streamed, _) = one_run(&fx, &networks, with_observer, &base)
                .unwrap_or_else(|_| panic!("the run succeeds with observer = {with_observer}"));
            assert!(outcome.events.iter().any(|e| e.get("type").and_then(Value::as_str) == Some("note")));
            assert!(outcome
                .events
                .iter()
                .any(|e| e.get("type").and_then(Value::as_str) == Some("finished")));
            assert!(outcome.events.iter().all(|e| !e.has("consumerMutated")));
            assert!(streamed.iter().all(|e| !e.has("consumerMutated")));
            check_stream(&outcome.events, &streamed).expect("the consumer sees the full trace once, in order");
        }
    }

    #[test]
    fn stream_comparator_rejects_dropped_reordered_extra_and_altered_events() {
        let events = vec![
            json::parse(r#"{"type":"signal","t":0}"#).expect("signal"),
            json::parse(r#"{"type":"note","t":1}"#).expect("note"),
            json::parse(r#"{"type":"finished","t":2}"#).expect("finished"),
        ];
        check_stream(&events, &events).expect("identical independent copies pass");

        let dropped = events[..events.len() - 1].to_vec();
        assert!(check_stream(&events, &dropped).is_err(), "a dropped event fails");

        let mut reordered = events.clone();
        reordered.swap(0, 1);
        assert!(check_stream(&events, &reordered).is_err(), "reordered events fail");

        let mut extra = events.clone();
        extra.push(events[0].clone());
        assert!(check_stream(&events, &extra).is_err(), "an extra event fails");

        let mut altered = events.clone();
        altered[1] = Value::Bool(false);
        assert!(check_stream(&events, &altered).is_err(), "an altered event fails");
    }

    #[test]
    fn stream_fails_panics_on_every_event_without_changing_the_run() {
        let (fx, networks, base) = test_fixture("stream/a-failing-consumer-changes-nothing");
        assert!(fx.stream_fails);
        let (outcome, streamed, _) = one_run(&fx, &networks, true, &base).unwrap_or_else(|_| panic!("consumer panics stay out of the run"));
        assert_eq!(outcome.refused, None);
        assert_eq!(outcome.harness, None);
        check_stream(&outcome.events, &streamed).expect("every event reaches the panicking consumer");
        compare(&outcome.events, &fx.expect).expect("consumer panics leave the run events unchanged");
    }
}
