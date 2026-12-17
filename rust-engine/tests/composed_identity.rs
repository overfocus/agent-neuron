// Composed files use the absolute lexical paths pinned by SPEC 2.6, never a
// relative string alone or a symlink-collapsed identity. Cycle refusal is
// pinned by SPEC 2.6/2.7 and the composed/refuses-a-composition-cycle fixture.
use rust_engine::engine::{Engine, RunOutcome};
use rust_engine::fixture::{CallEntry, Input, Prog};
use rust_engine::{check, json, runner};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

struct Temp {
    dir: PathBuf,
}

impl Temp {
    fn new(tag: &str) -> Temp {
        let dir = std::env::temp_dir().join(format!(
            "neuron-composed-identity-{}-{}-{}",
            tag,
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        Temp { dir }
    }

    fn write(&self, name: &str, contents: &str) -> PathBuf {
        let path = self.dir.join(name);
        std::fs::create_dir_all(path.parent().expect("file parent")).expect("parent dir");
        std::fs::write(&path, contents).expect("write file");
        path
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn root(temp: &Temp, path: &str, entries: &[(&str, &str)]) -> PathBuf {
    let mut neurons = String::from(r#"{"id":"s","source":true}"#);
    let mut links = Vec::new();
    for (id, file) in entries {
        neurons.push_str(&format!(r#",{{"id":"{}","network":"{}"}}"#, id, file));
        links.push(format!(r#"{{"from":"s","to":"{}"}}"#, id));
    }
    temp.write(
        path,
        &format!("{{\"version\":0,\"neurons\":[{}],\"links\":[{}]}}", neurons, links.join(",")),
    )
}

fn wrapper(temp: &Temp, path: &str, declared: &str, options: &str) {
    temp.write(
        path,
        &format!(
            "{{\"version\":0,\"neurons\":[{{\"id\":\"x\",\"network\":\"{}\"{}}}],\"entry\":\"x\",\"exit\":\"x\"}}",
            declared, options
        ),
    );
}

fn leaf(temp: &Temp, path: &str, id: &str, options: &str) {
    temp.write(
        path,
        &format!(
            "{{\"version\":0,\"neurons\":[{{\"id\":\"{}\",\"run\":[\"unused\"]{}}}],\"entry\":\"{}\",\"exit\":\"{}\"}}",
            id, options, id, id
        ),
    );
}

fn program(after: u64, answer: &str) -> Prog {
    Prog {
        starts: Vec::new(),
        calls: vec![CallEntry {
            when: None,
            as_name: None,
            args: None,
            after,
            reply: json::parse(&format!(r#"{{"answer":"{}"}}"#, answer)).expect("reply JSON"),
            ignore_term: false,
            leaves: false,
            on_cancel: None,
        }],
    }
}

fn run_tree(path: &Path, script: HashMap<String, Prog>) -> (RunOutcome, usize) {
    let (outer, files) = runner::load_network_tree(path).expect("network tree loads");
    let file_count = files.len();
    let input = Input {
        at: 0,
        source: "s".to_string(),
        payload: json::Value::Int(1),
        replaces: None,
        budget: None,
    };
    let base = path.parent().expect("root parent").to_path_buf();
    let mut engine = Engine::new(vec![input], script.clone(), script, 10_000, Vec::new());
    engine.plant(&outer, &files, Some(&base)).expect("network plants");
    assert_eq!(engine.start_serves_err(), None);
    let outcome = engine.run();
    assert_eq!(outcome.refused, None);
    assert_eq!(outcome.harness, None);
    (outcome, file_count)
}

#[test]
fn same_nested_relative_name_under_different_parents_runs_each_graph() {
    let temp = Temp::new("parents");
    let root = root(&temp, "network.json", &[("A", "a/inner.json"), ("B", "b/inner.json")]);
    wrapper(&temp, "a/inner.json", "common.json", "");
    wrapper(&temp, "b/inner.json", "common.json", "");
    leaf(&temp, "a/common.json", "aLeaf", "");
    leaf(&temp, "b/common.json", "bLeaf", "");
    let diagnostics = check::tree(root.to_string_lossy().as_ref());
    assert!(diagnostics.iter().all(|diagnostic| !diagnostic.error), "{:?}", diagnostics);
    let script = HashMap::from([
        ("A/x/aLeaf".to_string(), program(0, "from a")),
        ("B/x/bLeaf".to_string(), program(0, "from b")),
    ]);

    let (outcome, file_count) = run_tree(&root, script);
    assert_eq!(file_count, 4);
    let mut answers = outcome.printed_answers();
    answers.sort();
    assert_eq!(answers, vec!["from a", "from b"]);
}

#[cfg(unix)]
#[test]
fn symlink_and_direct_paths_keep_their_own_declaring_directories() {
    let temp = Temp::new("symlink");
    let root = root(&temp, "network.json", &[("A", "alias/inner.json"), ("B", "real/inner.json")]);
    wrapper(&temp, "real/inner.json", "common.json", "");
    leaf(&temp, "alias/common.json", "aliasLeaf", "");
    leaf(&temp, "real/common.json", "realLeaf", "");
    std::os::unix::fs::symlink("../real/inner.json", temp.dir.join("alias/inner.json")).expect("inner symlink");
    let diagnostics = check::tree(root.to_string_lossy().as_ref());
    assert!(diagnostics.iter().all(|diagnostic| !diagnostic.error), "{:?}", diagnostics);
    let script = HashMap::from([
        ("A/x/aliasLeaf".to_string(), program(0, "from alias")),
        ("B/x/realLeaf".to_string(), program(0, "from real")),
    ]);

    let (outcome, file_count) = run_tree(&root, script);
    assert_eq!(
        file_count, 4,
        "a symlink spelling and its direct path have distinct lexical identities"
    );
    let mut answers = outcome.printed_answers();
    answers.sort();
    assert_eq!(answers, vec!["from alias", "from real"]);
}

#[cfg(unix)]
#[test]
fn directory_symlink_before_parent_reads_the_same_lexical_file_in_check_and_run() {
    let temp = Temp::new("symlink-parent");
    let root = root(&temp, "network.json", &[("A", "link/../inner.json")]);
    wrapper(&temp, "inner.json", "common.json", "");
    leaf(&temp, "common.json", "lexicalLeaf", "");
    temp.write("target/nested/.keep", "");
    temp.write(
        "target/inner.json",
        r#"{"version":0,"neurons":[{"id":"wrong","network":"missing.json"}],"entry":"wrong","exit":"wrong"}"#,
    );
    std::os::unix::fs::symlink("target/nested", temp.dir.join("link")).expect("directory symlink");

    // The kernel would read target/inner.json for the raw spelling. SPEC 2.6's
    // lexical normalization makes both check and run read ./inner.json instead.
    let diagnostics = check::tree(root.to_string_lossy().as_ref());
    assert!(diagnostics.iter().all(|diagnostic| !diagnostic.error), "{:?}", diagnostics);
    let script = HashMap::from([("A/x/lexicalLeaf".to_string(), program(0, "from lexical"))]);
    let (outcome, file_count) = run_tree(&root, script);
    assert_eq!(file_count, 2);
    assert_eq!(outcome.printed_answers(), vec!["from lexical"]);
}

#[test]
fn spellings_of_one_file_share_loading_but_not_an_instance() {
    let temp = Temp::new("spellings");
    let root = root(
        &temp,
        "network.json",
        &[("left", "shared/inner.json"), ("right", "shared/nested/../inner.json")],
    );
    temp.write("shared/nested/.keep", "");
    temp.write(
        "shared/inner.json",
        r#"{
  "version":0,
  "neurons":[
    {"id":"e","serve":["unused"]},
    {"id":"x","run":["unused"]}
  ],
  "links":[{"from":"e","to":"x"}],
  "entry":"e",
  "exit":"x"
}"#,
    );
    let script = HashMap::from([
        ("left/e".to_string(), program(50, "L")),
        ("left/x".to_string(), program(0, "left done")),
        ("right/e".to_string(), program(50, "R")),
        ("right/x".to_string(), program(0, "right done")),
    ]);

    let (outcome, file_count) = run_tree(&root, script);
    assert_eq!(file_count, 1, "two spellings of one resolved file load once");
    let answer_times: Vec<i64> = outcome
        .events
        .iter()
        .filter(|event| event.get("type").and_then(|v| v.as_str()) == Some("answer"))
        .map(|event| event.get("t").and_then(|v| v.as_i64()).expect("answer time"))
        .collect();
    assert_eq!(answer_times, vec![50, 50], "each entry has its own one-slot inner process");
    let mut answers = outcome.printed_answers();
    answers.sort();
    assert_eq!(answers, vec!["left done", "right done"]);
}

#[test]
fn composition_cycles_are_positioned_errors_before_planting() {
    let temp = Temp::new("cycle");
    let root = root(&temp, "network.json", &[("A", "a/one.json")]);
    wrapper(&temp, "a/one.json", "../b/two.json", "");
    wrapper(&temp, "b/two.json", "../a/one.json", "");

    let diagnostics = check::tree(root.to_string_lossy().as_ref());
    let errors: Vec<_> = diagnostics.iter().filter(|diagnostic| diagnostic.error).collect();
    assert_eq!(errors.len(), 1, "{:?}", diagnostics);
    assert!(errors[0].message.contains("composed file cycle"), "{}", errors[0].message);
    assert!(
        errors[0].pos.is_some_and(|pos| pos.column > 1),
        "the closing network key has its own position: {:?}",
        errors[0]
    );
    assert!(errors[0].file.as_deref().is_some_and(|file| file.ends_with("b/two.json")));

    let first = runner::load_network_tree(&root).expect_err("a cycle cannot plant a finite instance forest");
    let second = runner::load_network_tree(&root).expect_err("the refusal is repeatable");
    assert!(
        first.iter().any(|error| error.contains("composed file cycle")),
        "{}",
        first.join("\n")
    );
    assert_eq!(first, second);
}

#[test]
fn may_and_effect_folds_use_the_file_that_will_plant() {
    let temp = Temp::new("folds");

    let may_root = root(&temp, "may/network.json", &[("A", "a/inner.json"), ("B", "b/inner.json")]);
    wrapper(&temp, "may/a/inner.json", "common.json", "");
    wrapper(&temp, "may/b/inner.json", "common.json", "");
    leaf(&temp, "may/a/common.json", "leaf", "");
    leaf(&temp, "may/b/common.json", "leaf", r#", "may":{"read":["b-only"]}"#);
    let errors = runner::load_network_tree(&may_root).expect_err("the second file's may must be folded");
    assert!(
        errors.iter().any(|error| error.contains("may read 'b-only'")),
        "{}",
        errors.join("\n")
    );

    let effect_root = root(&temp, "effect/network.json", &[("A", "a/inner.json"), ("B", "b/inner.json")]);
    wrapper(&temp, "effect/a/inner.json", "common.json", "");
    wrapper(&temp, "effect/b/inner.json", "common.json", "");
    leaf(&temp, "effect/a/common.json", "leaf", "");
    leaf(&temp, "effect/b/common.json", "leaf", r#", "effect":true"#);
    let errors = runner::load_network_tree(&effect_root).expect_err("the second file's effect must be folded");
    assert!(
        errors
            .iter()
            .any(|error| error.contains("'x' does not state effect and its file has an effect neuron: 'leaf'")),
        "{}",
        errors.join("\n")
    );
}

#[test]
fn budget_fold_uses_the_same_resolved_file() {
    let temp = Temp::new("budget");
    let root = root(&temp, "network.json", &[("A", "a/inner.json"), ("B", "b/inner.json")]);
    wrapper(&temp, "a/inner.json", "common.json", r#", "cost":{"a":1}"#);
    wrapper(&temp, "b/inner.json", "common.json", r#", "cost":{"b":1}"#);
    leaf(&temp, "a/common.json", "leaf", r#", "cost":{"a":1}"#);
    leaf(&temp, "b/common.json", "leaf", r#", "cost":{"b":1,"other":1}"#);

    let diagnostics = check::tree(root.to_string_lossy().as_ref());
    assert!(diagnostics.iter().all(|diagnostic| !diagnostic.error), "{:?}", diagnostics);
    let warnings: Vec<_> = diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.message.contains("has neurons costing the unit"))
        .collect();
    assert_eq!(warnings.len(), 1, "{:?}", diagnostics);
    assert!(
        warnings[0]
            .message
            .contains("has neurons costing the unit 'other' which the cost of 'x' does not name"),
        "{}",
        warnings[0].message
    );
}
