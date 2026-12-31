//! `examples/memory`: two confined runs on this build's engine, the second one knowing what a person let the first remember.
#![cfg(any(target_os = "macos", target_os = "linux"))]
use std::process::Command;

#[test]
fn the_memory_example_remembers_only_after_a_yes_and_only_where_it_may() {
    let Ok(out) = Command::new("node")
        .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/.."))
        .env("NEURON_ENGINE", env!("CARGO_BIN_EXE_neuron-engine"))
        .args(["--test", "examples/memory/memory.test.mjs"])
        .output()
    else {
        return; // no node here: CI has it
    };
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
}
