// The `check` command (SPEC 2.7): the diagnostics of a network file tree,
// without running anything.
//
// Each file is validated with the errors of net.rs; this layer adds 2.7's
// warnings (an `http` neuron — run performs its request over the network,
// which a check cannot —, an executable that cannot be found, a cost
// above the file's ceiling, a composed file whose neurons cost a unit the
// declaring neuron's cost does not name), walks every composed file the tree
// names (relative to the file that declares the neuron, 2.4), and returns the
// findings in declaration order, errors and warnings alike, each with the
// file, line and column where it can. Exit: 0 when no error, 1 when one is,
// 2 when the usage or the file itself is wrong.
use crate::net::{self, Diag, Scan, Span, NONE_SPAN};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

pub fn main(args: &[String]) {
    let usage = || {
        eprintln!("usage: neuron-engine check <file> [--peers <json>]");
        std::process::exit(2)
    };
    let (peers, args) = match args {
        [f, flag, p] if flag == "--peers" => (Some(p), std::slice::from_ref(f)),
        _ => (None, args),
    };
    if args.len() != 1 || args[0].is_empty() {
        usage();
    }
    let placement = peers.map(|p| {
        crate::peers::Peers::load(p).unwrap_or_else(|e| {
            eprintln!("{e}");
            std::process::exit(2)
        })
    });
    let path = net::normalized_path(Path::new(&args[0]));
    if !path.is_file() {
        eprintln!("{}: cannot read (the file does not exist or is not a file)", args[0]);
        std::process::exit(2);
    }
    let diags = tree_at(&path, &args[0], placement, true);
    for d in &diags {
        println!("{}", d.line_of());
    }
    let errors = diags.iter().filter(|d| d.error).count();
    let warnings = diags.len() - errors;
    println!("checked {}: {} errors, {} warnings", args[0], errors, warnings);
    std::process::exit(if errors > 0 { 1 } else { 0 });
}

/// The findings of the whole tree one file starts, errors before the run.
pub fn tree(path: &str) -> Vec<Diag> {
    let normalized = net::normalized_path(Path::new(path));
    tree_at(&normalized, path, None, false)
}

/// `path` is normalized once and used for every read and walk; `name` retains
/// the requested spelling for diagnostics where that is useful.
fn tree_at(path: &Path, name: &str, peers: Option<crate::peers::Peers>, lenient: bool) -> Vec<Diag> {
    let mut out = Vec::new();
    let mut walk = Walk {
        peers,
        lenient,
        ..Walk::default()
    };
    let deepest = visit(path, name, false, 0, "", &mut out, &mut walk);
    // A tree whose files each sit shallow on their first visit can still be
    // too deep along another path: one error, on the outer file.
    if deepest > net::MAX_COMPOSED_DEPTH && !walk.too_deep {
        out.push(Diag {
            error: true,
            file: Some(name.to_string()),
            pos: None,
            message: net::too_deep_message(),
        });
    }
    out
}

/// What the walk of one tree keeps: the files visited (with, once done, the
/// depth of their deepest composed file below them), the files on the active
/// path, and whether the depth limit was already reported.
#[derive(Default)]
struct Walk {
    seen: HashSet<PathBuf>,
    height: HashMap<PathBuf, usize>,
    visiting: HashSet<PathBuf>,
    too_deep: bool,
    /// The run's placement, when `--peers` was given (decision 0038).
    peers: Option<crate::peers::Peers>,
    /// Say a missing composed file as a warning when no peers file says where
    /// the node runs: the command line's way. The library's `tree` (the MCP
    /// tools, which have no peers) keeps it an error.
    lenient: bool,
}

/// One file: its errors and warnings, then its composed files. A file already
/// visited is not visited again; one already on the active stack closes a
/// composition cycle, reported at the `network` key that closes it (2.6).
/// `depth` is this file's on the path walked; a composed file past
/// `MAX_COMPOSED_DEPTH` is an error at its `network` key, and not walked.
/// Returns how many levels of composed files lie below this one.
///
/// `prefix` is the tree path of this file's node (`red/`), the key of the
/// placement. shortcut: a file reached on a second path is not walked again,
/// so its nested nodes are placed by the first path, upgrade when a shared
/// file is placed differently on two paths.
fn visit(path: &Path, name: &str, composed: bool, depth: usize, prefix: &str, out: &mut Vec<Diag>, walk: &mut Walk) -> usize {
    // A file is walked once: one first reached on a path at the depth limit
    // has its composed files cut off there, and they are not walked again
    // from a shallower path (the tree already has the depth error).
    if !walk.seen.insert(path.to_path_buf()) {
        return walk.height.get(path).copied().unwrap_or(0);
    }
    walk.visiting.insert(path.to_path_buf());
    let mut below = 0;
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) => {
            out.push(Diag {
                error: true,
                file: Some(name.to_string()),
                pos: None,
                message: format!("cannot read ({})", e),
            });
            walk.visiting.remove(path);
            return 0;
        }
    };
    let scan = Scan::new(&text);
    let mut found: Vec<Diag> = Vec::new();
    let net = net::check_text(&text, Some(&dir_of(path)), composed, &mut found);
    for d in &mut found {
        if d.file.is_none() {
            d.file = Some(name.to_string());
        }
    }
    out.append(&mut found);
    out.append(&mut warnings(&net, &scan, name, &dir_of(path), walk.peers.as_ref(), prefix));
    // The composed files (the declaration is a name relative to this file).
    let neuron_spans = scan.array_spans("neurons");
    for (i, n) in net.nodes.iter().enumerate() {
        let inner = match &n.kind {
            crate::net::Kind::Network(rel) => rel.clone(),
            _ => continue,
        };
        let inner_path = net::composed_path(&dir_of(path), &inner);
        let inner_name = inner_path.to_string_lossy().to_string();
        let here = format!("{prefix}{}", n.id);
        // A node the peers file places on a peer: its file is the peer's, and
        // is neither read nor folded (decision 0038).
        let placement = walk.peers.as_ref();
        if placement.is_some_and(|p| p.place(&here, false).is_some()) {
            continue;
        }
        if !inner_path.is_file() {
            // 2.7: a `network` file that is missing is an error, at the key
            // that names it; with no peers file to say where the node runs,
            // a warning that names the one reason it may be absent (0038).
            let span = neuron_spans.get(i).copied().unwrap_or(NONE_SPAN);
            out.push(Diag {
                error: placement.is_some() || !walk.lenient,
                file: Some(name.to_string()),
                pos: scan.at(span, "network"),
                message: if placement.is_some() || !walk.lenient {
                    format!("the network file '{}' is missing", inner)
                } else {
                    format!(
                        "'{}' names {}, which is not here: if '{}' is placed on a peer, its file is the peer's (decision 0038), and a run without --peers will refuse it",
                        n.id, inner, n.id
                    )
                },
            });
            continue;
        }
        // The fold (2.7, decision 0016): the composed neuron's `may` covers
        // what its file's neurons declare. A file with errors of its own
        // reports those, and is not folded.
        if let Ok(inner_text) = std::fs::read_to_string(&inner_path) {
            let mut inner_diags = Vec::new();
            let inner_net = net::check_text(&inner_text, Some(&dir_of(&inner_path)), true, &mut inner_diags);
            if !inner_diags.iter().any(|d| d.error) {
                if let Some(why) = net::may_fold_error(n, &inner_net) {
                    let span = neuron_spans.get(i).copied().unwrap_or(NONE_SPAN);
                    let key = if n.opts.may.is_some() { "may" } else { "network" };
                    out.push(Diag {
                        error: true,
                        file: Some(name.to_string()),
                        pos: scan.at(span, key),
                        message: why,
                    });
                }
                // The effect fold (11.5): at `effect` when the entry states
                // it over a file with none, at `network` when it leaves it out.
                if let Some(why) = net::effect_fold_error(n, &inner_net) {
                    let span = neuron_spans.get(i).copied().unwrap_or(NONE_SPAN);
                    let key = if n.opts.effect { "effect" } else { "network" };
                    out.push(Diag {
                        error: true,
                        file: Some(name.to_string()),
                        pos: scan.at(span, key),
                        message: why,
                    });
                }
            }
        }
        if walk.visiting.contains(&inner_path) {
            let span = neuron_spans.get(i).copied().unwrap_or(NONE_SPAN);
            out.push(Diag {
                error: true,
                file: Some(name.to_string()),
                pos: scan.at(span, "network"),
                message: format!("composed file cycle: '{}' reaches '{}' (2.6)", name, inner),
            });
            continue;
        }
        if depth + 1 > net::MAX_COMPOSED_DEPTH {
            let span = neuron_spans.get(i).copied().unwrap_or(NONE_SPAN);
            out.push(Diag {
                error: true,
                file: Some(name.to_string()),
                pos: scan.at(span, "network"),
                message: net::too_deep_message(),
            });
            walk.too_deep = true;
            below = below.max(1);
            continue;
        }
        let h = visit(&inner_path, &inner_name, true, depth + 1, &format!("{here}/"), out, walk);
        below = below.max(1 + h);
    }
    walk.visiting.remove(path);
    walk.height.insert(path.to_path_buf(), below);
    below
}

/// The warnings of 2.7 one file's tree carries (errors are net.rs's own).
fn warnings(
    net: &crate::net::Network,
    scan: &Scan,
    file: &str,
    dir: &Path,
    peers: Option<&crate::peers::Peers>,
    prefix: &str,
) -> Vec<Diag> {
    let mut out: Vec<Diag> = Vec::new();
    let neuron_spans = scan.array_spans("neurons");
    for (i, n) in net.nodes.iter().enumerate() {
        let span = neuron_spans.get(i).copied().unwrap_or(NONE_SPAN);
        let from = out.len();
        match &n.kind {
            crate::net::Kind::Http(http) => {
                // `http` runs for real (M2): `run` performs the request over
                // the network; `check` cannot reach it, and says so (2.7's
                // note, this engine's M2 choice).
                out.push(warn(
                    scan,
                    span,
                    "http",
                    file,
                    &format!(
                        "an http neuron ('{}') needs the network: run performs the request; check cannot reach it",
                        http
                    ),
                ));
            }
            crate::net::Kind::Run(cmd) | crate::net::Kind::Serve(cmd) => {
                let key = match &n.kind {
                    crate::net::Kind::Run(_) => "run",
                    _ => "serve",
                };
                // A refused neuron has no command: its error is said already.
                // A counted entry's `{i}` is looked for as its first copy's.
                if cmd
                    .first()
                    .map(|exe| {
                        if n.opts.count.is_some() {
                            exe.replace("{i}", "0")
                        } else {
                            exe.clone()
                        }
                    })
                    .is_some_and(|exe| !findable(&exe, n.opts.cwd.as_deref(), dir))
                {
                    // The entries of one shared process (2.10) are one program:
                    // said once, at the first, naming the others.
                    let mates: Vec<&str> = match &n.share {
                        Some(s) => net
                            .nodes
                            .iter()
                            .enumerate()
                            .filter(|(_, m)| m.share.as_ref().is_some_and(|t| t.file == s.file))
                            .map(|(j, m)| (j, m.id.as_str()))
                            .map(|(j, id)| if j < i { "" } else { id })
                            .collect(),
                        None => Vec::new(),
                    };
                    let said_before = mates.iter().any(|id| id.is_empty());
                    if !said_before {
                        let also: Vec<&str> = mates.iter().copied().filter(|id| *id != n.id).collect();
                        let tail = if also.is_empty() {
                            String::new()
                        } else {
                            format!(
                                " (also the program of {})",
                                also.iter().map(|id| format!("'{}'", id)).collect::<Vec<_>>().join(", ")
                            )
                        };
                        out.push(warn(
                            scan,
                            span,
                            key,
                            file,
                            &format!(
                                "the executable '{}' of '{}' is not findable on PATH{}",
                                cmd.first().map(|s| s.as_str()).unwrap_or(""),
                                n.id,
                                tail
                            ),
                        ));
                    }
                }
            }
            _ => {}
        }
        // A team's helpers (2.12), as the neurons of a file of their own whose
        // budget is the team's cost.
        if let crate::net::Kind::Team(team) = &n.kind {
            let list = crate::net::Network {
                budget: n.opts.cost.clone(),
                nodes: team.helpers.to_vec(),
                ..crate::net::empty_network()
            };
            for d in warnings(&list, &Scan::new(""), file, &team.dir, None, "") {
                out.push(warn(
                    scan,
                    span,
                    "network",
                    file,
                    &format!("the helpers of '{}': {}", n.id, d.message),
                ));
            }
        }
        // A cost above the file's ceiling in some unit: the neuron can never
        // run (2.7; 10.3 reserves and fails at once).
        if let (Some(budget), Some(cost)) = (&net.budget, &n.opts.cost) {
            let (_, probe) = crate::net::anchor_point(scan, span, "cost");
            for (u, amt) in cost {
                if budget.iter().any(|(bu, bamt)| bu == u && bamt < amt) {
                    out.push(warn(
                        scan,
                        probe,
                        u,
                        file,
                        &format!("the cost of '{}' is above the file's ceiling in '{}' (it can never run)", n.id, u),
                    ));
                }
            }
        }
        // A composed file with neurons costing a unit the declaring neuron's
        // cost does not name: those calls are always refused (10.5).
        // (A placed node's file is the peer's and is not read, decision 0038.)
        if let crate::net::Kind::Network(rel) = &n.kind {
            let inner_units = units_of_files(
                &net::composed_path(dir, rel),
                1,
                &mut HashSet::new(),
                peers,
                &format!("{prefix}{}", n.id),
            );
            if let (Some(cost), Some(units)) = (&n.opts.cost, inner_units) {
                let lacks: Vec<String> = units.iter().filter(|u| !cost.iter().any(|(cu, _)| cu == *u)).cloned().collect();
                if !lacks.is_empty() {
                    let (_, cost_probe) = crate::net::anchor_point(scan, span, "cost");
                    for u in &lacks {
                        out.push(warn(
                            scan,
                            cost_probe,
                            u,
                            file,
                            &format!(
                                "the file '{}' has neurons costing the unit '{}' which the cost of '{}' does not name (those calls are always refused, 10.5)",
                                rel, u, n.id
                            ),
                        ));
                    }
                }
            }
        }
        // A counted entry's warnings are said once, with the count (2.11).
        // (A refused count, 0, has its error; its warnings stand alone.)
        let said = match n.opts.count {
            Some(1) => Some(" (for its one copy)".to_string()),
            Some(c) if c > 1 => Some(format!(" (for each of its {} copies)", c)),
            _ => None,
        };
        if let Some(said) = said {
            for d in &mut out[from..] {
                d.message.push_str(&said);
            }
        }
    }
    out
}

fn warn(scan: &Scan, span: Span, key: &str, file: &str, message: &str) -> Diag {
    Diag {
        error: false,
        file: Some(file.to_string()),
        pos: scan.at(span, key),
        message: message.to_string(),
    }
}

/// Is the command's program findable, as the engine would find it (2.3): a
/// name on `PATH`, a path with `/` relative to the neuron's working
/// directory, which is the `cwd` option over the declaring file's directory.
fn findable(name: &str, cwd: Option<&str>, dir: &Path) -> bool {
    if name.is_empty() {
        return false;
    }
    let base = match cwd {
        Some(c) => dir.join(c),
        None => dir.to_path_buf(),
    };
    if name.contains('/') {
        return base.join(name).exists();
    }
    match std::env::var_os("PATH") {
        Some(path) => std::env::split_paths(&path).any(|p| p.join(name).is_file()),
        None => false,
    }
}

/// The units every neuron of a composed file (and of the files it composes)
/// costs: the unit names a declaring cost should name for nothing inside to
/// be refused (10.5). A file that cannot be read or does not parse
/// contributes nothing (its errors are reported on their own).
fn units_of_files(
    path: &Path,
    depth: usize,
    seen: &mut HashSet<PathBuf>,
    peers: Option<&crate::peers::Peers>,
    node_path: &str,
) -> Option<Vec<String>> {
    // Past the depth limit the tree is an error of its own (`visit`); a node
    // placed on a peer has no file of ours to read (decision 0038).
    if depth > net::MAX_COMPOSED_DEPTH || peers.is_some_and(|p| p.place(node_path, false).is_some()) || !seen.insert(path.to_path_buf()) {
        return None;
    }
    let text = std::fs::read_to_string(path).ok()?;
    let mut diags = Vec::new();
    let net = net::check_text(&text, Some(&dir_of(path)), true, &mut diags);
    if diags.iter().any(|d| d.error) {
        return None;
    }
    let mut units: Vec<String> = Vec::new();
    for n in &net.nodes {
        if let Some(cost) = &n.opts.cost {
            for (u, _) in cost {
                if !units.contains(u) {
                    units.push(u.clone());
                }
            }
        }
        if let crate::net::Kind::Network(rel) = &n.kind {
            let more = units_of_files(
                &net::composed_path(&dir_of(path), rel),
                depth + 1,
                seen,
                peers,
                &format!("{node_path}/{}", n.id),
            );
            if let Some(more) = more {
                for u in more {
                    if !units.contains(&u) {
                        units.push(u);
                    }
                }
            }
        }
    }
    Some(units)
}

fn dir_of(path: &Path) -> PathBuf {
    path.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."))
}
