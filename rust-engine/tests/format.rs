//! Decision 0029: every field of the network and neuron file formats has a
//! minor. A field added to a schema without its row in `format.rs` (and in
//! SPEC 2.1.1) fails here: the members of 0.0 (decision 0001) and of the
//! neuron file as it arrived (0.6) are listed; every other member must have a
//! minor above them.

use rust_engine::format;
use rust_engine::json::{self, Value};
use std::path::Path;

/// Every object of the schema that lists `properties`, with those names.
fn property_sets(v: &Value, out: &mut Vec<Vec<String>>) {
    match v {
        Value::Obj(_) => {
            if let Some(Value::Obj(props)) = v.get("properties") {
                out.push(props.iter().map(|(k, _)| k.clone()).collect());
            }
            for k in v.keys() {
                property_sets(v.get(k).unwrap(), out);
            }
        }
        Value::Arr(items) => items.iter().for_each(|x| property_sets(x, out)),
        _ => {}
    }
}

fn schema(name: &str) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../spec").join(name);
    json::parse(&std::fs::read_to_string(path).unwrap()).unwrap()
}

const TOP_0: [&str; 8] = ["$schema", "version", "name", "description", "entry", "exit", "neurons", "links"];
const NEURON_0: [&str; 14] = [
    "id",
    "description",
    "source",
    "run",
    "serve",
    "http",
    "human",
    "network",
    "threshold",
    "within",
    "maxHops",
    "timeout",
    "env",
    "cwd",
];
const LINK_0: [&str; 2] = ["from", "to"];
const NEURON_FILE_6: [&str; 12] = [
    "$schema",
    "version",
    "description",
    "run",
    "serve",
    "http",
    "human",
    "timeout",
    "env",
    "cwd",
    "may",
    "effect",
];

#[test]
fn every_network_field_has_a_minor() {
    let top = schema("network.schema.json");
    let mut sets = Vec::new();
    property_sets(&top, &mut sets);
    let mut missing = Vec::new();
    for set in &sets {
        let has = |k: &str| set.iter().any(|x| x == k);
        let check = |k: &String, base: &[&str], minor: u32, missing: &mut Vec<String>| {
            if !base.contains(&k.as_str()) && minor == 0 {
                missing.push(k.clone());
            }
        };
        if has("neurons") {
            set.iter().for_each(|k| check(k, &TOP_0, format::top_level(k), &mut missing));
        } else if has("id") {
            let composed = has("network");
            set.iter()
                .for_each(|k| check(k, &NEURON_0, format::neuron_member(k, composed), &mut missing));
        } else if has("from") && has("to") {
            set.iter().for_each(|k| check(k, &LINK_0, format::link_member(k), &mut missing));
        }
    }
    assert!(missing.is_empty(), "network fields with no minor in format.rs: {missing:?}");
    // The highest minor is the last row's.
    let rows = [
        format::top_level("budget"),
        format::top_level("ground"),
        format::neuron_member("retry", false),
        format::link_member("label"),
        format::neuron_member("gather", false),
        format::link_member("group"),
        format::neuron_file_member("share"),
        format::neuron_member("silence", false),
        format::neuron_member("claims", false),
        format::neuron_member("effect", true),
        format::neuron_value("network", &Value::Obj(Vec::new())),
        format::HELPERS_FILE,
    ];
    assert_eq!(rows.into_iter().max(), Some(format::HIGHEST));
}

#[test]
fn every_neuron_file_field_has_a_minor() {
    let top = schema("neuron.schema.json");
    let mut sets = Vec::new();
    property_sets(&top, &mut sets);
    let mut missing = Vec::new();
    for set in sets.iter().filter(|s| s.iter().any(|k| k == "version")) {
        for k in set {
            if !NEURON_FILE_6.contains(&k.as_str()) && format::neuron_file_member(k) == 0 {
                missing.push(k.clone());
            }
        }
    }
    assert!(missing.is_empty(), "neuron file fields with no minor in format.rs: {missing:?}");
}
