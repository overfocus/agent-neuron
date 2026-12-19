// Composed files nest at most `MAX_COMPOSED_DEPTH` deep, along the longest
// path (#72): an engine limit like the JSON nesting limit, so that loading,
// checking and planting a deeper tree refuse it instead of exhausting the
// stack.
use rust_engine::engine::Engine;
use rust_engine::fixture::{CallEntry, Input, Prog};
use rust_engine::net::MAX_COMPOSED_DEPTH;
use rust_engine::{check, json, runner};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

struct Temp {
    dir: PathBuf,
}

impl Temp {
    fn new(tag: &str) -> Temp {
        let dir = std::env::temp_dir().join(format!(
            "neuron-composed-depth-{}-{}-{}",
            tag,
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        Temp { dir }
    }

    fn write(&self, name: &str, contents: &str) -> PathBuf {
        let path = self.dir.join(name);
        std::fs::write(&path, contents).expect("write file");
        path
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// A chain `depth` composed files deep: the outer `network.json` (a source
/// `s` linked to `c`, which composes `n1.json`), then `n1.json` to
/// `n<depth>.json`, each a single neuron `c` composing the next, the last a
/// program. Returns the outer file.
fn chain(temp: &Temp, depth: usize) -> PathBuf {
    for k in 1..=depth {
        let c = if k == depth {
            r#"{"id":"c","run":["unused"]}"#.to_string()
        } else {
            format!(r#"{{"id":"c","network":"n{}.json"}}"#, k + 1)
        };
        temp.write(
            &format!("n{k}.json"),
            &format!(r#"{{"version":0,"neurons":[{c}],"entry":"c","exit":"c"}}"#),
        );
    }
    temp.write(
        "network.json",
        r#"{"version":0,"neurons":[{"id":"s","source":true},{"id":"c","network":"n1.json"}],"links":[{"from":"s","to":"c"}]}"#,
    )
}

fn errors(path: &Path) -> Vec<String> {
    check::tree(path.to_string_lossy().as_ref())
        .into_iter()
        .filter(|d| d.error)
        .map(|d| d.message)
        .collect()
}

#[test]
fn a_chain_at_the_limit_checks_loads_and_answers() {
    let temp = Temp::new("at");
    let root = chain(&temp, MAX_COMPOSED_DEPTH);
    assert_eq!(errors(&root), Vec::<String>::new());
    let (outer, files) = runner::load_network_tree(&root).expect("a tree at the limit loads");
    assert_eq!(files.len(), MAX_COMPOSED_DEPTH);
    // The program's path: `c` once for the outer file and once per file.
    let prog = format!("{}c", "c/".repeat(MAX_COMPOSED_DEPTH));
    let script = HashMap::from([(
        prog,
        Prog {
            starts: Vec::new(),
            calls: vec![CallEntry {
                when: None,
                as_name: None,
                args: None,
                after: 0,
                reply: json::parse(r#"{"answer":"deep"}"#).expect("reply JSON"),
                ignore_term: false,
                leaves: false,
                on_cancel: None,
            }],
        },
    )]);
    let input = Input {
        at: 0,
        source: "s".to_string(),
        payload: json::Value::Int(1),
        replaces: None,
        budget: None,
    };
    let mut engine = Engine::new(vec![input], script.clone(), script, 10_000, Vec::new());
    engine.plant(&outer, &files, Some(&temp.dir)).expect("a tree at the limit plants");
    let outcome = engine.run();
    assert_eq!(outcome.refused, None);
    assert_eq!(outcome.harness, None);
    assert_eq!(outcome.printed_answers(), vec!["deep"]);
}

#[test]
fn a_chain_one_past_the_limit_is_refused_by_load_and_check() {
    let temp = Temp::new("past");
    let root = chain(&temp, MAX_COMPOSED_DEPTH + 1);
    let Err(refusal) = runner::load_network_tree(&root) else {
        panic!("a tree past the limit is refused")
    };
    assert_eq!(refusal.len(), 1, "{refusal:?}");
    assert!(
        refusal[0].ends_with(&format!(
            "composed files nest deeper than the engine's limit of {MAX_COMPOSED_DEPTH}"
        )),
        "{}",
        refusal[0]
    );
    // One error, at the `network` key of the file that names the file past
    // the limit.
    let diags: Vec<_> = check::tree(root.to_string_lossy().as_ref())
        .into_iter()
        .filter(|d| d.error)
        .collect();
    assert_eq!(diags.len(), 1, "{diags:?}");
    assert!(
        diags[0].message.contains("nest deeper than the engine's limit"),
        "{}",
        diags[0].message
    );
    let file = diags[0].file.clone().unwrap_or_default();
    assert!(file.ends_with(&format!("n{MAX_COMPOSED_DEPTH}.json")), "{file}");
    assert!(diags[0].pos.is_some(), "{diags:?}");
}

/// Each file is shallow the first time it is reached (the outer file names
/// every one directly, the deepest first), but `n1` to `n<limit+1>` also
/// compose one another in a chain: the longest path is what counts.
#[test]
fn the_longest_path_counts_not_the_shallowest() {
    let temp = Temp::new("diamond");
    let depth = MAX_COMPOSED_DEPTH + 1;
    chain(&temp, depth);
    let mut neurons = vec![r#"{"id":"s","source":true}"#.to_string()];
    for k in (1..=depth).rev() {
        neurons.push(format!(r#"{{"id":"d{k}","network":"n{k}.json"}}"#));
    }
    let root = temp.write(
        "wide.json",
        &format!(
            r#"{{"version":0,"neurons":[{}],"links":[{{"from":"s","to":"d1"}}]}}"#,
            neurons.join(",")
        ),
    );
    let Err(refusal) = runner::load_network_tree(&root) else {
        panic!("the longest path is past the limit")
    };
    assert!(refusal[0].contains("nest deeper than the engine's limit"), "{refusal:?}");
    let errs = errors(&root);
    assert_eq!(errs.len(), 1, "{errs:?}");
    assert!(errs[0].contains("nest deeper than the engine's limit"), "{}", errs[0]);
}

/// The binary on a chain far past the limit ends with the refusal, not a
/// stack overflow: `check` and `run` both exit 1 and say why.
#[test]
fn the_binary_refuses_a_very_deep_chain_without_aborting() {
    let temp = Temp::new("binary");
    let root = chain(&temp, 20_000);
    let inputs = temp.write("inputs.jsonl", "{\"at\":0,\"source\":\"s\",\"payload\":1}\n");
    let engine = env!("CARGO_BIN_EXE_neuron-engine");
    let checked = Command::new(engine).arg("check").arg(&root).output().expect("check runs");
    let out = String::from_utf8_lossy(&checked.stdout);
    assert_eq!(checked.status.code(), Some(1), "{out}{}", String::from_utf8_lossy(&checked.stderr));
    assert!(out.contains("nest deeper than the engine's limit"), "{out}");
    let ran = Command::new(engine)
        .arg("run")
        .arg(&root)
        .arg("--inputs")
        .arg(&inputs)
        .output()
        .expect("run runs");
    let err = String::from_utf8_lossy(&ran.stderr);
    assert_eq!(ran.status.code(), Some(1), "{err}");
    assert!(err.contains("nest deeper than the engine's limit"), "{err}");
}

/// A cycle that closes through a file the load reached first on another path
/// (the outer file names `b` and `c`, which name each other): refused as a
/// cycle (2.6) by load and check alike, not planted without end.
#[test]
fn a_cycle_through_a_file_loaded_on_another_path_is_refused() {
    let temp = Temp::new("cycle");
    temp.write(
        "b.json",
        r#"{"version":0,"neurons":[{"id":"x","network":"c.json"}],"entry":"x","exit":"x"}"#,
    );
    temp.write(
        "c.json",
        r#"{"version":0,"neurons":[{"id":"y","network":"b.json"}],"entry":"y","exit":"y"}"#,
    );
    let root = temp.write(
        "network.json",
        r#"{"version":0,"neurons":[{"id":"s","source":true},{"id":"b","network":"b.json"},{"id":"c","network":"c.json"}],"links":[{"from":"s","to":"b"},{"from":"s","to":"c"}]}"#,
    );
    let Err(refusal) = runner::load_network_tree(&root) else {
        panic!("a cycle through a file loaded on another path is refused")
    };
    assert_eq!(refusal.len(), 1, "{refusal:?}");
    assert!(refusal[0].contains("composed file cycle"), "{}", refusal[0]);
    let errs = errors(&root);
    assert!(
        !errs.is_empty() && errs.iter().all(|e| e.contains("composed file cycle")),
        "{errs:?}"
    );
}
