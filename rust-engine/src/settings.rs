//! A neuron's own settings (decision 0022, point 6): `.env` in the directory
//! of the file that declares the neuron's program. For each name in the
//! neuron's `env` the file's value is used when the file has the name, and
//! the engine's environment's otherwise. Only listed names are ever passed,
//! and a value is never reported.

use std::path::{Path, PathBuf};

pub const FILE: &str = ".env";

/// A settings file the engine cannot use.
#[derive(Debug)]
pub enum Bad {
    /// There is one and it cannot be read (no permission, a directory, not UTF-8).
    Unreadable(PathBuf, std::io::Error),
    /// A line that is not `NAME=value`: where, never what (the text may be a secret).
    Line(PathBuf, usize),
}

impl std::fmt::Display for Bad {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Bad::Unreadable(file, e) => write!(f, "{}: cannot read ({})", file.display(), e),
            Bad::Line(file, line) => write!(f, "{} line {}: not NAME=value", file.display(), line),
        }
    }
}

fn is_name(s: &str) -> bool {
    let mut chars = s.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_') && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// The file's pairs, in order. Blank lines and lines that start with `#` are
/// skipped; a value in single or double quotes loses them; there is no
/// interpolation, no `export` and no escape. No file is no settings; one that
/// cannot be read is an error, or the engine's own value would stand in for it.
pub fn read(dir: &Path) -> Result<Vec<(String, String)>, Bad> {
    let file = dir.join(FILE);
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        // Nothing there at all; a link to nothing is a file that cannot be read.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && std::fs::symlink_metadata(&file).is_err() => return Ok(Vec::new()),
        Err(e) => return Err(Bad::Unreadable(file, e)),
    };
    let mut pairs = Vec::new();
    for (i, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let bad = || Bad::Line(file.clone(), i + 1);
        let (name, value) = line.split_once('=').ok_or_else(bad)?;
        let (name, mut value) = (name.trim_end(), value.trim_start());
        if !is_name(name) {
            return Err(bad());
        }
        for q in ['"', '\''] {
            if value.len() >= 2 && value.starts_with(q) && value.ends_with(q) {
                value = &value[1..value.len() - 1];
                break;
            }
        }
        pairs.push((name.to_string(), value.to_string()));
    }
    Ok(pairs)
}

/// The value a neuron's program has under `name`: its own settings win over the
/// engine's environment, and a name it does not list is never passed.
pub fn given(name: &str, names: &[String], settings: &[(String, String)]) -> Option<std::ffi::OsString> {
    if !names.iter().any(|n| n == name) {
        return None;
    }
    match settings.iter().find(|(k, _)| k == name) {
        Some((_, value)) => Some(value.into()),
        None => std::env::var_os(name),
    }
}

/// The settings a neuron's program is started with: the file's value for each
/// of its `env` names the file has (the last one, if a name is repeated).
pub fn for_names(dir: &Path, names: &[String]) -> Result<Vec<(String, String)>, Bad> {
    if names.is_empty() {
        return Ok(Vec::new());
    }
    let pairs = read(dir)?;
    Ok(names
        .iter()
        .filter_map(|n| pairs.iter().rev().find(|(k, _)| k == n).map(|(k, v)| (k.clone(), v.clone())))
        .collect())
}
