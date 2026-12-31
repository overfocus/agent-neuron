//! The network format's version (SPEC 2.1, decision 0029): the number `0`,
//! which names no minor and accepts every field this engine knows, or a
//! string `"0.N"`, which accepts only the fields of minors up to N. Each field
//! has the minor of the step that added it, in the table below; a new field
//! takes the next minor, raises `HIGHEST`, and gets its row in the same commit
//! as its SPEC text (tests/format.rs fails on a schema field with no row).

use crate::json::Value;

/// The highest minor this engine reads.
pub const HIGHEST: u32 = 17;

/// What a file's `version` says.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Declared {
    /// The number 0: no minor named; every field this engine knows.
    Open,
    /// `"0.N"`: the fields of minors 0 to N.
    Minor(u32),
}

impl Declared {
    /// The refusal for a field of minor `needs` in a file that says this, if any.
    pub fn refuses(self, field: &str, needs: u32) -> Option<String> {
        match self {
            Declared::Minor(n) if needs > n => Some(format!("{field} needs version \"0.{needs}\" or later; the file says \"0.{n}\"")),
            _ => None,
        }
    }
}

/// Reads a `version` value: the number 0 (also written `0.0`, the same JSON
/// number) or a string `"0.N"`, N a whole number without leading zeros and no
/// higher than `HIGHEST`.
pub fn declared(v: &Value) -> Result<Declared, String> {
    match v {
        Value::Int(0) => Ok(Declared::Open),
        Value::Float(f) if f.get() == 0.0 => Ok(Declared::Open),
        Value::Str(s) => {
            let minor = s
                .strip_prefix("0.")
                .filter(|m| !m.is_empty() && m.bytes().all(|b| b.is_ascii_digit()) && (m.len() == 1 || !m.starts_with('0')));
            let Some(minor) = minor else {
                return Err(format!("version \"{s}\" is not \"0.N\""));
            };
            match minor.parse::<u32>() {
                Ok(n) if n <= HIGHEST => Ok(Declared::Minor(n)),
                _ => Err(format!("this engine reads up to version \"0.{HIGHEST}\"; the file says \"{s}\"")),
            }
        }
        _ => Err("version must be 0 or a string \"0.N\"".to_string()),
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
        for bad in ["0", "0.", "0.01", "1.0", "0.1.0", "0.x", " 0.1", "0.+1"] {
            assert!(declared(&Value::Str(bad.into())).is_err(), "{bad}");
        }
        assert!(declared(&Value::Str("0.18".into()))
            .unwrap_err()
            .contains("reads up to version \"0.17\""));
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
