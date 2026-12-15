//! Decision 0023: the Rust engine is the only engine. What the TypeScript and
//! Python engines were made of was deleted with them, and stays out of the
//! repository: a build committed to it (the `dist/` of a TypeScript build, by
//! a merge on the day of the decision) reads as an engine someone supports.

use std::path::Path;
use std::process::Command;

#[test]
fn the_deleted_engines_stay_deleted() {
    let deleted = [
        "dist",
        "src",
        "test",
        "py",
        "tsconfig.json",
        "tsconfig.build.json",
        "vitest.config.ts",
        "package-lock.json",
    ];
    // What git tracks: a checkout may keep ignored leftovers of its own (a
    // `py/__pycache__`), which nobody else sees. Outside a checkout there is
    // nothing to ask.
    let tracked = Command::new("git")
        .arg("ls-files")
        .arg("--")
        .args(deleted)
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join(".."))
        .output();
    let Ok(out) = tracked else { return };
    if !out.status.success() {
        return;
    }
    let back = String::from_utf8_lossy(&out.stdout);
    assert!(back.trim().is_empty(), "decision 0023 deleted these, and they are back:\n{back}");
}
