//! A carried ground (SPEC 4.5.1, decision 0035): the lines of a journal, read
//! into the entries a run starts with. The file, its writer and the lock are
//! not here yet (4.5.2): a fixture hands the lines in (CONFORMANCE 2).

use crate::json::Value;
use std::collections::HashMap;

/// The journal format this engine reads (4.5.2).
const VERSION: i64 = 1;

/// The entries the lines carry, by place, with `at` on the new run's clock:
/// a line's wall instant minus `start` (the run's start, wall ms since the
/// epoch), and 0 for an instant after the start, so a clock set back never
/// makes an entry younger. The last `ground` line of a place is its entry.
/// `name` and `evaporate` are the network's; a house that differs refuses.
pub fn carry(lines: &[Value], name: &str, evaporate: f64, start: i64) -> Result<HashMap<String, (f64, i64)>, String> {
    let bad = |i: usize, why: &str| format!("the carried ground, line {}: {} (4.5.1)", i + 1, why);
    if name.is_empty() {
        return Err("a carried ground, and the network has no name (4.5.1)".into());
    }
    let mut places = HashMap::new();
    for (i, line) in lines.iter().enumerate() {
        if !line.is_obj() {
            return Err(bad(i, "not an object"));
        }
        let kind = line.get("k").and_then(Value::as_str).ok_or_else(|| bad(i, "no kind `k`"))?;
        if (i == 0) != (kind == "house") {
            return Err(bad(i, "the house line is the first line, and only the first"));
        }
        match kind {
            "house" => {
                if line.get("v").and_then(Value::as_i64) != Some(VERSION) {
                    return Err(bad(i, "a version this engine does not know"));
                }
                if line.get("net").and_then(Value::as_str) != Some(name) {
                    return Err(bad(i, "written for another network name"));
                }
                match line.get("evaporate") {
                    Some(Value::Int(n)) if *n as f64 == evaporate => {}
                    Some(Value::Float(f)) if f.get() == evaporate => {}
                    _ => return Err(bad(i, "written under another evaporate")),
                }
            }
            "run" => {
                line.get("start")
                    .and_then(Value::as_i64)
                    .ok_or_else(|| bad(i, "a run without an integer start"))?;
            }
            "ground" => {
                let place = line.get("place").and_then(Value::as_str).ok_or_else(|| bad(i, "no place"))?;
                let v = match line.get("v") {
                    Some(Value::Int(n)) => *n as f64,
                    Some(Value::Float(f)) => f.get(),
                    _ => return Err(bad(i, "no numeric v")),
                };
                let at = line.get("at").and_then(Value::as_i64).ok_or_else(|| bad(i, "no integer at"))?;
                places.insert(place.to_string(), (v, at.saturating_sub(start).min(0)));
            }
            _ => return Err(bad(i, "a line kind this engine does not know")),
        }
    }
    if lines.is_empty() {
        return Err("the carried ground has no house line (4.5.1)".into());
    }
    Ok(places)
}
