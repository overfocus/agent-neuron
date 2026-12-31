//! The network format's version (SPEC 2.1, decisions 0029 and 0048): the number
//! `0`, which names no minor and accepts every field this engine knows; `"1.N"`;
//! or `"0.N"`, a minor from before 1.0. A string accepts only the fields of the
//! minors up to it. Each field has the minor of the step that added it, in the
//! table below, counted on through 1.0: 0.17 and 1.0 are the same fields, and
//! 18 is 1.1. A new field takes the next minor, raises `HIGHEST`, and gets its
//! row in the same commit as its SPEC text (tests/format.rs fails on a schema
//! field with no row).

use crate::json::Value;

/// The last minor before 1.0, and the minor that 1.0 is.
const ONE: u32 = 17;
/// The highest minor this engine reads.
pub const HIGHEST: u32 = 18;

/// A field's minor as a file names it.
fn name(minor: u32) -> String {
    match minor.checked_sub(ONE) {
        Some(n) if n > 0 => format!("1.{n}"),
        _ => format!("0.{minor}"),
    }
}

/// The highest version this engine reads.
pub fn highest() -> String {
    format!("1.{}", HIGHEST - ONE)
}

/// What a file's `version` says.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Declared {
    /// The number 0: no minor named; every field this engine knows.
    Open,
    /// `"0.N"` or `"1.N"`: the fields of the minors up to it.
    Minor(u32),
}

impl Declared {
    /// The refusal for a field of minor `needs` in a file that says this, if any.
    pub fn refuses(self, field: &str, needs: u32) -> Option<String> {
        match self {
            Declared::Minor(n) if needs > n => Some(format!(
                "{field} needs version \"{}\" or later; the file says \"{}\"",
                name(needs),
                name(n)
            )),
            _ => None,
        }
    }
}

/// Reads a `version` value: the number 0 (also written `0.0`, the same JSON
/// number), or a string `"1.N"` or `"0.N"`, N a whole number without leading
/// zeros and no higher than the engine reads.
pub fn declared(v: &Value) -> Result<Declared, String> {
    let s = match v {
        Value::Int(0) => return Ok(Declared::Open),
        Value::Float(f) if f.get() == 0.0 => return Ok(Declared::Open),
        Value::Str(s) => s,
        _ => return Err("version must be 0 or a string: \"1.N\", or \"0.N\" from before 1.0".to_string()),
    };
    let whole = |m: &str| !m.is_empty() && m.bytes().all(|b| b.is_ascii_digit()) && (m.len() == 1 || !m.starts_with('0'));
    let (major, minor) = match s.split_once('.') {
        Some((major @ ("0" | "1"), minor)) if whole(minor) => (major, minor.parse::<u32>().ok()),
        _ => return Err(format!("version \"{s}\" is not \"1.N\", or \"0.N\" from before 1.0")),
    };
    match (major, minor) {
        ("0", Some(n)) if n <= ONE => Ok(Declared::Minor(n)),
        ("0", _) => Err(format!("there is no version \"{s}\": the last before 1.0 is \"0.{ONE}\"")),
        (_, Some(n)) if ONE.saturating_add(n) <= HIGHEST => Ok(Declared::Minor(ONE + n)),
        _ => Err(format!("this engine reads up to version \"{}\"; the file says \"{s}\"", highest())),
    }
}

/// The minor of a top-level member of a network file; 0 for the members of
/// decision 0001.
pub fn top_level(key: &str) -> u32 {
    match key {
        "budget" => 1,
        "ground" => 4,
        _ => 0,
    }
}

/// The minor of a neuron's member in a network file. `composed` is a neuron
/// of the `network` kind, where `effect` arrived later than elsewhere.
pub fn neuron_member(key: &str, composed: bool) -> u32 {
    match key {
        "cost" => 1,
        "effect" if composed => 9,
        "effect" => 2,
        "at" => 3,
        "may" => 5,
        "neuron" => 6,
        "maxInflight" => 7,
        "each" => 8,
        "args" => 10,
        "retry" => 11,
        "gather" => 13,
        "count" => 14,
        "silence" => 16,
        "claims" => 17,
        _ => 0,
    }
}

/// The minor of a neuron's member by its value: a `network` that is an object
/// is a team (2.12), which arrived at 1.1.
pub fn neuron_value(key: &str, v: &Value) -> u32 {
    match (key, v) {
        ("network", Value::Obj(_)) => 18,
        _ => 0,
    }
}

/// The minor of a link's member.
pub fn link_member(key: &str) -> u32 {
    match key {
        "label" => 12,
        "group" => 14,
        _ => 0,
    }
}

/// The neuron file (2.10) arrived at 0.6: a file naming an older minor
/// cannot exist.
pub const NEURON_FILE: u32 = 6;

/// The helpers file (2.12) arrived at 1.1.
pub const HELPERS_FILE: u32 = 18;

/// The minor of a member of a neuron file; the file itself is `NEURON_FILE`.
pub fn neuron_file_member(key: &str) -> u32 {
    match key {
        "maxInflight" => 7,
        "each" => 8,
        "retry" => 11,
        "share" => 15,
        "silence" => 16,
        // The rest came with the file, whose own minor is checked once.
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_version_is_0_or_a_minor() {
        assert_eq!(declared(&Value::Int(0)), Ok(Declared::Open));
        assert_eq!(
            declared(&Value::Float(crate::json::FiniteFloat::new(0.0).unwrap())),
            Ok(Declared::Open)
        );
        assert_eq!(declared(&Value::Str("0.0".into())), Ok(Declared::Minor(0)));
        assert_eq!(declared(&Value::Str("0.17".into())), Ok(Declared::Minor(17)));
        // 1.0 is 0.17 under its lasting name, and nothing comes between them.
        assert_eq!(declared(&Value::Str("1.0".into())), Ok(Declared::Minor(17)));
        assert_eq!((name(17), name(18), highest()), ("0.17".into(), "1.1".into(), "1.1".into()));
        for bad in ["0", "0.", "0.01", "1", "1.", "1.00", "1.0.0", "2.0", "0.1.0", "0.x", " 0.1", "0.+1"] {
            assert!(declared(&Value::Str(bad.into())).is_err(), "{bad}");
        }
        let why = |v: &str| declared(&Value::Str(v.into())).unwrap_err();
        assert!(why("1.2").contains("reads up to version \"1.1\""));
        assert!(why("0.18").contains("the last before 1.0 is \"0.17\""));
        assert!(declared(&Value::Str("0.99999999999".into())).is_err());
        assert!(declared(&Value::Int(1)).is_err());
        assert!(declared(&Value::Float(crate::json::FiniteFloat::new(0.5).unwrap())).is_err());
    }

    #[test]
    fn a_field_newer_than_the_minor_is_refused() {
        assert_eq!(
            Declared::Minor(9).refuses("retry", 11).as_deref(),
            Some("retry needs version \"0.11\" or later; the file says \"0.9\"")
        );
        assert_eq!(Declared::Minor(11).refuses("retry", 11), None);
        assert_eq!(Declared::Open.refuses("retry", 11), None);
    }
}
