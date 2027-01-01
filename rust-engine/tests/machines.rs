//! `examples/machines`: one step of a network on another engine, in a folder of its own, reached through a command.
#![cfg(any(target_os = "macos", target_os = "linux"))]
use std::process::Command;

#[test]
fn the_machines_example_tries_each_script_in_both_places() {
    let Ok(out) = Command::new("node")
        .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/.."))
        .env("NEURON_ENGINE", env!("CARGO_BIN_EXE_neuron-engine"))
        .args(["--test", "examples/machines/machines.test.mjs"])
        .output()
    else {
        return; // no node here: CI has it
    };
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
}
