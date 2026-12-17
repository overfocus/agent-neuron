//! `neuron-engine --version`: one line, the crate version and the commit the
//! binary was built from (`build.rs`).

use std::path::Path;
use std::process::Command;

#[test]
fn version_names_the_commit_the_binary_was_built_from() {
    let out = Command::new(env!("CARGO_BIN_EXE_neuron-engine")).arg("--version").output().unwrap();
    assert!(out.status.success());
    assert!(out.stderr.is_empty());
    let line = String::from_utf8(out.stdout).unwrap();
    let words: Vec<&str> = line.trim_end_matches('\n').split(' ').collect();
    assert_eq!(words.len(), 3, "{line}");
    assert_eq!(words[0], "neuron-engine");
    assert_eq!(words[1], env!("CARGO_PKG_VERSION"));

    // In a checkout the commit is HEAD, `-dirty` when the engine's sources
    // are changed; outside one it is `unknown`.
    let head = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")))
        .output();
    match head {
        Ok(head) if head.status.success() => {
            let head = String::from_utf8(head.stdout).unwrap();
            assert_eq!(words[2].trim_end_matches("-dirty"), head.trim());
        }
        _ => assert_eq!(words[2], "unknown"),
    }
}

/// Decision 0029: `--version --contract` is one JSON object naming the
/// contract the binary embeds, and its digests are of the files as they are
/// in this checkout.
#[test]
fn version_contract_names_the_contract_the_binary_embeds() {
    let out = Command::new(env!("CARGO_BIN_EXE_neuron-engine"))
        .args(["--version", "--contract"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    let v = rust_engine::json::parse(text.trim_end()).expect("one JSON object");
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).map(str::to_string);
    assert_eq!(s("engine").as_deref(), Some("neuron-engine"));
    assert_eq!(s("version").as_deref(), Some(env!("CARGO_PKG_VERSION")));
    assert_eq!(s("format"), Some(format!("0.{}", rust_engine::format::HIGHEST)));
    for k in ["trace", "level1"] {
        assert_eq!(v.get(k).and_then(|x| x.as_i64()), Some(1), "{k}");
    }
    // The highest wire version the engine speaks; it still drives and serves 1.
    assert_eq!(v.get("wire").and_then(|x| x.as_i64()), Some(2), "wire");
    assert_eq!(s("contract"), Some(rust_engine::contract::digest()));
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let files = v.get("files").expect("files");
    for (path, _) in rust_engine::contract::FILES {
        let bytes = std::fs::read(root.join(path)).unwrap();
        let hex: String = rust_engine::contract::sha256(&bytes).iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(
            files.get(path).and_then(|x| x.as_str()),
            Some(format!("sha256:{hex}").as_str()),
            "{path}"
        );
    }
}
