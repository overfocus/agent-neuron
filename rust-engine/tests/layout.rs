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

/// GitHub's anchor for a heading: lower case, punctuation other than `-` and
/// `_` dropped, each space a `-`.
fn slug(heading: &str) -> String {
    heading
        .trim()
        .to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == '-' || *c == '_' || *c == ' ')
        .map(|c| if c == ' ' { '-' } else { c })
        .collect()
}

/// The anchors a Markdown file offers: its headings' slugs (a repeated one
/// numbered `-1`, `-2`, as GitHub does) and any `id="..."` it writes.
fn anchors(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut fence = false;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            fence = !fence;
            continue;
        }
        if fence {
            continue;
        }
        if let Some(rest) = line.strip_prefix('#') {
            let heading = rest.trim_start_matches('#');
            if heading.starts_with(' ') {
                let base = slug(heading);
                let mut name = base.clone();
                let mut n = 0;
                while out.contains(&name) {
                    n += 1;
                    name = format!("{base}-{n}");
                }
                out.push(name);
            }
        }
        let mut rest = line;
        while let Some(at) = rest.find("id=\"") {
            rest = &rest[at + 4..];
            if let Some(end) = rest.find('"') {
                out.push(rest[..end].to_string());
                rest = &rest[end..];
            }
        }
    }
    out
}

/// The targets of the inline links `[text](target)` in a Markdown file,
/// outside code fences and code spans.
fn links(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut fence = false;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            fence = !fence;
            continue;
        }
        if fence {
            continue;
        }
        // Drop code spans, where `](` is code, not a link.
        let mut plain = String::new();
        for (i, part) in line.split('`').enumerate() {
            if i % 2 == 0 {
                plain.push_str(part);
            }
        }
        let mut rest = plain.as_str();
        while let Some(at) = rest.find("](") {
            rest = &rest[at + 2..];
            let Some(end) = rest.find(')') else { break };
            let target = rest[..end].split_whitespace().next().unwrap_or("").to_string();
            out.push(target);
            rest = &rest[end..];
        }
    }
    out
}

/// The directory of a repository-relative path, "" at the root.
fn parent_of(file: &str) -> &str {
    file.rsplit_once('/').map(|(d, _)| d).unwrap_or("")
}

/// A repository-relative path with its `.` and `..` resolved by text, as a
/// browser resolves a link; a path that climbs out of the repository keeps
/// its `..` and so matches nothing tracked.
fn lexical(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." if parts.last().is_some_and(|p| *p != "..") => {
                parts.pop();
            }
            _ => parts.push(part),
        }
    }
    parts.join("/")
}

/// Every relative link in the repository's Markdown names a file that exists,
/// and every `#anchor` into a Markdown file names one of its headings: a
/// document that moves or renames a section breaks the build, not a reader.
#[test]
fn every_relative_link_in_the_docs_resolves() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let Ok(out) = Command::new("git").args(["ls-files"]).current_dir(&root).output() else {
        return;
    };
    if !out.status.success() {
        return;
    }
    // A target must be tracked, not merely on this disk: a git-ignored file
    // (the maintainer's local `docs/agents/`) or a case-insensitive match on
    // macOS would hide a link that is broken for every other reader.
    let tracked: Vec<String> = String::from_utf8_lossy(&out.stdout).lines().map(String::from).collect();
    let is_tracked = |rel: &str| rel.is_empty() || tracked.iter().any(|t| t == rel || t.starts_with(&format!("{rel}/")));
    let mut broken = Vec::new();
    for file in tracked.iter().filter(|f| f.ends_with(".md")) {
        let path = root.join(file);
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        for target in links(&text) {
            if target.is_empty() || target.contains("://") || target.starts_with("mailto:") {
                continue;
            }
            let (name, anchor) = match target.split_once('#') {
                Some((n, a)) => (n, Some(a)),
                None => (target.as_str(), None),
            };
            // A link starting with `/` is from the repository's root, as
            // GitHub reads it; any other from the linking file's directory.
            let rel = match name {
                "" => file.clone(),
                _ if name.starts_with('/') => lexical(name),
                _ => lexical(&format!("{}/{name}", parent_of(file))),
            };
            let goal = root.join(&rel);
            if !is_tracked(&rel) || !goal.exists() {
                broken.push(format!("{file}: {target} (no such file)"));
                continue;
            }
            if let (Some(anchor), true) = (anchor, goal.extension().is_some_and(|e| e == "md")) {
                let goal_text = std::fs::read_to_string(&goal).unwrap_or_default();
                if !anchors(&goal_text).iter().any(|a| a == anchor) {
                    broken.push(format!("{file}: {target} (no such heading)"));
                }
            }
        }
    }
    assert!(broken.is_empty(), "{} broken links:\n{}", broken.len(), broken.join("\n"));
}
