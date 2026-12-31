//! The `check` command (SPEC 2.7). The refusal fixtures' networks are the
//! contract for the error sets; the spec examples are the contract for none.
//! The fixtures are read as they are, never edited (SPEC 8, M0's rules).

use rust_engine::check;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The repo's spec directory, from the crate.
fn spec() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().join("spec")
}

fn fixture_network(path: &str) -> PathBuf {
    spec().join("fixtures").join(path).join("network.json")
}

fn err_lines(diags: &[rust_engine::net::Diag]) -> Vec<String> {
    diags.iter().filter(|d| d.error).map(|d| d.message.clone()).collect()
}

fn warn_lines(diags: &[rust_engine::net::Diag]) -> Vec<String> {
    diags.iter().filter(|d| !d.error).map(|d| d.message.clone()).collect()
}

/// A budget demands a cost on every non-source: this fixture's network has
/// exactly one such error (the uncosted `b`), and the stand-in executables
/// warn, exactly twice.
#[test]
fn check_refusal_budget_demands_a_cost_on_every_non_source() {
    let path = fixture_network("budget/refuses-a-budget-with-an-uncosted-neuron");
    let diags = check::tree(path.to_string_lossy().as_ref());
    let errs = err_lines(&diags);
    assert_eq!(errs.len(), 1, "{}", errs.join("\n"));
    assert!(
        errs[0].contains("a budget requires a cost on every non-source neuron ('b' has none, 10.1)"),
        "{}",
        errs[0]
    );
    // The position is the uncosted neuron's own line: its id key.
    let b_line = diags.iter().find(|d| d.error).and_then(|d| d.pos).unwrap();
    assert_eq!(b_line.line, 20, "the error sits at the neuron 'b' of the file");
    // The warnings: the two stand-in executables, nothing else.
    let warns = warn_lines(&diags);
    assert_eq!(warns.len(), 2, "{}", warns.join("\n"));
    assert!(warns[0].contains("the executable 'neuron-a' of 'a' is not findable on PATH"));
    assert!(warns[1].contains("the executable 'neuron-b' of 'b' is not findable on PATH"));
}

/// A composed neuron is a neuron: under a budget it needs a cost too. The one
/// error is the composed neuron's; the composed file itself checks otherwise
/// (its own two neurons carry costs) and only warns on its executables.
#[test]
fn check_refusal_an_uncosted_composed_neuron() {
    let path = fixture_network("budget/refuses-a-budget-with-an-uncosted-composed-neuron");
    let diags = check::tree(path.to_string_lossy().as_ref());
    let errs = err_lines(&diags);
    assert_eq!(errs.len(), 1, "{}", errs.join("\n"));
    assert!(
        errs[0].contains("a budget requires a cost on every non-source neuron ('diag' has none, 10.1)"),
        "{}",
        errs[0]
    );
    let warn_count = warn_lines(&diags).len();
    assert_eq!(warn_count, 2, "the inner file's two stand-in executables warn: {}", warn_count);
    // The composed file is walked: every error of it is reported under its
    // own file name (there are none here; the assertion pins the walk).
    assert!(diags
        .iter()
        .all(|d| d.file.as_deref().map(|f| f.ends_with(".json")).unwrap_or(false)));
}

/// A composed neuron states `effect` exactly when its file has an effect
/// neuron (11.5). Leaving it out is the entry's error, at its `network` key;
/// the inner file itself checks clean.
#[test]
fn check_refusal_a_composed_neuron_that_does_not_state_the_effect_inside() {
    let path = fixture_network("effect/refuses-a-composed-neuron-that-does-not-state-the-effect-inside");
    let diags = check::tree(path.to_string_lossy().as_ref());
    let errs = err_lines(&diags);
    assert_eq!(errs.len(), 1, "{}", errs.join("\n"));
    assert!(
        errs[0].contains("'box' does not state effect and its file has an effect neuron: 'notify' (11.5)"),
        "{}",
        errs[0]
    );
    let error = diags.iter().find(|d| d.error).unwrap();
    assert!(
        error.file.as_deref().unwrap().ends_with("network.json") && !error.file.as_deref().unwrap().ends_with("inner.network.json"),
        "the finding is the outer file's"
    );
    assert_eq!(error.pos.map(|p| p.line), Some(12), "the entry's network key");
}

/// The other way round: `effect` stated over a file with no effect neuron,
/// reported at the entry's `effect` key.
#[test]
fn check_refusal_effect_on_a_composed_neuron_whose_file_has_none() {
    let path = fixture_network("effect/refuses-effect-on-a-composed-neuron-whose-file-has-none");
    let diags = check::tree(path.to_string_lossy().as_ref());
    let errs = err_lines(&diags);
    assert_eq!(errs.len(), 1, "{}", errs.join("\n"));
    assert!(
        errs[0].contains("'box' states effect and its file has no effect neuron (11.5)"),
        "{}",
        errs[0]
    );
    let error = diags.iter().find(|d| d.error).unwrap();
    assert_eq!(error.pos.map(|p| p.line), Some(13), "the entry's effect key");
}

/// A composed neuron inside counts by its own `effect`: the middle file is
/// in order (its neuron states it), and the outer entry is the one refused.
#[test]
fn check_refusal_a_composed_neuron_whose_inside_states_effect_and_it_does_not() {
    let path = fixture_network("effect/refuses-a-composed-neuron-over-an-unstated-effect-two-levels-in");
    let diags = check::tree(path.to_string_lossy().as_ref());
    let errs = err_lines(&diags);
    assert_eq!(errs.len(), 1, "{}", errs.join("\n"));
    assert!(
        errs[0].contains("'box' does not state effect and its file has an effect neuron: 'mid' (11.5)"),
        "{}",
        errs[0]
    );
}

/// The spec examples check clean: no errors (the whole run set of the demos).
#[test]
fn check_examples_have_no_errors() {
    for example in [
        "alerts.network.json",
        "alerts-python.network.json",
        "alerts-python-serve.network.json",
        "alerts-budget.network.json",
        "diagnosis.network.json",
        "notify.network.json",
    ] {
        let path = spec().join("examples").join(example);
        let diags = check::tree(path.to_string_lossy().as_ref());
        assert_eq!(err_lines(&diags), Vec::<String>::new(), "{}: {:?}", example, err_lines(&diags));
        // and the positions, where present, name real lines of the file
        let line_count = std::fs::read_to_string(&path).unwrap().lines().count();
        for d in &diags {
            if let Some(p) = d.pos {
                assert!(p.line <= line_count, "{}: {:?}", example, d);
            }
        }
    }
}

// -- The rest of 2.7, on networks written here (the wordings are the
//    engine's own; the fixtures pin the refusal, not the words). ------------

/// A closed schema: two duplicate ids, two duplicated links, and links to
/// unknown ids (the nearest-id suggestion included) and into the source.
#[test]
fn check_reports_the_graph_errors() {
    let dir = tempfile();
    let file = dir.path().join("net.json");
    std::fs::write(
        &file,
        r#"{
  "version": 0,
  "name": "graph",
  "neurons": [
    {"id": "src", "source": true},
    {"id": "a", "run": ["true"]},
    {"id": "ab", "run": ["true"]},
    {"id": "i", "run": ["true"]},
    {"id": "z", "run": ["true"]}
  ],
  "links": [
    {"from": "src", "to": "aa"},
    {"from": "src", "to": "a"},
    {"from": "src", "to": "a"},
    {"from": "i", "to": "src"},
    {"from": "a", "to": "b"}
  ]
}
"#,
    )
    .unwrap();
    let diags = check::tree(file.to_string_lossy().as_ref());
    let errs = err_lines(&diags);
    assert_eq!(errs.len(), 4, "{}", errs.join("\n"));
    assert!(
        errs[0].contains("links[0]: 'aa' names a neuron the file does not have (the nearest id is 'a')"),
        "{}",
        errs[0]
    );
    assert!(errs[1].contains("links[2]: the link src -> a is duplicated"), "{}", errs[1]);
    assert!(errs[2].contains("links[3]: a link into the source 'src'"), "{}", errs[2]);
    assert!(
        errs[3].contains("links[4]: 'b' names a neuron the file does not have"),
        "{}",
        errs[3]
    );
}

/// A bad id is said once, and nothing else is said of it (issue #91): two
/// neurons with bad ids were one neuron "" to the graph, which then said a
/// link " -> " was duplicated and a cycle had no maxHops; and a refused
/// neuron file hid its entry's bad id.
#[test]
fn check_says_a_bad_id_once_and_nothing_else_of_it() {
    let dir = tempfile();
    let file = dir.path().join("net.json");
    std::fs::write(
        &file,
        r#"{"version":0,"name":"n","neurons":[{"id":"s","source":true},{"id":"1a","run":["true"]},{"id":"2b","run":["true"]}],
"links":[{"from":"s","to":"1a"},{"from":"1a","to":"2b"},{"from":"2b","to":"1a"}]}"#,
    )
    .unwrap();
    let errs = err_lines(&check::tree(file.to_string_lossy().as_ref()));
    let want = [
        "neurons[1]: id is missing or not an id",
        "neurons[2]: id is missing or not an id",
        "links[0]: 'to' must be a neuron id",
        "links[1]: 'from' must be a neuron id",
        "links[1]: 'to' must be a neuron id",
        "links[2]: 'from' must be a neuron id",
        "links[2]: 'to' must be a neuron id",
    ];
    assert_eq!(errs, want, "{}", errs.join("\n"));

    let file = dir.path().join("entry.json");
    std::fs::write(
        &file,
        r#"{"version":0,"name":"n","neurons":[{"id":"s","source":true},{"id":"1a","neuron":"missing.neuron.json"}],"links":[{"from":"s","to":"1a"}]}"#,
    )
    .unwrap();
    let errs = err_lines(&check::tree(file.to_string_lossy().as_ref()));
    assert!(
        errs.iter().any(|e| e == "the neuron file 'missing.neuron.json' is missing"),
        "{}",
        errs.join("\n")
    );
    assert_eq!(
        errs.iter().filter(|e| e.contains("id is missing or not an id")).count(),
        1,
        "{}",
        errs.join("\n")
    );
    assert_eq!(errs.len(), 3, "{}", errs.join("\n"));
}

/// A graph errors: a cycle in which no neuron has maxHops (2.7).
#[test]
fn check_reports_a_cycle_without_maxhops() {
    let dir = tempfile();
    let file = dir.path().join("net.json");
    std::fs::write(
        &file,
        r#"{
  "version": 0,
  "name": "loop",
  "neurons": [
    {"id": "src", "source": true},
    {"id": "a", "run": ["true"]},
    {"id": "b", "run": ["true"]},
    {"id": "c", "run": ["true"], "maxHops": 3}
  ],
  "links": [
    {"from": "src", "to": "a"},
    {"from": "a", "to": "b"},
    {"from": "b", "to": "a"},
    {"from": "b", "to": "c"}
  ]
}
"#,
    )
    .unwrap();
    let diags = check::tree(file.to_string_lossy().as_ref());
    let errs = err_lines(&diags);
    assert_eq!(errs.len(), 1, "{}", errs.join("\n"));
    assert!(errs[0].contains("a cycle in which no neuron has maxHops"), "{}", errs[0]);
}

/// The budget and cost amounts: not a whole number, over 2^53 - 1, an empty
/// budget, an empty cost, and a cost unit the budget lacks.
#[test]
fn check_reports_the_amount_rules() {
    let dir = tempfile();
    let file = dir.path().join("net.json");
    std::fs::write(
        &file,
        r#"{
  "version": 0,
  "name": "amounts",
  "budget": {"credits": 5},
  "neurons": [
    {"id": "src", "source": true},
    {"id": "a", "run": ["true"], "cost": {"credits": -2, "gold": 3, "silver": 0}}
  ],
  "links": [{"from": "src", "to": "a"}]
}
"#,
    )
    .unwrap();
    let diags = check::tree(file.to_string_lossy().as_ref());
    let errs = err_lines(&diags);
    // The negative amount, the units the budget lacks (gold and silver).
    assert_eq!(errs.len(), 3, "{}", errs.join("\n"));
    assert!(
        errs.iter()
            .any(|m| m.contains("'credits' is not a whole number from 0 to 2^53 - 1")),
        "{}",
        errs.join("\n")
    );
    assert!(
        errs.iter()
            .any(|m| m.contains("the cost of 'a' names the unit 'gold' which the file's budget lacks")),
        "{}",
        errs.join("\n")
    );
    assert!(
        errs.iter()
            .any(|m| m.contains("the cost of 'a' names the unit 'silver' which the file's budget lacks")),
        "{}",
        errs.join("\n")
    );

    // The empty forms.
    let file2 = dir.path().join("net2.json");
    std::fs::write(
        &file2,
        r#"{
  "version": 0,
  "name": "amounts",
  "budget": {},
  "neurons": [
    {"id": "src", "source": true},
    {"id": "a", "run": ["true"], "cost": {}}
  ],
  "links": [{"from": "src", "to": "a"}]
}
"#,
    )
    .unwrap();
    let diags = check::tree(file2.to_string_lossy().as_ref());
    let errs = err_lines(&diags);
    assert_eq!(errs.len(), 2, "{}", errs.join("\n"));
    assert!(errs[0].contains("budget is empty"), "{}", errs[0]);
    assert!(errs[1].contains("cost is empty"), "{}", errs[1]);
}

/// The warnings: a cost above the file's ceiling, and a composed file whose
/// neurons cost a unit the declaring neuron's cost does not name (10.5).
#[test]
fn check_warns_about_costs_that_can_never_run() {
    let dir = tempfile();
    let inner = dir.path().join("inner.network.json");
    std::fs::write(
        &inner,
        r#"{
  "version": 0,
  "entry": "e",
  "exit": "x",
  "neurons": [
    {"id": "e", "run": ["true"], "cost": {"credits": 1}},
    {"id": "x", "run": ["true"], "cost": {"credits": 1}},
    {"id": "w", "run": ["true"], "cost": {"credits": 1, "gold": 1}}
  ],
  "links": [{"from": "e", "to": "x"}]
}
"#,
    )
    .unwrap();
    let file = dir.path().join("net.json");
    std::fs::write(
        &file,
        r#"{
  "version": 0,
  "name": "ceilings",
  "budget": {"credits": 10},
  "neurons": [
    {"id": "src", "source": true},
    {"id": "a", "run": ["true"], "cost": {"credits": 20}},
    {"id": "box", "network": "inner.network.json", "cost": {"credits": 5}}
  ],
  "links": [
    {"from": "src", "to": "a"},
    {"from": "src", "to": "box"}
  ]
}
"#,
    )
    .unwrap();
    let diags = check::tree(file.to_string_lossy().as_ref());
    assert_eq!(err_lines(&diags), Vec::<String>::new(), "{:?}", diags);
    let warns = warn_lines(&diags);
    assert_eq!(warns.len(), 2, "{}", warns.join("\n"));
    assert!(
        warns[0].contains("the cost of 'a' is above the file's ceiling in 'credits' (it can never run)"),
        "{}",
        warns[0]
    );
    assert!(
        warns[1].contains("the file 'inner.network.json' has neurons costing the unit 'gold' which the cost of 'box' does not name"),
        "{}",
        warns[1]
    );
}

/// An `http` neuron is a warning for check and a refusal for run; a missing
/// composed file is an error at the key that names it (the library's `tree`,
/// which the MCP tools use: they have no peers file, decision 0038).
#[test]
fn check_warns_http_and_errors_a_missing_composed_file() {
    let dir = tempfile();
    let file = dir.path().join("net.json");
    std::fs::write(
        &file,
        r#"{
  "version": 0,
  "name": "missing",
  "neurons": [
    {"id": "src", "source": true},
    {"id": "h", "http": "http://127.0.0.1:9/x"},
    {"id": "box", "network": "not-here.network.json"}
  ],
  "links": [
    {"from": "src", "to": "h"},
    {"from": "h", "to": "box"}
  ]
}
"#,
    )
    .unwrap();
    let diags = check::tree(file.to_string_lossy().as_ref());
    let errs = err_lines(&diags);
    assert!(
        errs.len() == 1 && errs[0].contains("the network file 'not-here.network.json' is missing"),
        "{}",
        errs.join("\n")
    );
    let warns = warn_lines(&diags);
    assert!(
        warns.len() == 1 && warns[0].contains("an http neuron") && warns[0].contains("check cannot reach it"),
        "{}",
        warns.join("\n")
    );
}

/// `check --peers` (decision 0038): a network node the peers file places is
/// skipped (its file is the peer's), one it does not place is still missing,
/// now an error as in a run, and a file that is there is not read for a
/// placed node (a broken copy beside it is not reported).
#[test]
fn check_with_peers_skips_a_placed_network_node() {
    let dir = tempfile();
    let net = |name: &str, body: &str| {
        std::fs::write(dir.path().join(name), body).unwrap();
        dir.path().join(name).to_string_lossy().to_string()
    };
    let outer = net(
        "arena.network.json",
        r#"{"version": 0, "name": "arena", "neurons": [
  {"id": "src", "source": true},
  {"id": "red", "network": "red.network.json"},
  {"id": "blue", "network": "blue.network.json"}
], "links": [{"from": "src", "to": "red"}, {"from": "src", "to": "blue"}]}"#,
    );
    net("blue.network.json", r#"{"version": 0, "name": "blue", "neurons": []}"#);
    let peers = net(
        "peers.json",
        r#"{"version": 0, "self": "a", "peers": [{"name": "r", "address": "127.0.0.1:1", "token": "0123456789abcdef0123456789abcdef"}], "placement": {"red": "r", "blue": "r"}}"#,
    );
    let one_missing = net(
        "peers2.json",
        r#"{"version": 0, "self": "a", "peers": [{"name": "r", "address": "127.0.0.1:1", "token": "0123456789abcdef0123456789abcdef"}], "placement": {"red": "r"}}"#,
    );
    let engine = env!("CARGO_BIN_EXE_neuron-engine");
    let check = |args: &[&str]| {
        let out = Command::new(engine).arg("check").args(args).output().unwrap();
        (out.status.code(), String::from_utf8_lossy(&out.stdout).to_string())
    };
    // No peers file: both files are absent or broken, red is a warning.
    let (code, out) = check(&[&outer]);
    assert_eq!(code, Some(1), "blue's file is read and is broken: {out}");
    assert!(out.contains("'red' names red.network.json, which is not here"), "{out}");
    assert!(out.contains("a run without --peers will refuse it"), "{out}");
    // Both placed: nothing is read, nothing is said.
    let (code, out) = check(&[&outer, "--peers", &peers]);
    assert_eq!(code, Some(0), "{out}");
    assert!(out.contains("0 errors, 0 warnings"), "{out}");
    // Only red placed: blue is read (and is broken).
    let (code, out) = check(&[&outer, "--peers", &one_missing]);
    assert_eq!(code, Some(1), "{out}");
    assert!(!out.contains("red.network.json"), "{out}");
    // An unplaced one that is not there is an error once the placement is known.
    std::fs::remove_file(dir.path().join("blue.network.json")).unwrap();
    let (code, out) = check(&[&outer, "--peers", &one_missing]);
    assert_eq!(code, Some(1), "{out}");
    assert!(out.contains("the network file 'blue.network.json' is missing"), "{out}");
    // A peers file that does not load, or a bare flag, is a usage error.
    let (code, _) = check(&[&outer, "--peers", "/no/such/peers.json"]);
    assert_eq!(code, Some(2));
    let (code, _) = check(&[&outer, "--peers"]);
    assert_eq!(code, Some(2));
}

/// A placed node's file is not read for the cost warning either (decision
/// 0038): a local copy whose neuron costs a unit the node's cost does not name
/// warns without a peers file and is silent when the node is placed.
#[test]
fn check_with_peers_does_not_read_a_placed_nodes_file_for_costs() {
    let dir = tempfile();
    let write = |name: &str, body: &str| {
        std::fs::write(dir.path().join(name), body).unwrap();
        dir.path().join(name).to_string_lossy().to_string()
    };
    let outer = write(
        "arena.network.json",
        r#"{"version": 0, "name": "arena", "budget": {"gold": 10}, "neurons": [
  {"id": "src", "source": true},
  {"id": "red", "network": "red.network.json", "cost": {"gold": 1}}
], "links": [{"from": "src", "to": "red"}]}"#,
    );
    write(
        "red.network.json",
        r#"{"version": 0, "name": "red", "budget": {"gold": 5, "gems": 5}, "neurons": [
  {"id": "w", "run": ["/bin/cat"], "cost": {"gems": 1}}
], "entry": "w", "exit": "w"}"#,
    );
    let peers = write(
        "peers.json",
        r#"{"version": 0, "self": "a", "peers": [{"name": "r", "address": "127.0.0.1:1", "token": "0123456789abcdef0123456789abcdef"}], "placement": {"red": "r"}}"#,
    );
    let engine = env!("CARGO_BIN_EXE_neuron-engine");
    let check = |args: &[&str]| String::from_utf8_lossy(&Command::new(engine).arg("check").args(args).output().unwrap().stdout).to_string();
    assert!(check(&[&outer]).contains("costing the unit 'gems'"), "unplaced, the copy is read");
    let placed = check(&[&outer, "--peers", &peers]);
    assert!(!placed.contains("gems"), "{placed}");
}

/// The composed file rules (2.6): a source inside, an exit with outgoing
/// links, entry/exit existence and pairing. The rules hold for the file USED
/// as composed (the wrapper names it), so the errors are the inner file's.
#[test]
fn check_reports_the_composed_file_rules() {
    let dir = tempfile();
    let inner = dir.path().join("inner.json");
    std::fs::write(
        &inner,
        r#"{
  "version": 0,
  "name": "box",
  "entry": "e",
  "exit": "x",
  "neurons": [
    {"id": "s", "source": true},
    {"id": "e", "run": ["true"]},
    {"id": "x", "run": ["true"]},
    {"id": "w", "run": ["true"]}
  ],
  "links": [{"from": "x", "to": "w"}, {"from": "e", "to": "x"}]
}
"#,
    )
    .unwrap();
    let outer = dir.path().join("outer.json");
    std::fs::write(
        &outer,
        r#"{
  "version": 0,
  "name": "outer",
  "neurons": [
    {"id": "src", "source": true},
    {"id": "box", "network": "inner.json"}
  ],
  "links": [{"from": "src", "to": "box"}]
}
"#,
    )
    .unwrap();
    let diags = check::tree(outer.to_string_lossy().as_ref());
    let errs = err_lines(&diags);
    assert_eq!(errs.len(), 2, "{}", errs.join("\n"));
    assert!(errs[0].contains("a composed file contains a source"), "{}", errs.join("\n"));
    assert!(errs[1].contains("exit has outgoing links"), "{}", errs.join("\n"));
    let diags_inner: Vec<&rust_engine::net::Diag> = diags
        .iter()
        .filter(|d| d.error)
        .filter(|d| d.file.as_deref().unwrap_or("").ends_with("inner.json"))
        .collect();
    assert_eq!(diags_inner.len(), 2, "the findings are the inner file's: {:?}", diags);
}

/// The command line: exit 0 with no error, 1 with one, 2 for usage and for a
/// file that cannot be read; an http neuron does not fail a check.
#[test]
fn check_command_exits() {
    let dir = tempfile();
    let clean = dir.path().join("clean.json");
    std::fs::write(
        &clean,
        r#"{"version": 0, "name": "clean", "neurons": [{"id": "src", "source": true}], "links": []}"#,
    )
    .unwrap();
    let http = dir.path().join("http.json");
    std::fs::write(
        &http,
        r#"{
  "version": 0,
  "name": "http",
  "neurons": [
    {"id": "src", "source": true},
    {"id": "h", "http": "http://127.0.0.1:9/x"}
  ],
  "links": [{"from": "src", "to": "h"}]
}
"#,
    )
    .unwrap();
    let bad = dir.path().join("bad.json");
    std::fs::write(&bad, r#"{"version": 0, "name": "bad", "neurons": [], "links": []}"#).unwrap();
    let engine = env!("CARGO_BIN_EXE_neuron-engine");
    let run = |args: &[&str]| {
        let out = Command::new(engine).arg("check").args(args).output().unwrap();
        (out.status.code(), String::from_utf8_lossy(&out.stdout).to_string())
    };
    let (code, _) = run(&[clean.to_string_lossy().as_ref()]);
    assert_eq!(code, Some(0));
    let (code, out) = run(&[http.to_string_lossy().as_ref()]);
    assert_eq!(code, Some(0), "{}", out);
    let (code, _) = run(&[bad.to_string_lossy().as_ref()]);
    assert_eq!(code, Some(1));
    let (code, _) = run(&["/no/such/file.json"]);
    assert_eq!(code, Some(2));
    let (code, _) = run(&[]);
    assert_eq!(code, Some(2));
    let (code, _) = run(&["a", "b"]);
    assert_eq!(code, Some(2));
}

#[test]
fn check_rejects_deep_json_without_aborting() {
    let dir = tempfile();
    let path = dir.path().join("deep.json");
    let deep = format!("{}null{}", "[".repeat(100_000), "]".repeat(100_000));
    std::fs::write(
        &path,
        format!(r#"{{"version":0,"name":"deep","neurons":[],"links":[],"unknown":{deep}}}"#),
    )
    .unwrap();
    let engine = env!("CARGO_BIN_EXE_neuron-engine");
    let run = || Command::new(engine).arg("check").arg(&path).output().unwrap();
    let first = run();
    assert_eq!(first.status.code(), Some(1), "the process did not exit cleanly");
    let out = String::from_utf8_lossy(&first.stdout);
    assert!(out.contains("nesting limit of 128 exceeded"), "{out}");
    let second = run();
    assert_eq!(second.status.code(), Some(1));
    assert_eq!(second.stdout, first.stdout, "the same file has the same diagnostic");
}

// -- A scratch directory the files above are written to -------------------

struct Temp {
    dir: PathBuf,
}

fn tempfile() -> Temp {
    let dir = std::env::temp_dir().join(format!(
        "neuron-check-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    Temp { dir }
}

impl Temp {
    /// The scratch directory itself, for files written by name.
    fn path(&self) -> &Path {
        &self.dir
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

static COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// `$schema` is for editors and changes nothing, but it is a string (SPEC 2.1,
/// 2.10): in a network, the error sits at the key; in a neuron file, at the
/// entry's `neuron` key, as the file's other errors do.
#[test]
fn check_refuses_a_schema_that_is_not_a_string_where_it_is() {
    for (fixture, want, line, col) in [
        (
            "descriptive/refuses-a-schema-that-is-not-a-string",
            "$schema must be a string",
            2,
            3,
        ),
        (
            "neuronfile/refuses-a-neuron-file-whose-schema-is-not-a-string",
            "the neuron file 'a.neuron.json': $schema must be a string",
            12,
            7,
        ),
    ] {
        let path = fixture_network(fixture);
        let diags = check::tree(path.to_string_lossy().as_ref());
        let errs: Vec<_> = diags.iter().filter(|d| d.error).collect();
        assert_eq!(errs.len(), 1, "{fixture}: {errs:?}");
        assert_eq!(errs[0].message, want, "{fixture}");
        assert_eq!(errs[0].pos.map(|p| (p.line, p.column)), Some((line, col)), "{fixture}");
    }
}

#[test]
fn check_refusal_an_at_that_is_not_three_numbers() {
    let path = fixture_network("descriptive/refuses-an-at-that-is-not-three-numbers");
    let diags = check::tree(path.to_string_lossy().as_ref());
    let errs = err_lines(&diags);
    assert_eq!(errs.len(), 1, "{}", errs.join("\n"));
    assert!(errs[0].contains("at is three numbers"), "{}", errs[0]);
}

/// `may` (SPEC 2.4, decision 0016): the two fixtures that run check clean, and
/// each refusal's own message.
#[test]
fn check_takes_may_and_refuses_a_bad_one() {
    for fixture in [
        "may/may-changes-nothing",
        "may/a-composed-neuron-declares-what-its-inside-may",
        "may/a-port-may-be-any-of-this-computer",
    ] {
        let path = fixture_network(fixture);
        let diags = check::tree(path.to_string_lossy().as_ref());
        assert!(err_lines(&diags).is_empty(), "{}: {}", fixture, err_lines(&diags).join("\n"));
    }
    for (fixture, want) in [
        ("may/refuses-a-may-with-an-unknown-member", "may has no member 'exec'"),
        (
            "may/refuses-a-may-connect-that-is-not-host-and-port",
            "may.connect: 'api.example.test' is not host:port",
        ),
        (
            "may/refuses-any-port-of-another-host",
            "may.connect: 'api.example.test:*' is not host:port",
        ),
        ("may/refuses-any-port-on-every-address", "may.listen: '0.0.0.0:*' is not host:port"),
        (
            "may/refuses-any-port-over-an-inside-that-names-one",
            "the may of 'diag' does not cover its inside: 'x' may connect 'localhost:5432' (2.7)",
        ),
        ("may/refuses-a-may-on-a-source", "option 'may' is not allowed on a source"),
        (
            "may/refuses-a-composed-neuron-whose-may-does-not-cover-its-inside",
            "the may of 'diag' does not cover its inside: 'x' may connect 'other.example.test:443' (2.7)",
        ),
        (
            "may/refuses-a-composed-neuron-with-no-may-over-an-inside-with-one",
            "the may of 'diag' does not cover its inside: 'e' may read 'data' (2.7)",
        ),
    ] {
        let path = fixture_network(fixture);
        let diags = check::tree(path.to_string_lossy().as_ref());
        let errs = err_lines(&diags);
        assert_eq!(errs.len(), 1, "{}: {}", fixture, errs.join("\n"));
        assert!(errs[0].contains(want), "{}: {}", fixture, errs[0]);
    }
}

/// The fold's finding sits on the composed neuron: at its `may` when it has
/// one, at its `network` key when it has none.
#[test]
fn check_places_the_fold_error_on_the_composed_neuron() {
    for (fixture, line) in [
        ("may/refuses-a-composed-neuron-whose-may-does-not-cover-its-inside", 13),
        ("may/refuses-a-composed-neuron-with-no-may-over-an-inside-with-one", 12),
    ] {
        let path = fixture_network(fixture);
        let diags = check::tree(path.to_string_lossy().as_ref());
        let error = diags.iter().find(|d| d.error).expect("one error");
        assert_eq!(error.pos.map(|p| p.line), Some(line), "{}", fixture);
    }
}

/// A neuron named by its own file (SPEC 2.10, decision 0019): the fixtures
/// that run check clean, and each refusal's own message.
#[test]
fn check_reads_a_neuron_file_and_refuses_what_widens_it() {
    for fixture in [
        "neuronfile/a-neuron-named-by-its-file-is-the-inline-neuron",
        "neuronfile/threshold-stays-on-the-entry-that-names-the-neuron",
        "neuronfile/a-narrowed-timeout-is-the-one-that-fires",
        "neuronfile/an-effect-in-the-neuron-file-makes-the-neuron-an-effect",
        "neuronfile/a-composed-neuron-covers-its-neurons-as-narrowed",
    ] {
        let path = fixture_network(fixture);
        let diags = check::tree(path.to_string_lossy().as_ref());
        assert!(err_lines(&diags).is_empty(), "{}: {}", fixture, err_lines(&diags).join("\n"));
    }
    for (fixture, want) in [
        (
            "neuronfile/refuses-a-timeout-wider-than-the-neurons-own",
            "timeout 200 (over 100) is wider than the neuron's own",
        ),
        (
            "neuronfile/refuses-a-may-wider-than-the-neurons-own",
            "may connect 'other.example.test:443' is wider than the neuron's own",
        ),
        (
            "neuronfile/refuses-an-env-wider-than-the-neurons-own",
            "env 'B_KEY' is wider than the neuron's own",
        ),
        (
            "neuronfile/refuses-a-neuron-file-that-sets-a-threshold",
            "'threshold' is not the neuron's own (2.10)",
        ),
        (
            "neuronfile/refuses-an-entry-that-sets-what-is-the-neurons-own",
            "'effect' is the neuron's own: it is written in the neuron's file (2.10)",
        ),
        (
            "neuronfile/refuses-a-neuron-file-that-is-missing",
            "the neuron file 'a.neuron.json' is missing",
        ),
        (
            "neuronfile/refuses-a-neuron-file-that-is-a-network",
            "has exactly one of run, serve, http and human",
        ),
        (
            "neuronfile/refuses-a-fold-that-misses-what-a-neuron-file-declares",
            "the may of 'diag' does not cover its inside: 'e' may connect 'other.example.test:443' (2.7)",
        ),
    ] {
        let path = fixture_network(fixture);
        let diags = check::tree(path.to_string_lossy().as_ref());
        let errs = err_lines(&diags);
        assert_eq!(errs.len(), 1, "{}: {}", fixture, errs.join("\n"));
        assert!(errs[0].contains(want), "{}: {}", fixture, errs[0]);
    }
}

/// The neuron's file and the entry that names it are each right on their own,
/// before one is laid over the other: what the entry states never hides a bad
/// value in the file (#42), and nothing is put right on the way (#82).
#[test]
fn check_holds_the_neuron_file_and_its_entry_each_to_its_own_rules() {
    let temp = tempfile();
    let diags = |file: &str, entry: &str| {
        std::fs::write(temp.path().join("a.neuron.json"), format!("{{\"version\": 0, {file}}}")).expect("the neuron file");
        let net = temp.path().join("n.json");
        std::fs::write(
            &net,
            format!(
                r#"{{"version": 0, "name": "n", "neurons": [{{"id": "s", "source": true}}, {{"id": "a", "neuron": "a.neuron.json"{entry}}}], "links": [{{"from": "s", "to": "a"}}]}}"#
            ),
        )
        .expect("the network");
        let found = check::tree(net.to_string_lossy().as_ref());
        assert!(
            warn_lines(&found).iter().all(|w| !w.contains("executable ''")),
            "{:?}",
            warn_lines(&found)
        );
        err_lines(&found)
    };
    let run = r#""run": ["/bin/cat"]"#;
    for (file, entry, why) in [
        // Hidden by the entry.
        (
            r#""timeout": "bad""#,
            r#", "timeout": 100"#,
            "the neuron file 'a.neuron.json': timeout is",
        ),
        (
            r#""timeout": 0"#,
            r#", "timeout": 100"#,
            "the neuron file 'a.neuron.json': timeout is",
        ),
        (
            r#""description": 5"#,
            r#", "description": "mine""#,
            "the neuron file 'a.neuron.json': description",
        ),
        (
            r#""maxInflight": "two""#,
            r#", "maxInflight": 1"#,
            "the neuron file 'a.neuron.json': maxInflight is",
        ),
        (
            r#""env": ["A", "B", "B"]"#,
            r#", "env": ["A"]"#,
            "the neuron file 'a.neuron.json': env names 'B' twice",
        ),
        (
            r#""may": {"reed": []}"#,
            r#", "may": {}"#,
            "the neuron file 'a.neuron.json': may has no member 'reed'",
        ),
        (
            r#""retry": {"times": 2, "typo": 1}"#,
            r#", "retry": {"times": 1}"#,
            "the neuron file 'a.neuron.json': retry is",
        ),
        // Not hidden, and still the file's.
        (r#""timeout": "bad""#, "", "the neuron file 'a.neuron.json': timeout is"),
        (r#""cwd": 5"#, "", "the neuron file 'a.neuron.json': cwd is a path"),
        // The entry's own.
        (r#""retry": {"times": 2}"#, r#", "retry": {}"#, "neurons[1] (a): retry is"),
        (r#""retry": {"times": 2}"#, r#", "retry": {"typo": 1}"#, "neurons[1] (a): retry is"),
        (
            r#""retry": {"times": 2}"#,
            r#", "retry": {"times": 1, "typo": 1}"#,
            "neurons[1] (a): retry is",
        ),
        (r#""retry": {"times": 2}"#, r#", "retry": 1"#, "neurons[1] (a): retry is"),
        (r#""timeout": 100"#, r#", "timeout": "bad""#, "neurons[1] (a): timeout is"),
    ] {
        let found = diags(&format!("{run}, {file}"), entry);
        assert!(found.len() == 1 && found[0].contains(why), "{file} with {entry}: {found:?}");
    }
    for (file, entry) in [
        (
            r#""timeout": 100, "retry": {"times": 2, "wait": 5}"#,
            r#", "timeout": 50, "retry": {"times": 1}"#,
        ),
        (
            r#""cwd": ".", "env": ["A", "B"], "may": {"read": ["x"]}"#,
            r#", "env": [], "may": {}, "threshold": 2, "within": 9"#,
        ),
        (
            r#""$schema": "x", "description": "its own", "each": true"#,
            r#", "args": ["-u"], "at": [0, 0, 1], "maxHops": 3"#,
        ),
    ] {
        let found = diags(&format!("{run}, {file}"), entry);
        assert!(found.is_empty(), "{file} with {entry}: {found:?}");
    }
}

/// A neuron refused for its file or its entry still has the cost and the hop
/// limit its entry states: one mistake is one finding.
#[test]
fn check_says_nothing_false_of_a_neuron_it_refused() {
    let temp = tempfile();
    let net = temp.path().join("n.json");
    for (file, entry, why) in [
        (r#""timeout": "bad""#, "", "timeout is"),
        (r#""retry": {"times": 2}"#, r#", "retry": {}"#, "retry is"),
        (r#""timeout": 100"#, r#", "timeout": 200"#, "timeout 200 (over 100)"),
    ] {
        std::fs::write(
            temp.path().join("a.neuron.json"),
            format!(r#"{{"version": 0, "run": ["/bin/cat"], {file}}}"#),
        )
        .expect("the neuron file");
        std::fs::write(
            &net,
            format!(
                r#"{{"version": 0, "name": "n", "budget": {{"u": 5}}, "neurons": [{{"id": "s", "source": true}},
                {{"id": "a", "neuron": "a.neuron.json", "cost": {{"u": 1}}, "maxHops": 2{entry}}}],
                "links": [{{"from": "s", "to": "a"}}, {{"from": "a", "to": "a"}}]}}"#
            ),
        )
        .expect("the network");
        let found = err_lines(&check::tree(net.to_string_lossy().as_ref()));
        assert!(found.len() == 1 && found[0].contains(why), "{file} with {entry}: {found:?}");
    }
}

/// An entry with an id that is not one is said once, as an inline neuron's.
#[test]
fn check_says_a_bad_id_on_an_entry_as_it_says_one_inline() {
    let temp = tempfile();
    std::fs::write(temp.path().join("a.neuron.json"), r#"{"version": 0, "run": ["/bin/cat"]}"#).expect("the neuron file");
    let net = temp.path().join("n.json");
    let mut said = Vec::new();
    for neuron in [r#""neuron": "a.neuron.json""#, r#""run": ["/bin/cat"]"#] {
        std::fs::write(
            &net,
            format!(
                r#"{{"version": 0, "name": "n", "neurons": [{{"id": "s", "source": true}}, {{"id": "1a", {neuron}}}],
                "links": [{{"from": "s", "to": "1a"}}]}}"#
            ),
        )
        .expect("the network");
        said.push(err_lines(&check::tree(net.to_string_lossy().as_ref())).len());
    }
    assert_eq!(said, [2, 2]);
}

#[test]
fn check_takes_at_on_every_neuron() {
    let path = fixture_network("descriptive/at-changes-nothing");
    let diags = check::tree(path.to_string_lossy().as_ref());
    assert!(err_lines(&diags).is_empty(), "{}", err_lines(&diags).join("\n"));
}

/// The refusals of a bad `ground` (decision 0012 item 5): one fixture per
/// refusal, the message the rule's own.
#[test]
fn check_refusals_of_the_ground() {
    for (fixture, want) in [
        ("ground/refuses-a-ground-that-is-not-an-object", "ground is not an object"),
        ("ground/refuses-an-unknown-field-in-ground", "ground: unknown field 'salt'"),
        ("ground/refuses-a-deposit-without-on", "ground: the deposit needs 'on'"),
        ("ground/refuses-a-deposit-without-add", "ground: the deposit needs 'add'"),
        (
            "ground/refuses-a-deposit-by-that-names-an-unknown-neuron",
            "ground: deposit.by names 'ghost', which is not a neuron of the file",
        ),
        ("ground/refuses-a-negative-base", "ground: base is at least 0"),
        ("ground/refuses-a-negative-evaporate", "ground: evaporate is at least 0"),
        ("ground/refuses-a-power-of-zero", "ground: power is a number above 0"),
        ("ground/refuses-a-negative-seed", "ground: seed is an integer at least 0"),
        (
            "ground/refuses-a-seed-that-is-not-an-integer",
            "ground: seed is an integer at least 0",
        ),
    ] {
        let path = fixture_network(fixture);
        let diags = check::tree(path.to_string_lossy().as_ref());
        let errs = err_lines(&diags);
        assert!(errs.iter().any(|e| e.contains(want)), "{}: {}", fixture, errs.join("\n"));
    }
}

/// A ground in a composed file is refused (4.5): the error is the inner
/// file's, under its own name; the outer file checks clean.
#[test]
fn check_refusal_a_ground_inside_a_composed_file() {
    let path = fixture_network("ground/refuses-a-ground-inside-a-composed-file");
    let diags = check::tree(path.to_string_lossy().as_ref());
    let errs = err_lines(&diags);
    assert!(
        errs.iter().any(|e| e.contains("a composed file declares a ground (4.5)")),
        "{}",
        errs.join("\n")
    );
    let inner: Vec<&rust_engine::net::Diag> = diags.iter().filter(|d| d.error && d.message.contains("composed file")).collect();
    assert!(inner
        .iter()
        .all(|d| d.file.as_deref().unwrap_or("").ends_with("inner.network.json")));
}

/// A valid ground checks clean with warnings only (the stand-in executables
/// of the fixture's own two run neurons), and nothing is refused.
#[test]
fn check_takes_a_valid_ground() {
    for fixture in [
        "ground/deposit-writes-one-place",
        "ground/select-draw-follows-the-seed",
        "ground/no-ground-old-rule",
    ] {
        let path = fixture_network(fixture);
        let diags = check::tree(path.to_string_lossy().as_ref());
        assert!(err_lines(&diags).is_empty(), "{}: {}", fixture, err_lines(&diags).join("\n"));
    }
}

#[test]
fn check_takes_each_and_refuses_it_where_it_is_not_an_option() {
    // `each` (SPEC 2.4, decision 0022): `true` on run, serve, http and
    // network neurons, and in the file of a run, serve or http neuron.
    for fixture in [
        "each/an-array-of-three-is-three-forwards",
        "each/a-level-1-reply-that-names-to-sends-every-item-there",
        "each/a-composed-neuron-with-each",
        "each/each-inside-a-composed-neuron-and-the-first-exit-reply",
        "each/each-in-the-neurons-own-file",
        "each/a-stale-effect-answer-forwards-none-of-its-items",
    ] {
        let path = fixture_network(fixture);
        let diags = check::tree(path.to_string_lossy().as_ref());
        assert!(err_lines(&diags).is_empty(), "{}: {}", fixture, err_lines(&diags).join("\n"));
    }
    for (fixture, want) in [
        ("each/refuses-each-on-a-human-neuron", "option 'each' is not allowed here"),
        ("each/refuses-each-on-a-source", "each"),
        ("each/refuses-an-each-that-is-not-true", "each is true"),
        (
            "each/refuses-each-on-an-entry-that-names-a-neurons-file",
            "'each' is the neuron's own: it is written in the neuron's file (2.10)",
        ),
        (
            "each/refuses-each-in-the-file-of-a-human-neuron",
            "'each' is not the neuron's own (2.10)",
        ),
    ] {
        let path = fixture_network(fixture);
        let diags = check::tree(path.to_string_lossy().as_ref());
        let errs = err_lines(&diags);
        assert_eq!(errs.len(), 1, "{}: {}", fixture, errs.join("\n"));
        assert!(errs[0].contains(want), "{}: {}", fixture, errs[0]);
    }
}

/// `gather` (2.4, 5.5, decision 0031): `true` on run, serve and http
/// neurons; each refusal fires on its own rule, and on that rule alone.
#[test]
fn check_takes_gather_and_refuses_it_where_it_is_not_an_option() {
    for fixture in [
        "gather/every-return-is-one-call",
        "gather/level1-gets-the-envelope-with-from",
        "gather/the-items-of-one-each-answer-are-one-gather",
        "gather/gather-stays-on-the-entry-that-names-the-neuron",
    ] {
        let path = fixture_network(fixture);
        let diags = check::tree(path.to_string_lossy().as_ref());
        assert!(err_lines(&diags).is_empty(), "{}: {}", fixture, err_lines(&diags).join("\n"));
    }
    for (fixture, want) in [
        ("gather/refuses-a-gather-that-is-not-true", "gather is true"),
        ("gather/refuses-gather-on-a-source", "option 'gather' is not allowed on a source"),
        (
            "gather/refuses-gather-with-a-threshold",
            "gather and a threshold above 1 do not go together",
        ),
        ("gather/refuses-gather-in-a-file-of-0-12", "gather needs version \"0.13\" or later"),
        ("gather/refuses-gather-on-a-human-neuron", "option 'gather' is not allowed here"),
        ("gather/refuses-gather-on-a-network-neuron", "option 'gather' is not allowed here"),
        (
            "gather/refuses-gather-in-a-neurons-own-file",
            "'gather' is not the neuron's own (2.10)",
        ),
    ] {
        let path = fixture_network(fixture);
        let diags = check::tree(path.to_string_lossy().as_ref());
        let errs = err_lines(&diags);
        assert_eq!(errs.len(), 1, "{}: {}", fixture, errs.join("\n"));
        assert!(errs[0].contains(want), "{}: {}", fixture, errs[0]);
    }
}

/// `count` and `group` (2.11, decision 0031): each refusal fires on its own
/// rule, and on that rule alone; a counted entry's warning is said once.
#[test]
fn check_takes_count_and_refuses_each_misuse_on_its_own_rule() {
    for fixture in [
        "count/a-counted-entry-is-its-copies",
        "count/a-group-link-back-is-gathered",
        "count/count-on-the-entry-that-names-the-neuron",
        "count/a-reply-may-name-one-copy",
    ] {
        let path = fixture_network(fixture);
        let diags = check::tree(path.to_string_lossy().as_ref());
        assert!(err_lines(&diags).is_empty(), "{}: {}", fixture, err_lines(&diags).join("\n"));
    }
    for (fixture, want) in [
        ("count/refuses-a-count-of-zero", "count is an integer from 1 to 100000"),
        ("count/refuses-a-count-above-100000", "count is an integer from 1 to 100000"),
        ("count/refuses-count-on-a-source", "option 'count' is not allowed on a source"),
        ("count/refuses-count-on-a-human-neuron", "option 'count' is not allowed here"),
        ("count/refuses-count-on-a-network-neuron", "option 'count' is not allowed here"),
        (
            "count/refuses-count-in-a-neurons-own-file",
            "'count' is not the neuron's own (2.10)",
        ),
        (
            "count/refuses-a-link-to-a-counted-entry-without-group",
            "its links say \"group\": true",
        ),
        (
            "count/refuses-group-on-a-link-with-no-counted-end",
            "group is for a link with a counted end",
        ),
        (
            "count/refuses-a-pair-of-counted-entries-of-different-counts",
            "pairs copy i with copy i: 'd' has 3 copies, 'e' has 2",
        ),
        (
            "count/refuses-a-paired-group-link-from-an-entry-to-itself",
            "a group link from 'd' to itself pairs each copy with itself only",
        ),
        (
            "count/refuses-a-link-between-two-counted-entries-without-group",
            "'d' is counted (3 copies): its links say \"group\": true",
        ),
        ("count/refuses-a-group-that-is-not-true", "'group' is true"),
        ("count/refuses-an-id-that-is-also-a-copy", "is also a copy of the counted entry 'd'"),
        ("count/refuses-a-copy-id-over-64-characters", "is not an id (at most 64 characters)"),
        (
            "count/refuses-a-deposit-by-that-names-a-counted-entry",
            "ground.deposit.by names 'd', a counted entry",
        ),
        (
            "count/refuses-more-than-100000-counted-neurons-in-one-file",
            "declare 120000 neurons; at most 100000",
        ),
    ] {
        let path = fixture_network(fixture);
        let diags = check::tree(path.to_string_lossy().as_ref());
        let errs = err_lines(&diags);
        assert_eq!(errs.len(), 1, "{}: {}", fixture, errs.join("\n"));
        assert!(errs[0].contains(want), "{}: {}", fixture, errs[0]);
    }
    // Both new fields of 0.14, each refused on its own line.
    let path = fixture_network("count/refuses-count-in-a-file-of-0-13");
    let errs = err_lines(&check::tree(path.to_string_lossy().as_ref()));
    assert_eq!(errs.len(), 2, "{}", errs.join("\n"));
    assert!(errs[0].contains("count needs version \"0.14\""), "{}", errs[0]);
    assert!(errs[1].contains("group needs version \"0.14\""), "{}", errs[1]);
}

/// A refused `count` or `group` is one error whatever the link around it
/// says (2.11): the entry stays counted and the link a group link to the
/// rules that follow.
#[test]
fn check_says_a_refused_count_or_group_once() {
    let one = |name: &str, neurons: &str, link: &str, files: &[(&str, &str)], want: &str| {
        let dir = std::env::temp_dir().join(format!("count-once-{}-{}", name, std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (f, text) in files {
            std::fs::write(dir.join(f), text).unwrap();
        }
        let file = dir.join("network.json");
        std::fs::write(
            &file,
            format!(
                r#"{{"version": 0, "name": "once", "description": "one error",
  "neurons": [{{"id": "s", "source": true}}, {{"id": "w", "run": ["true"]}}, {neurons}],
  "links": [{{"from": "s", "to": "w"}}, {link}]}}"#
            ),
        )
        .unwrap();
        let errs = err_lines(&check::tree(file.to_string_lossy().as_ref()));
        assert_eq!(errs.len(), 1, "{name}: {}", errs.join("\n"));
        assert!(errs[0].contains(want), "{name}: {}", errs[0]);
        std::fs::remove_dir_all(&dir).ok();
    };
    let a = r#"{"id": "a", "run": ["true"]}"#;
    one(
        "group-false",
        a,
        r#"{"from": "w", "to": "a", "group": false}"#,
        &[],
        "'group' is true",
    );
    let human = r#"{"id": "e", "human": true, "count": 3}"#;
    one(
        "human-plain",
        human,
        r#"{"from": "w", "to": "e"}"#,
        &[],
        "option 'count' is not allowed here",
    );
    one(
        "human-group",
        human,
        r#"{"from": "w", "to": "e", "group": true}"#,
        &[],
        "option 'count' is not allowed here",
    );
    let zero = r#"{"id": "e", "human": true, "count": 0}"#;
    one(
        "human-zero",
        zero,
        r#"{"from": "w", "to": "e"}"#,
        &[],
        "option 'count' is not allowed here",
    );
    let file = r#"{"id": "e", "neuron": "h.neuron.json", "count": 3}"#;
    let h = [("h.neuron.json", r#"{"version": 0, "human": true}"#)];
    one(
        "human-file-group",
        file,
        r#"{"from": "w", "to": "e", "group": true}"#,
        &h,
        "not allowed here",
    );
    one("human-file-plain", file, r#"{"from": "w", "to": "e"}"#, &h, "not allowed here");
    let bad_id = r#"{"id": "a", "run": ["true"]}, {"id": "9 x", "run": ["true"], "count": 3}"#;
    one("bad-id", bad_id, r#"{"from": "w", "to": "a"}"#, &[], "id is missing or not an id");
}

/// A composed file's `exit` names one neuron, never a counted entry (2.11).
#[test]
fn check_refuses_an_exit_that_names_a_counted_entry() {
    let text = r#"{"version": 0, "name": "inner", "description": "an exit that is counted",
  "neurons": [{"id": "a", "run": ["true"]}, {"id": "d", "run": ["true"], "count": 2}],
  "links": [{"from": "a", "to": "d", "group": true}],
  "entry": "a", "exit": "d"}"#;
    let mut diags = Vec::new();
    rust_engine::net::check_text(text, None, true, &mut diags);
    let errs: Vec<&str> = diags.iter().filter(|d| d.error).map(|d| d.message.as_str()).collect();
    assert_eq!(errs, ["exit names 'd', a counted entry: it names one neuron (2.11)"]);
}

/// A counted entry's warning is said once, with its count (2.11): a thousand
/// http copies are one warning, not a thousand.
#[test]
fn check_says_a_counted_entrys_warning_once() {
    let dir = std::env::temp_dir().join(format!("count-warn-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("network.json");
    std::fs::write(
        &file,
        r#"{"version": 0, "name": "many", "description": "a thousand http copies",
  "neurons": [
    {"id": "s", "source": true},
    {"id": "d", "http": "http://127.0.0.1:9/d/{i}", "count": 1000}
  ],
  "links": [{"from": "s", "to": "d", "group": true}]}
"#,
    )
    .unwrap();
    let diags = check::tree(file.to_string_lossy().as_ref());
    let warns: Vec<&str> = diags.iter().filter(|d| !d.error).map(|d| d.message.as_str()).collect();
    assert_eq!(warns.len(), 1, "{warns:?}");
    assert!(warns[0].contains("http://127.0.0.1:9/d/{i}"), "{}", warns[0]);
    assert!(warns[0].ends_with("(for each of its 1000 copies)"), "{}", warns[0]);
    // `{i}` in a counted entry's executable is looked for as its first copy's.
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    let tool = dir.join("bin/tool-0");
    std::fs::write(&tool, "#!/bin/sh\necho 1\n").unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::fs::write(
        &file,
        r#"{"version": 0, "name": "tools", "description": "a tool per copy",
  "neurons": [{"id": "s", "source": true}, {"id": "d", "run": ["./bin/tool-{i}"], "count": 1}],
  "links": [{"from": "s", "to": "d", "group": true}]}
"#,
    )
    .unwrap();
    let diags = check::tree(file.to_string_lossy().as_ref());
    assert!(diags.is_empty(), "{:?}", diags.iter().map(|d| &d.message).collect::<Vec<_>>());
    assert!(err_lines(&diags).is_empty());
    std::fs::remove_dir_all(&dir).ok();
}

/// `share` (2.10, decision 0030 step 3): each refusal fires on its own rule,
/// once, and on that rule alone; the fixtures that run pass.
#[test]
fn check_takes_share_and_refuses_each_misuse_on_its_own_rule() {
    for fixture in [
        "share/two-entries-are-one-process-each-with-its-own-as",
        "share/args-ride-on-each-entrys-lines",
        "share/a-counted-entry-on-a-shared-file",
        "share/a-replys-to-is-checked-against-the-entry-the-call-was-for",
        "share/cancelling-one-entrys-call-leaves-the-others-alone",
        "share/two-instances-of-one-composed-file-are-two-processes",
        "share/without-share-each-entry-is-its-own-process",
    ] {
        let path = fixture_network(fixture);
        let diags = check::tree(path.to_string_lossy().as_ref());
        assert!(err_lines(&diags).is_empty(), "{}: {}", fixture, err_lines(&diags).join("\n"));
    }
    for (fixture, want) in [
        ("share/refuses-share-inline", "'share' is written in a serve neuron's own file"),
        (
            "share/refuses-share-on-the-entry",
            "'share' is the neuron's own: it is written in the neuron's file",
        ),
        (
            "share/refuses-share-on-a-run-file",
            "'share' is for a serve neuron, and this one's kind is run",
        ),
        (
            "share/refuses-share-on-an-http-file",
            "'share' is for a serve neuron, and this one's kind is http",
        ),
        (
            "share/refuses-share-in-a-file-of-0-14",
            "share needs version \"0.15\" or later; the file says \"0.14\"",
        ),
        (
            "share/refuses-entries-of-one-process-that-differ-in-timeout",
            "neurons[2] (b): shares one process with 'a', and the two differ in timeout",
        ),
        (
            "share/refuses-entries-of-one-process-that-differ-in-env",
            "and the two differ in env",
        ),
        (
            "share/refuses-a-counted-shared-command-with-i",
            "a {i} in the file's command would make them many",
        ),
        (
            "share/refuses-entries-of-one-process-that-differ-in-may",
            "neurons[2] (b): shares one process with 'a', and the two differ in may",
        ),
    ] {
        let path = fixture_network(fixture);
        let errs = err_lines(&check::tree(path.to_string_lossy().as_ref()));
        assert_eq!(errs.len(), 1, "{}: {}", fixture, errs.join("\n"));
        assert!(errs[0].contains(want), "{}: {}", fixture, errs[0]);
    }
}

/// A `share` that is wrong in kind or value is one error, not that and the
/// version's too; a right one in a file of 0.14 is the version's alone. The
/// PATH warning of a shared process is said once, naming the other entries.
#[test]
fn check_says_a_share_refusal_once_and_a_shared_warning_once() {
    let dir = std::env::temp_dir().join(format!("share-once-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let errs_of = |file: &str| {
        std::fs::write(dir.join("w.neuron.json"), file).unwrap();
        std::fs::write(
            dir.join("network.json"),
            r#"{"version": 0, "name": "n", "description": "d", "neurons": [{"id": "s", "source": true}, {"id": "a", "neuron": "w.neuron.json"}, {"id": "b", "neuron": "w.neuron.json"}], "links": []}"#,
        )
        .unwrap();
        check::tree(dir.join("network.json").to_string_lossy().as_ref())
    };
    let diags = errs_of(r#"{"version": "0.14", "run": ["neuron-w"], "share": true}"#);
    let errs = err_lines(&diags);
    assert_eq!(errs.len(), 2, "one for each entry that names the file: {errs:?}");
    assert!(
        errs.iter().all(|e| e.contains("kind is run") && !e.contains("needs version")),
        "{errs:?}"
    );
    let errs = err_lines(&errs_of(r#"{"version": "0.14", "serve": ["neuron-w"], "share": false}"#));
    assert_eq!(errs.len(), 2, "{errs:?}");
    assert!(
        errs.iter()
            .all(|e| e.contains("share must be true") && !e.contains("needs version")),
        "{errs:?}"
    );
    let diags = errs_of(r#"{"version": "0.14", "serve": ["neuron-w"], "share": true}"#);
    let errs = err_lines(&diags);
    assert_eq!(errs.len(), 2, "{errs:?}");
    assert!(errs.iter().all(|e| e.contains("share needs version \"0.15\"")), "{errs:?}");
    let diags = errs_of(r#"{"version": "0.15", "serve": ["neuron-w"], "share": true}"#);
    assert!(err_lines(&diags).is_empty());
    let warns = warn_lines(&diags);
    assert_eq!(warns.len(), 1, "{warns:?}");
    assert!(
        warns[0].contains("of 'a' is not findable on PATH (also the program of 'b')"),
        "{}",
        warns[0]
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// Entries that disagree in `env`, and copies whose shared command has `{i}`,
/// are refused once each (2.10, 2.11).
#[test]
fn check_refuses_a_shared_process_that_env_or_a_copy_number_would_split() {
    let dir = std::env::temp_dir().join(format!("share-check-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("w.neuron.json"),
        r#"{"version": 0, "serve": ["neuron-w"], "env": ["A", "B"], "share": true}"#,
    )
    .unwrap();
    std::fs::write(
        dir.join("i.neuron.json"),
        r#"{"version": 0, "serve": ["neuron-w", "{i}"], "share": true}"#,
    )
    .unwrap();
    let check_text = |neurons: &str| {
        let file = dir.join("network.json");
        let text = format!(
            r#"{{"version": 0, "name": "n", "description": "d", "neurons": [{{"id": "s", "source": true}}, {}], "links": []}}"#,
            neurons
        );
        std::fs::write(&file, text).unwrap();
        err_lines(&check::tree(file.to_string_lossy().as_ref()))
    };
    let errs = check_text(r#"{"id": "a", "neuron": "w.neuron.json", "env": ["A"]}, {"id": "b", "neuron": "w.neuron.json"}"#);
    assert_eq!(errs.len(), 1, "{errs:?}");
    assert!(
        errs[0].contains("shares one process with 'a', and the two differ in env"),
        "{}",
        errs[0]
    );
    let errs = check_text(r#"{"id": "a", "neuron": "w.neuron.json", "env": ["B", "A"]}, {"id": "b", "neuron": "w.neuron.json"}"#);
    assert!(errs.is_empty(), "the same names in another order agree: {errs:?}");
    let errs = check_text(r#"{"id": "d", "neuron": "i.neuron.json", "count": 2}"#);
    assert_eq!(errs.len(), 1, "{errs:?}");
    assert!(errs[0].contains("a {i} in the file's command would make them many"), "{}", errs[0]);
    std::fs::remove_dir_all(&dir).ok();
}

/// `silence` and how long a call may run (2.4, 2.10, decision 0042): each
/// refusal fires on its own rule, and on that rule alone.
#[test]
fn check_refusals_of_silence_each_on_its_own_rule() {
    for (fixture, message) in [
        (
            "refuses-a-long-timeout-without-silence",
            "at most 3600000 (an hour) on a serve neuron without silence, and 604800000 (a week) with it",
        ),
        (
            "refuses-a-timeout-over-a-week",
            "at most 604800000 (a week) on a serve neuron with silence",
        ),
        ("refuses-a-run-timeout-over-a-day", "at most 86400000 (a day)"),
        ("refuses-a-silence-of-zero", "silence is an integer ms from 1 to 3600000 (an hour)"),
        (
            "refuses-a-silence-over-an-hour",
            "silence is an integer ms from 1 to 3600000 (an hour)",
        ),
        ("refuses-silence-on-a-run-neuron", "option 'silence' is not allowed here"),
        (
            "refuses-silence-in-a-file-of-0-15",
            "silence needs version \"0.16\" or later; the file says \"0.15\"",
        ),
        (
            "refuses-a-silence-wider-than-the-neurons-own",
            "silence 400 (over 300) is wider than the neuron's own",
        ),
        (
            "refuses-a-silence-the-neurons-file-does-not-have",
            "silence 300 (the file has no silence) is wider than the neuron's own",
        ),
        (
            "refuses-entries-of-one-process-that-differ-in-silence",
            "and the two differ in silence",
        ),
    ] {
        let path = fixture_network(&format!("silence/{fixture}"));
        let errs = err_lines(&check::tree(path.to_string_lossy().as_ref()));
        assert_eq!(errs.len(), 1, "{fixture}: {}", errs.join("\n"));
        assert!(errs[0].contains(message), "{fixture}: {}", errs[0]);
    }
}

/// `claims` (2.4, decision 0047): each refusal fires on its own rule alone.
#[test]
fn check_refusals_of_claims_each_on_its_own_rule() {
    for (fixture, message) in [
        ("refuses-a-claims-of-false", "claims is true or left out"),
        ("refuses-claims-without-a-cost", "claims needs a cost"),
        ("refuses-claims-on-an-http-neuron", "option 'claims' is not allowed here"),
        ("refuses-claims-in-a-file-of-0-16", "claims needs version \"0.17\" or later"),
        ("refuses-claims-in-a-neurons-own-file", "'claims' is not the neuron's own"),
    ] {
        let path = fixture_network(&format!("claims/{fixture}"));
        let errs = err_lines(&check::tree(path.to_string_lossy().as_ref()));
        assert_eq!(errs.len(), 1, "{fixture}: {}", errs.join("\n"));
        assert!(errs[0].contains(message), "{fixture}: {}", errs[0]);
    }
}

/// An entry may give a longer call the time its file's `silence` allows, and a
/// composed neuron may take a week.
#[test]
fn check_takes_a_long_call_where_the_file_has_a_silence() {
    let dir = std::env::temp_dir().join(format!("silence-check-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let check_with = |silence: &str| {
        std::fs::write(
            dir.join("w.neuron.json"),
            format!(r#"{{"version": "0.16", "serve": ["neuron-w"], "timeout": 604800000{silence}}}"#),
        )
        .unwrap();
        std::fs::write(
            dir.join("network.json"),
            r#"{"version": "0.16", "name": "n", "description": "d", "neurons": [{"id": "s", "source": true}, {"id": "a", "neuron": "w.neuron.json", "timeout": 7200000}], "links": []}"#,
        )
        .unwrap();
        err_lines(&check::tree(dir.join("network.json").to_string_lossy().as_ref()))
    };
    let errs = check_with(r#", "silence": 30000"#);
    assert!(errs.is_empty(), "{errs:?}");
    let errs = check_with("");
    assert!(
        errs.iter().any(|e| e.contains("an hour) on a serve neuron without silence")),
        "{errs:?}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// `retry` (2.4, 2.10): each refusal fires on its own rule, and on that rule
/// alone.
#[test]
fn check_refusals_of_retry_each_on_its_own_rule() {
    for (fixture, message) in [
        ("retry/refuses-retry-on-a-human-neuron", "option 'retry' is not allowed here"),
        ("retry/refuses-retry-on-a-source", "option 'retry' is not allowed on a source"),
        (
            "retry/refuses-a-retry-of-zero-times",
            "retry is an object of times (an integer at least 1)",
        ),
        (
            "retry/refuses-a-retry-without-times",
            "retry is an object of times (an integer at least 1)",
        ),
        (
            "retry/refuses-a-retry-with-a-member-it-does-not-have",
            "retry is an object of times",
        ),
        ("retry/refuses-a-retry-that-is-not-an-object", "retry is an object of times"),
        (
            "retry/refuses-retry-times-wider-than-the-neurons-own",
            "retry times 3 (over 2) is wider than the neuron's own",
        ),
        (
            "retry/refuses-retry-on-an-entry-whose-neurons-file-has-none",
            "retry times 1 (the file has no retry) is wider than the neuron's own",
        ),
        (
            "retry/refuses-a-wait-on-an-entry-that-names-a-neurons-file",
            "the wait of 'retry' is the neuron's own",
        ),
        (
            "retry/refuses-retry-in-the-file-of-a-human-neuron",
            "'retry' is not the neuron's own (2.10)",
        ),
    ] {
        let path = fixture_network(fixture);
        let diags = check::tree(path.to_string_lossy().as_ref());
        let errs = err_lines(&diags);
        assert_eq!(errs.len(), 1, "{fixture}: {}", errs.join("\n"));
        assert!(errs[0].contains(message), "{fixture}: {}", errs[0]);
    }
}

/// Decision 0029: each version refusal names what it refuses, where it is.
#[test]
fn check_refuses_a_version_or_a_field_beyond_it_where_it_is() {
    for (fixture, want, line, col) in [
        (
            "version/refuses-a-field-newer-than-the-files-minor",
            "links[1]: label needs version \"0.12\" or later; the file says \"0.11\"",
            31,
            7,
        ),
        (
            "version/refuses-a-retry-in-a-file-of-0-10",
            "neurons[1]: retry needs version \"0.11\" or later; the file says \"0.10\"",
            15,
            7,
        ),
        (
            "version/refuses-a-minor-the-engine-does-not-read",
            "this engine reads up to version \"1.1\"; the file says \"1.2\"",
            2,
            3,
        ),
        (
            "version/refuses-a-minor-with-a-leading-zero",
            "version \"0.01\" is not \"1.N\", or \"0.N\" from before 1.0",
            2,
            3,
        ),
        (
            "version/refuses-a-0-minor-after-1-0",
            "there is no version \"0.18\": the last before 1.0 is \"0.17\"",
            2,
            3,
        ),
        (
            "version/refuses-a-version-of-1",
            "version must be 0 or a string: \"1.N\", or \"0.N\" from before 1.0",
            2,
            3,
        ),
        (
            "neuronfile/refuses-a-neuron-file-older-than-the-neuron-file",
            "the neuron file 'a.neuron.json': a neuron file needs version \"0.6\" or later; the file says \"0.5\"",
            12,
            7,
        ),
    ] {
        let path = fixture_network(fixture);
        let diags = check::tree(path.to_string_lossy().as_ref());
        let errs: Vec<_> = diags.iter().filter(|d| d.error).collect();
        assert_eq!(errs.len(), 1, "{fixture}: {errs:?}");
        assert_eq!(errs[0].message, want, "{fixture}");
        assert_eq!(errs[0].pos.map(|p| (p.line, p.column)), Some((line, col)), "{fixture}");
    }
}
