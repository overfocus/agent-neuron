// The network file: parse and validate (SPEC section 2, the closed schema).
//
// The validations are the errors of 2.7 (and the composed restrictions of
// 2.6); `conform` and `run` need exactly those (a file that fails one refuses
// to run). The `check` command (check.rs) adds the warnings of 2.7 and wants
// the file, line and column where it can: the same rules run positioned here,
// over the file's raw text (a `Scan`), each message anchored to the quoted
// key of the construct it is about.
//
// What the positions cover: a key the scan finds in the text it is anchored
// to (a neuron's `id`, a link's `from`/`to`, an option field, a units unit),
// with the spans of the `neurons`/`links` arrays walked by brace and string
// state. What they do not: rules about the file as a whole (a required key
// that is absent, the cycle, the `budget`-demands-costs rule) anchor to the
// key they name when it is present in the text and to `1:1` otherwise, and a
// key the scan cannot find inside its span (an odd quote, an anchor that is
// only in the parsed value) falls back to the span's own start. Columns count
// characters, not bytes or graphemes.
use crate::fixture::Units;
use crate::json::{parse, Obj, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

pub const MAX_I: i64 = 9_007_199_254_740_991; // 2^53 - 1

#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    Source,
    Run(Vec<String>),
    Serve(Vec<String>),
    Http(String),
    Human,
    Network(String),
    /// A `network` neuron whose file comes with each input, made of helpers
    /// from an approved list (SPEC 2.12, decision 0049).
    Team(Team),
}

/// A team neuron's approved list, read with the network file and never again.
#[derive(Debug, Clone)]
pub struct Team {
    /// The list, as the network file names it.
    pub file: String,
    /// The most neurons a plan may have.
    pub most: u64,
    /// The directory of the list, where its neuron files are named from.
    pub dir: PathBuf,
    /// The list and its neuron files, whole: what a signed answer vouches for.
    pub files: Vec<PathBuf>,
    /// The helpers, each with its name on the list as its id.
    pub helpers: std::sync::Arc<Vec<Node>>,
}

impl PartialEq for Team {
    fn eq(&self, other: &Team) -> bool {
        self.file == other.file && self.most == other.most && self.dir == other.dir
    }
}

/// The longest a `run`, `http` or `human` call may take (SPEC 2.4).
const DAY_MS: u64 = 86_400_000;
/// The most neurons a team's plan may ever have (SPEC 2.12).
const MOST_HELPERS: u64 = 1000;
/// The longest any call may take, and any input may be held (SPEC 2.4,
/// decision 0042).
pub const WEEK_MS: u64 = 604_800_000;

#[derive(Debug, Clone, Default)]
pub struct Opts {
    pub threshold: Option<u64>,
    pub within: Option<u64>,
    pub max_hops: Option<u64>,
    pub timeout: Option<u64>,
    /// `silence` (SPEC 2.4 and 3.2, decision 0042): how long the process of a
    /// `serve` neuron may leave the engine without an answer, busy or not;
    /// `None` leaves that to `timeout`, and a busy neuron is not pinged.
    pub silence: Option<u64>,
    pub env: Vec<String>,
    pub effect: bool,
    pub cost: Option<Units>,
    /// What the program says a call used is believed (SPEC 10.4, decision 0047).
    pub claims: bool,
    pub cwd: Option<String>,
    /// What the program is allowed to touch (SPEC 2.4, decision 0016).
    /// Checked, not yet enforced: nothing that runs a program reads it.
    pub may: Option<May>,
    /// The most calls of the neuron at once (SPEC 2.4, decision 0021): on a
    /// `run`, `http` or `network` neuron; `None` is no limit.
    pub max_inflight: Option<u64>,
    /// `each` (SPEC 2.4, decision 0022): the answer is an array, forwarded
    /// one signal per item.
    pub each: bool,
    /// `retry` (SPEC 2.4, decision 0022): `times` more attempts of a failed
    /// call, each after `wait` ms.
    pub retry: Option<(u64, u64)>,
    /// `gather` (SPEC 2.4 and 5.5, decision 0031): what the neurons an answer
    /// of this one went to send back to it is held and given to it as one
    /// call.
    pub gather: bool,
    /// `count` (SPEC 2.4 and 2.11, decision 0031): the entry declares this
    /// many copies of itself. Only on the file as written; `load` expands it.
    pub count: Option<u64>,
}

/// A `may` (SPEC 2.4): four lists, each as the file wrote it. A member the
/// file leaves out is empty here: it grants nothing either way.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct May {
    pub connect: Vec<String>,
    pub listen: Vec<String>,
    pub read: Vec<String>,
    pub write: Vec<String>,
}

pub const MAY_MEMBERS: [&str; 4] = ["connect", "listen", "read", "write"];

impl May {
    pub fn member(&self, name: &str) -> &Vec<String> {
        match name {
            "connect" => &self.connect,
            "listen" => &self.listen,
            "read" => &self.read,
            _ => &self.write,
        }
    }
    fn member_mut(&mut self, name: &str) -> &mut Vec<String> {
        match name {
            "connect" => &mut self.connect,
            "listen" => &mut self.listen,
            "read" => &mut self.read,
            _ => &mut self.write,
        }
    }
}

/// The fold of SPEC 2.7 (decision 0016): what a composed neuron declares it
/// may touch covers what the neurons of its file declare, member by member
/// and string by string. Returns the first thing `outer` lacks, as a message.
pub fn may_fold_error(outer: &Node, inner: &Network) -> Option<String> {
    let none = May::default();
    let mine = outer.opts.may.as_ref().unwrap_or(&none);
    for n in &inner.nodes {
        let Some(theirs) = &n.opts.may else { continue };
        for member in MAY_MEMBERS {
            for v in theirs.member(member) {
                if !mine.member(member).contains(v) {
                    return Some(format!(
                        "the may of '{}' does not cover its inside: '{}' may {} '{}' (2.7)",
                        outer.id, n.id, member, v
                    ));
                }
            }
        }
    }
    None
}

/// The other fold (SPEC 11.5, decision 0022): a composed neuron states
/// `effect` exactly when a neuron of its file has it. A composed neuron
/// inside counts by its own `effect`, as it does by its own `may`.
pub fn effect_fold_error(outer: &Node, inner: &Network) -> Option<String> {
    match (outer.opts.effect, inner.nodes.iter().find(|n| n.opts.effect)) {
        (false, Some(n)) => Some(format!(
            "'{}' does not state effect and its file has an effect neuron: '{}' (11.5)",
            outer.id, n.id
        )),
        (true, None) => Some(format!("'{}' states effect and its file has no effect neuron (11.5)", outer.id)),
        _ => None,
    }
}

#[derive(Debug, Clone)]
pub struct Node {
    pub id: String,
    pub desc: String,
    /// Where a drawing puts the neuron (SPEC 2.2, decision 0011): a
    /// descriptive field, like `desc`. Nothing the engine does reads it.
    pub at: Option<[f64; 3]>,
    pub kind: Kind,
    pub opts: Opts,
    /// Where the neuron's own settings are read (decision 0022, point 6):
    /// the directory of its neuron file, for an entry that names one; `None`
    /// for a neuron written inline, whose settings sit beside the network file.
    pub settings_dir: Option<PathBuf>,
    /// Whether the author wrote `cwd` as an absolute path. A neuron file's
    /// relative one is made whole as the file is read (2.10), so `opts.cwd`
    /// does not tell; a peer has to know (docs/P2P.md).
    pub cwd_absolute: bool,
    /// The counted entry this neuron is a copy of (2.11), once `load` has
    /// expanded it; `None` for a neuron the file writes out.
    pub copy_of: Option<String>,
    /// The neuron file that says `share` (SPEC 2.10, decision 0030 step 3)
    /// and this entry's `args`, which a shared process cannot have in its
    /// command: they ride on each signal line. `None` for an entry that does
    /// not share.
    pub share: Option<Share>,
}

/// What an entry of a shared neuron file keeps for the engine.
#[derive(Debug, Clone, PartialEq)]
pub struct Share {
    /// The file, resolved: entries naming the same one are one process.
    pub file: String,
    /// The entry's `args` (2.10), sent on its signal lines in `args`.
    pub args: Vec<String>,
}

/// The ground (SPEC 4.5, decision 0012): the link layer's strength — a value
/// kept per place, a rule that deposits on places, and, when `select` is
/// true, one-link routing for a reply that names no `to`. The defaults the
/// SPEC sets (`evaporate` 0, `select` off, `base` 1, `power` 1, `seed` 0) are
/// resolved here; the file carries literals only.
#[derive(Debug, Clone)]
pub struct Ground {
    pub deposit: Option<GroundDeposit>,
    pub evaporate: f64,
    pub select: bool,
    pub base: f64,
    pub power: f64,
    pub seed: i64,
}

/// A deposit rule: which payload field names the place, which one the amount,
/// and (optionally) the one neuron whose replies deposit (4.5).
#[derive(Debug, Clone)]
pub struct GroundDeposit {
    pub on: String,
    pub add: String,
    pub by: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Link {
    pub from: String,
    pub to: String,
    /// The text a drawing writes on this arrow (SPEC 2.5, decision 0026).
    /// Descriptive like a neuron's `at`: no engine acts on it.
    pub label: Option<String>,
    /// `group` (SPEC 2.11, decision 0031): an end of this link names a
    /// counted entry, and the link stands for one link per copy.
    pub group: bool,
    /// Whether the file wrote `group` at all, valid or not: a refused one is
    /// still a group link to the rules, so its refusal is said once.
    pub group_said: bool,
}

/// One network file and where it lives: the real host needs the declaring
/// file's directory, because a neuron's `cwd` defaults to it (SPEC 2.4).
#[derive(Debug, Clone)]
pub struct NetFile {
    pub net: Network,
    pub dir: PathBuf,
}

/// Every composed file of a tree, keyed by its absolute lexical path. A
/// relative spelling is not an identity: two parents may declare the same one
/// (2.6). Symlinks are deliberately not collapsed.
pub type NetFiles = HashMap<PathBuf, NetFile>;

/// The person at `path`, named as the desk names one (Appendix D): a
/// human neuron of `net`, one inside a composed file (`box/who`), or one on the
/// approved list of a team (`team/legal`). What is placed on a peer is not
/// read by this run, so nobody in it is.
pub fn person<'a>(net: &'a Network, dir: &'a Path, files: &'a NetFiles, placed: &dyn Fn(&str) -> bool, path: &str) -> Option<&'a Node> {
    let (mut net, mut dir) = (net, dir);
    let mut from = 0;
    loop {
        let end = path[from..].find('/').map(|i| from + i);
        let node = net.node(&path[from..end.unwrap_or(path.len())])?;
        match (&node.kind, end) {
            (Kind::Human, None) => return Some(node),
            (Kind::Team(team), Some(end)) => return team.helpers.iter().find(|h| h.id == path[end + 1..] && h.kind == Kind::Human),
            (Kind::Network(file), Some(end)) if !placed(&path[..end]) => {
                let inside = files.get(&composed_path(dir, file))?;
                (net, dir, from) = (&inside.net, &inside.dir, end + 1);
            }
            _ => return None,
        }
    }
}

/// Normalize a path lexically, without resolving its symlinks (SPEC 2.6).
pub fn normalized_path(path: &Path) -> PathBuf {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut out = PathBuf::new();
    for part in absolute.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            _ => out.push(part.as_os_str()),
        }
    }
    out
}

/// How deep composed files may nest, counted along the longest path from the
/// outer file (a file it names directly is at depth 1). An engine limit, like
/// the JSON nesting limit, not a SPEC rule: loading, checking and planting
/// walk the tree, and a deeper one would exhaust the stack (#72).
pub const MAX_COMPOSED_DEPTH: usize = 128;

/// The refusal of a tree past `MAX_COMPOSED_DEPTH`.
pub fn too_deep_message() -> String {
    format!("composed files nest deeper than the engine's limit of {MAX_COMPOSED_DEPTH}")
}

/// The identity of a composed file, shared by loading, folds and planting.
pub fn composed_path(dir: &Path, declared: &str) -> PathBuf {
    normalized_path(&dir.join(declared))
}

#[derive(Debug, Clone)]
pub struct Network {
    pub name: String,
    pub description: String,
    pub budget: Option<Units>,
    pub ground: Option<Ground>,
    pub entry: Option<String>,
    pub exit: Option<String>,
    pub nodes: Vec<Node>,
    pub links: Vec<Link>,
}

impl Network {
    /// The files that say what the helpers of its teams are (2.12).
    pub fn team_files(&self) -> impl Iterator<Item = &PathBuf> {
        self.nodes.iter().flat_map(|n| match &n.kind {
            Kind::Team(t) => t.files.as_slice(),
            _ => &[],
        })
    }
    pub fn node(&self, id: &str) -> Option<&Node> {
        self.nodes.iter().find(|n| n.id == id)
    }
    pub fn source(&self) -> bool {
        self.nodes.iter().any(|n| n.kind == Kind::Source)
    }
    /// Outgoing `to` targets of `id` in declaration order.
    pub fn out(&self, id: &str) -> Vec<String> {
        self.links.iter().filter(|l| l.from == id).map(|l| l.to.clone()).collect()
    }
}

// -- Findings ----------------------------------------------------------------

/// A place in a file: the line first, then the column. Both 1-based; the
/// column counts characters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pos {
    pub line: usize,
    pub column: usize,
}

/// One finding of the check (2.7): an error stops a run (`check` exits 1 for
/// one), a warning does not. A position is present when the file's text named
/// the anchor; what sits at `1:1` is in the Scan documentation above.
#[derive(Debug, Clone)]
pub struct Diag {
    pub error: bool,
    pub file: Option<String>,
    pub pos: Option<Pos>,
    pub message: String,
}

impl Diag {
    /// The one line `check` prints: `error file:line:column: message`.
    pub fn line_of(&self) -> String {
        let lead = if self.error { "error" } else { "warning" };
        match (&self.file, &self.pos) {
            (Some(f), Some(p)) => format!("{} {}:{}:{}: {}", lead, f, p.line, p.column, self.message),
            (Some(f), None) => format!("{} {}: {}", lead, f, self.message),
            _ => format!("{}: {}", lead, self.message),
        }
    }
}

/// A construct's span in the file's text: a neuron object, a link, the whole
/// file. Diagnostics outside any such span sit at the file's (1, 1).
pub type Span = (usize, usize);

/// The file's own span (a message about the file, wherever its key sits).
pub const FILE_SPAN: Span = (0, usize::MAX);
/// No span known: the diagnostic's position becomes the file's (1, 1).
pub const NONE_SPAN: Span = (0, 0);

/// The file's raw text, searched for the quoted keys each diagnostic anchors
/// to. Offsets are in characters.
pub struct Scan {
    text: Vec<char>,
}

impl Scan {
    pub fn new(text: &str) -> Scan {
        Scan {
            text: text.chars().collect(),
        }
    }

    /// The text's length in characters.
    #[allow(clippy::len_without_is_empty)]
    pub fn len(&self) -> usize {
        self.text.len()
    }

    /// The offset of the first `token` (with its quotes) in [from, to). `None`
    /// when the span holds no such token.
    pub fn token(&self, from: usize, to: usize, token: &str) -> Option<usize> {
        let pat: Vec<char> = format!("\"{}\"", token).chars().collect();
        let hay = &self.text;
        let to = to.min(hay.len());
        if from >= to || to < pat.len() || token.len() + 2 > to - from {
            return None;
        }
        for i in from..=to - pat.len() {
            if hay[i..i + pat.len()] == pat[..] {
                return Some(i);
            }
        }
        None
    }

    /// The 1-based line and column of a character offset.
    pub fn pos(&self, off: usize) -> Pos {
        let off = off.min(self.text.len());
        let mut line = 1;
        let mut column = 1;
        for (i, c) in self.text.iter().enumerate() {
            if i >= off {
                break;
            }
            if *c == '\n' {
                line += 1;
                column = 1;
            } else {
                column += 1;
            }
        }
        Pos { line, column }
    }

    /// Where a span diagnostic points: the quoted `key` inside it, else the
    /// span's own start.
    pub fn at(&self, span: Span, key: &str) -> Option<Pos> {
        Some(self.pos(self.token(span.0, span.1, key).unwrap_or(span.0)))
    }

    fn str_state(c: char, in_str: &mut bool, esc: &mut bool) {
        if *in_str {
            if *esc {
                *esc = false;
            } else if c == '\\' {
                *esc = true;
            } else if c == '"' {
                *in_str = false;
            }
        } else if c == '"' {
            *in_str = true;
        }
    }

    /// The spans of the elements of the array a key names (`"neurons": [` or
    /// `"links": [`), in order, objects and the rest alike, so the index of an
    /// element matches the index of the value the parser built. `[]` when the
    /// key is absent or its value is not an array. The first occurrence of
    /// the key in the file is the one consulted.
    pub fn array_spans(&self, key: &str) -> Vec<Span> {
        let hay = &self.text;
        let Some(t) = self.token(0, hay.len(), key) else {
            return Vec::new();
        };
        let Some(open) = self.open_bracket(t + key.len() + 2) else {
            return Vec::new();
        };
        // The matching close bracket, strings and nesting tracked.
        let mut end = hay.len();
        let mut depth = 0usize;
        let (mut in_str, mut esc) = (false, false);
        let mut i = open;
        while i < hay.len() {
            let c = hay[i];
            if in_str {
                Self::str_state(c, &mut in_str, &mut esc);
                i += 1;
                continue;
            }
            match c {
                '"' => in_str = true,
                '[' | '{' => depth += 1,
                ']' | '}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = i;
                        break;
                    }
                }
                _ => {}
            }
            i += 1;
        }
        // The interior, split at top-level commas into element spans.
        let interior = open + 1;
        let mut spans = Vec::new();
        let (mut in_str, mut esc) = (false, false);
        let mut depth = 0usize;
        let mut start = interior;
        let mut have_any = false;
        let mut i = interior;
        while i < end {
            let c = hay[i];
            if in_str {
                Self::str_state(c, &mut in_str, &mut esc);
                i += 1;
                continue;
            }
            match c {
                '"' => in_str = true,
                '[' | '{' => depth += 1,
                ']' | '}' => depth -= 1,
                ',' if depth == 0 => {
                    spans.push(self.trimmed(start, i));
                    start = i + 1;
                    have_any = true;
                }
                _ => {}
            }
            i += 1;
        }
        if have_any || hay[start.min(end)..end].iter().any(|c| !matches!(c, ' ' | '\t' | '\n' | '\r')) {
            spans.push(self.trimmed(start, end));
        }
        spans
    }

    /// From `from`, past whitespace, the offset of a `[`.
    fn open_bracket(&self, from: usize) -> Option<usize> {
        let hay = &self.text;
        let mut i = from;
        while i < hay.len() {
            match hay[i] {
                ' ' | '\t' | '\n' | '\r' | ':' => i += 1,
                '[' => return Some(i),
                _ => return None,
            }
        }
        None
    }

    /// A span tight to its first and last non-whitespace character.
    fn trimmed(&self, from: usize, to: usize) -> Span {
        let hay = &self.text;
        let mut a = from;
        while a < to && matches!(hay[a], ' ' | '\t' | '\n' | '\r') {
            a += 1;
        }
        if a == to {
            return (a, a);
        }
        let mut b = to;
        while b > a && matches!(hay[b - 1], ' ' | '\t' | '\n' | '\r') {
            b -= 1;
        }
        (a, b)
    }

    /// The span of the value a key names, tight inside a `{...}` or `[...]`
    /// (where the values the units rules name are searched), or a point span
    /// for a scalar. `from` is the offset of the key's own `"key"` token.
    pub fn value_span(&self, from: usize, key: &str) -> Span {
        let hay = &self.text;
        let mut i = from + key.len() + 2;
        while i < hay.len() && matches!(hay[i], ' ' | '\t' | '\n' | '\r' | ':') {
            i += 1;
        }
        if i >= hay.len() {
            return (from, from);
        }
        let open = i;
        if hay[open] != '{' && hay[open] != '[' {
            return (open, open);
        }
        let mut depth = 0usize;
        let (mut in_str, mut esc) = (false, false);
        while i < hay.len() {
            let c = hay[i];
            if in_str {
                Self::str_state(c, &mut in_str, &mut esc);
                i += 1;
                continue;
            }
            match c {
                '"' => in_str = true,
                '[' | '{' => depth += 1,
                ']' | '}' => {
                    depth -= 1;
                    if depth == 0 {
                        return (open + 1, i);
                    }
                }
                _ => {}
            }
            i += 1;
        }
        (open, open)
    }
}

/// An error at the anchor `key` inside `span`: the one push the validators
/// make. (Warnings are check.rs's; they never stop a run.)
fn push(span: Span, scan: &Scan, key: &str, message: &str, out: &mut Vec<Diag>) {
    out.push(Diag {
        error: true,
        file: None,
        pos: scan.at(span, key),
        message: message.to_string(),
    });
}

/// A message with no anchor at all (the text is not JSON: there is nothing to
/// point inside).
fn bare(message: String, out: &mut Vec<Diag>) {
    out.push(Diag {
        error: true,
        file: None,
        pos: None,
        message,
    });
}

/// Parse and validate a network file (SPEC section 2, the errors of 2.7).
/// `used_as_composed` adds the composed restrictions of 2.6: the file MUST
/// have `entry` and `exit`, MUST NOT contain a `source`, and `exit` MUST NOT
/// have outgoing links. The strings keep their
/// `path: message` shape for the runner.
pub fn load(path: &str, used_as_composed: bool) -> Result<Network, Vec<String>> {
    let text = std::fs::read_to_string(path).map_err(|e| vec![format!("{}: cannot read ({})", path, e)])?;
    let mut diags = Vec::new();
    let net = check_text(&text, Path::new(path).parent(), used_as_composed, &mut diags);
    // A counted entry is its copies from here on (2.11): nothing that runs or
    // describes the network knows of `count` or `group`.
    let net = expand(net);
    let errs: Vec<String> = diags
        .iter()
        .filter(|d| d.error)
        .map(|d| format!("{}: {}", path, d.message))
        .collect();
    if errs.is_empty() {
        Ok(net)
    } else {
        Err(errs)
    }
}

/// The check of one file's text: the network tree, with the findings in
/// `diags` (only their positions here; the caller names the file). The
/// deeper rules run whenever the text parsed — the tree the parser built is
/// best effort, so a file with a broken construct is still checked for what
/// it does hold; a degenerate one (no neurons, say) passes them vacuously.
pub fn check_text(text: &str, dir: Option<&Path>, used_as_composed: bool, diags: &mut Vec<Diag>) -> Network {
    let v = match parse(text) {
        Ok(v) => v,
        Err(e) => {
            bare(format!("not JSON ({})", e), diags);
            return empty_network();
        }
    };
    check_value(&v, dir, used_as_composed, &Scan::new(text), diags)
}

/// The neuron of a file (2.10) behind a source called `run`: the network of a
/// notifier (decision 0051).
pub fn around_neuron(file: &str, dir: &Path) -> Result<Network, String> {
    let text = |s: &str| Value::Str(s.into());
    let source = Obj::new().str("id", "run").set("source", Value::Bool(true)).build();
    let tells = Obj::new().str("id", "notify").set("neuron", text(file)).build();
    let link = Obj::new().str("from", "run").str("to", "notify").build();
    let v = Obj::new()
        .set("version", text(&crate::format::highest()))
        .set("neurons", Value::Arr(vec![source, tells]))
        .set("links", Value::Arr(vec![link]))
        .build();
    let mut found = Vec::new();
    let net = check_value(&v, Some(dir), false, &Scan::new(""), &mut found);
    match found.into_iter().find(|d| d.error) {
        Some(d) => Err(d.message),
        None => Ok(net),
    }
}

/// `check_text` of a value that is parsed already; `scan` is of its text.
fn check_value(v: &Value, dir: Option<&Path>, used_as_composed: bool, scan: &Scan, diags: &mut Vec<Diag>) -> Network {
    let net = from_json(v, dir, scan, diags);
    check_graph(&net, scan, diags);
    check_cycles(&net, scan, diags);
    check_budget(&net, scan, diags);
    composed_rules(&net, used_as_composed, scan, diags);
    net
}

/// The copy ids of a counted entry (2.11): `<id>-0` ... `<id>-<n-1>`.
pub fn copy_id(id: &str, i: u64) -> String {
    format!("{}-{}", id, i)
}

/// A counted entry as its copies, and a group link as one link per copy
/// (SPEC 2.11, decision 0031). `{i}` in a copy's command or URL is its number.
pub fn expand(net: Network) -> Network {
    if !net.nodes.iter().any(|n| n.opts.count.is_some()) {
        return net;
    }
    let counted: HashMap<String, u64> = net.nodes.iter().filter_map(|n| n.opts.count.map(|c| (n.id.clone(), c))).collect();
    let mut nodes = Vec::new();
    for n in net.nodes {
        let Some(count) = n.opts.count else {
            nodes.push(n);
            continue;
        };
        for i in 0..count {
            let mut c = n.clone();
            c.opts.count = None;
            let num = i.to_string();
            let sub = |s: &String| s.replace("{i}", &num);
            c.kind = match &n.kind {
                Kind::Run(cmd) => Kind::Run(cmd.iter().map(sub).collect()),
                Kind::Serve(cmd) => Kind::Serve(cmd.iter().map(sub).collect()),
                Kind::Http(url) => Kind::Http(sub(url)),
                other => other.clone(),
            };
            if let Some(share) = c.share.as_mut() {
                share.args = share.args.iter().map(sub).collect();
            }
            c.id = copy_id(&n.id, i);
            c.opts.count = None;
            c.copy_of = Some(n.id.clone());
            nodes.push(c);
        }
    }
    let mut links = Vec::new();
    for l in net.links {
        if !l.group {
            links.push(l);
            continue;
        }
        if let (Some(&a), Some(&b)) = (counted.get(&l.from), counted.get(&l.to)) {
            // Two counted ends of one count: copy i to copy i (2.11, decision 0037).
            for i in 0..a.min(b) {
                links.push(Link {
                    from: copy_id(&l.from, i),
                    to: copy_id(&l.to, i),
                    group: false,
                    ..l.clone()
                });
            }
        } else if let Some(&n) = counted.get(&l.from) {
            for i in 0..n {
                links.push(Link {
                    from: copy_id(&l.from, i),
                    group: false,
                    ..l.clone()
                });
            }
        } else if let Some(&n) = counted.get(&l.to) {
            for i in 0..n {
                links.push(Link {
                    to: copy_id(&l.to, i),
                    group: false,
                    ..l.clone()
                });
            }
        } else {
            links.push(l);
        }
    }
    Network { nodes, links, ..net }
}

pub(crate) fn empty_network() -> Network {
    Network {
        name: String::new(),
        description: String::new(),
        budget: None,
        ground: None,
        entry: None,
        exit: None,
        nodes: Vec::new(),
        links: Vec::new(),
    }
}

fn whole_number(v: &Value) -> bool {
    match v.as_i64() {
        Some(i) => (0..=MAX_I).contains(&i),
        None => false,
    }
}

/// The most copies one counted entry declares (2.11).
pub const MAX_COUNT: u64 = 100_000;

fn is_id(name: &str) -> bool {
    let mut cs = name.chars();
    match cs.next() {
        Some(c) if c.is_ascii_alphabetic() => {}
        _ => return false,
    }
    cs.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') && name.len() <= 64
}

/// A literal string: the schema's `$defs/literal` refuses `${...}` and
/// `{{...}}` where a literal is expected.
fn is_literal(s: &str) -> bool {
    !s.contains("${") && !s.contains("{{")
}

fn is_env_name(s: &str) -> bool {
    let mut cs = s.chars();
    match cs.next() {
        Some(c) if c == '_' || c.is_ascii_alphabetic() => {}
        _ => return false,
    }
    cs.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// A command (the `run`/`serve` value); its diagnostics anchor to the kind's
/// field.
fn command(v: &Value, scan: &Scan, span: Span, kind: &str, what: &str, out: &mut Vec<Diag>) -> Vec<String> {
    let mut out_cmd = Vec::new();
    match v.as_arr() {
        Some(items) if !items.is_empty() => {
            for item in items {
                match item.as_str() {
                    Some(s) if is_literal(s) => out_cmd.push(s.to_string()),
                    _ => push(
                        span,
                        scan,
                        kind,
                        &format!("{}: a command is an array of literal strings", what),
                        out,
                    ),
                }
            }
        }
        _ => push(span, scan, kind, &format!("{}: a command is a non-empty array", what), out),
    }
    out_cmd
}

/// The units of a `budget` or a `cost`: the amounts are whole numbers from 0
/// to 2^53 - 1, the units are ids, the block is not empty (2.7, 10.1). The
/// diagnostics sit at the offending unit's key inside the block's span
/// (`probe`), or at `anchor` for a rule about the block itself.
fn units(v: &Value, what: &str, scan: &Scan, anchor: Span, probe: Span, key: &str, out: &mut Vec<Diag>) -> Option<Units> {
    let entries = match v {
        Value::Obj(entries) => entries,
        _ => {
            push(anchor, scan, key, &format!("{} is not an object", what), out);
            return None;
        }
    };
    let mut units: Units = Vec::new();
    for (u, amt) in entries {
        if !is_id(u) {
            push(probe, scan, u, &format!("{}: unit '{}' is not an id", what, u), out);
        }
        if !whole_number(amt) {
            push(
                probe,
                scan,
                u,
                &format!("{}: '{}' is not a whole number from 0 to 2^53 - 1", what, u),
                out,
            );
        }
        units.push((u.clone(), amt.as_i64().unwrap_or(0)));
    }
    if units.is_empty() {
        push(anchor, scan, key, &format!("{} is empty", what), out);
    }
    Some(units)
}

/// The key's anchor (a point span) and its value's probe span: the pair the
/// units rules and check.rs anchor to.
pub fn anchor_point(scan: &Scan, probe: Span, key: &str) -> (Span, Span) {
    let t = scan.token(probe.0, probe.1, key).unwrap_or(probe.0);
    ((t, t), scan.value_span(t, key))
}

fn from_json(v: &Value, dir: Option<&Path>, scan: &Scan, out: &mut Vec<Diag>) -> Network {
    if !v.is_obj() {
        bare("the network file is not a JSON object".to_string(), out);
        return empty_network();
    }
    let hay = scan.len();
    for k in v.keys() {
        if !matches!(
            k,
            "$schema" | "version" | "name" | "description" | "entry" | "exit" | "neurons" | "links" | "budget" | "ground"
        ) {
            push(FILE_SPAN, scan, k, &format!("unknown top-level field '{}'", k), out);
        }
    }
    // For editors and otherwise ignored, but a string all the same (2.1).
    if matches!(v.get("$schema"), Some(x) if x.as_str().is_none()) {
        push(FILE_SPAN, scan, "$schema", "$schema must be a string", out);
    }
    // The format's version (2.1, decision 0029): 0, or "0.N" or "1.N" for the fields
    // of minors up to N.
    let declared = match v.get("version") {
        None => {
            push(FILE_SPAN, scan, "version", "version is required", out);
            crate::format::Declared::Open
        }
        Some(x) => crate::format::declared(x).unwrap_or_else(|why| {
            push(FILE_SPAN, scan, "version", &why, out);
            crate::format::Declared::Open
        }),
    };
    for k in v.keys() {
        if let Some(why) = declared.refuses(k, crate::format::top_level(k)) {
            push(FILE_SPAN, scan, k, &why, out);
        }
    }
    let name = match v.get("name") {
        None => String::new(),
        Some(Value::Str(s)) => {
            // Characters, as the schema's maxLength counts them, not bytes.
            if s.is_empty() || s.chars().count() > 64 {
                push(FILE_SPAN, scan, "name", "name must be 1 to 64 characters", out);
            }
            s.clone()
        }
        Some(_) => {
            push(FILE_SPAN, scan, "name", "name must be a string", out);
            String::new()
        }
    };
    let description = match v.get("description") {
        None => String::new(),
        Some(Value::Str(s)) => s.clone(),
        Some(_) => {
            push(FILE_SPAN, scan, "description", "description must be a string", out);
            String::new()
        }
    };
    let (budget_anchor, budget_probe) = crate::net::anchor_point(scan, (0, hay), "budget");
    let budget = v
        .get("budget")
        .and_then(|x| units(x, "budget", scan, budget_anchor, budget_probe, "budget", out));
    let (entry, exit) = entry_exit(v, scan, hay, out);
    let neuron_spans = scan.array_spans("neurons");
    let mut nodes = Vec::new();
    let mut seen_ids = HashSet::new();
    match v.get("neurons") {
        Some(Value::Arr(items)) if !items.is_empty() => {
            for (i, nv) in items.iter().enumerate() {
                let span = neuron_spans.get(i).copied().unwrap_or(NONE_SPAN);
                for k in nv.keys() {
                    let needs = crate::format::neuron_member(k, nv.get("network").is_some())
                        .max(nv.get(k).map(|v| crate::format::neuron_value(k, v)).unwrap_or(0));
                    if let Some(why) = declared.refuses(k, needs) {
                        push(span, scan, k, &format!("neurons[{i}]: {why}"), out);
                    }
                }
                let node = neuron(nv, i, dir, scan, span, out);
                if !node.id.is_empty() && !seen_ids.insert(node.id.clone()) {
                    push(span, scan, "id", &format!("the id '{}' is used twice", node.id), out);
                }
                nodes.push(node);
            }
        }
        Some(Value::Arr(_)) => push(FILE_SPAN, scan, "neurons", "neurons is an empty array", out),
        None => push(FILE_SPAN, scan, "neurons", "neurons is required", out),
        Some(_) => push(FILE_SPAN, scan, "neurons", "neurons is a non-empty array", out),
    }
    let link_spans = scan.array_spans("links");
    let mut links = Vec::new();
    if let Some(lv) = v.get("links") {
        match lv.as_arr() {
            Some(items) => {
                for (i, li) in items.iter().enumerate() {
                    let span = link_spans.get(i).copied().unwrap_or(NONE_SPAN);
                    for k in li.keys() {
                        if let Some(why) = declared.refuses(k, crate::format::link_member(k)) {
                            push(span, scan, k, &format!("links[{i}]: {why}"), out);
                        }
                    }
                    links.push(link(li, i, scan, span, out));
                }
            }
            None => push(FILE_SPAN, scan, "links", "links is an array", out),
        }
    }
    // The ground (4.5): parsed after the neurons, for a `deposit.by` that
    // names one of them.
    let known: HashSet<&str> = nodes.iter().map(|n| n.id.as_str()).collect();
    let ground = v.get("ground").and_then(|gv| ground(gv, &known, scan, out));
    counted_rules(&nodes, &entry, &exit, &ground, &neuron_spans, scan, out);
    share_rules(&nodes, &neuron_spans, scan, out);
    Network {
        name,
        description,
        budget,
        ground,
        entry,
        exit,
        nodes,
        links,
    }
}

/// The `ground` (SPEC 4.5, decision 0012): the section and each of its
/// fields, with the refusals of 0012 item 5. Whole-section rules sit at the
/// file's `ground` key, the field rules inside it (`probe`).
fn ground(v: &Value, ids: &HashSet<&str>, scan: &Scan, out: &mut Vec<Diag>) -> Option<Ground> {
    let hay = scan.len();
    let (anchor, probe) = anchor_point(scan, (0, hay), "ground");
    let entries = match v {
        Value::Obj(entries) => entries,
        _ => {
            push(anchor, scan, "ground", "ground is not an object", out);
            return None;
        }
    };
    for (k, _) in entries {
        if !matches!(k.as_str(), "deposit" | "evaporate" | "select" | "base" | "power" | "seed") {
            push(probe, scan, k, &format!("ground: unknown field '{}'", k), out);
        }
    }
    let deposit = v.get("deposit").and_then(|dv| ground_deposit(dv, ids, scan, probe, out));
    let select = match v.get("select") {
        None => false,
        Some(Value::Bool(true)) => true,
        Some(_) => {
            push(probe, scan, "select", "ground: select is true", out);
            false
        }
    };
    let evaporate = ground_number(v, "evaporate", probe, scan, out);
    let base = ground_number(v, "base", probe, scan, out);
    let power = ground_number(v, "power", probe, scan, out);
    let seed = match v.get("seed") {
        None => 0,
        Some(x) => match x.as_i64() {
            Some(n) if n >= 0 => n,
            Some(_) => {
                push(probe, scan, "seed", "ground: seed is an integer at least 0", out);
                0
            }
            None => {
                push(probe, scan, "seed", "ground: seed is an integer at least 0", out);
                0
            }
        },
    };
    if evaporate.is_some_and(|x| x < 0.0) {
        push(probe, scan, "evaporate", "ground: evaporate is at least 0", out);
    }
    if base.is_some_and(|x| x < 0.0) {
        push(probe, scan, "base", "ground: base is at least 0", out);
    }
    if power.is_some_and(|x| x <= 0.0) {
        push(probe, scan, "power", "ground: power is a number above 0", out);
    }
    Some(Ground {
        deposit,
        evaporate: evaporate.unwrap_or(0.0),
        select,
        base: base.unwrap_or(1.0),
        power: power.unwrap_or(1.0),
        seed,
    })
}

/// A value of the ground's own fields: a number, or the refusal the schema's
/// type demands.
fn ground_number(v: &Value, key: &str, probe: Span, scan: &Scan, out: &mut Vec<Diag>) -> Option<f64> {
    match v.get(key) {
        None => None,
        Some(Value::Int(i)) => Some(*i as f64),
        Some(Value::Float(f)) => Some(f.get()),
        Some(_) => {
            push(probe, scan, key, &format!("ground: {} is a number", key), out);
            None
        }
    }
}

/// The `deposit` of a ground (4.5): both payload fields are required and
/// name-shaped; `by`, when present, names a neuron the file declares.
fn ground_deposit(v: &Value, ids: &HashSet<&str>, scan: &Scan, probe: Span, out: &mut Vec<Diag>) -> Option<GroundDeposit> {
    let entries = match v {
        Value::Obj(entries) => entries,
        _ => {
            push(probe, scan, "deposit", "ground: deposit is an object", out);
            return None;
        }
    };
    for (k, _) in entries {
        if !matches!(k.as_str(), "on" | "add" | "by") {
            push(probe, scan, k, &format!("ground: unknown field '{}' in the deposit", k), out);
        }
    }
    let mut named = |key: &str| -> Option<String> {
        match v.get(key) {
            None => {
                push(probe, scan, key, &format!("ground: the deposit needs '{}'", key), out);
                None
            }
            Some(Value::Str(s)) if is_id(s) => Some(s.clone()),
            Some(Value::Str(_)) => {
                push(probe, scan, key, &format!("ground: deposit.{} must be an id", key), out);
                None
            }
            Some(_) => {
                push(probe, scan, key, &format!("ground: deposit.{} is a string", key), out);
                None
            }
        }
    };
    let on = named("on")?;
    let add = named("add")?;
    let by = match v.get("by") {
        None => None,
        Some(Value::Str(s)) if is_id(s) => {
            if !ids.contains(s.as_str()) {
                push(
                    probe,
                    scan,
                    "by",
                    &format!("ground: deposit.by names '{}', which is not a neuron of the file", s),
                    out,
                );
                None
            } else {
                Some(s.clone())
            }
        }
        Some(Value::Str(_)) => {
            push(probe, scan, "by", "ground: deposit.by must be an id", out);
            None
        }
        Some(_) => {
            push(probe, scan, "by", "ground: deposit.by is a string", out);
            None
        }
    };
    Some(GroundDeposit { on, add, by })
}

/// The `entry`/`exit` pair: both a neuron id or both absent, and set together
/// (2.6 pairs them).
fn entry_exit(v: &Value, scan: &Scan, hay: usize, out: &mut Vec<Diag>) -> (Option<String>, Option<String>) {
    let mut entry = None;
    let mut exit = None;
    for (key, slot) in [("entry", &mut entry), ("exit", &mut exit)] {
        match v.get(key) {
            Some(Value::Str(s)) if is_id(s) => *slot = Some(s.clone()),
            Some(_) => push(FILE_SPAN, scan, key, &format!("{} must be a neuron id", key), out),
            None => {}
        }
    }
    if entry.is_some() != exit.is_some() {
        push(FILE_SPAN, scan, "entry", "entry and exit are both or neither", out);
    }
    let _ = hay;
    (entry, exit)
}

fn link(lv: &Value, i: usize, scan: &Scan, span: Span, out: &mut Vec<Diag>) -> Link {
    if !lv.is_obj() {
        push(span, scan, "links", &format!("links[{}] is not an object", i), out);
        return Link {
            from: String::new(),
            to: String::new(),
            label: None,
            group: false,
            group_said: false,
        };
    }
    for k in lv.keys() {
        if !matches!(k, "from" | "to" | "label" | "group") {
            push(span, scan, k, &format!("links[{}]: unknown field '{}'", i, k), out);
        }
    }
    let mut get = |key: &str| -> String {
        match lv.get(key) {
            Some(Value::Str(s)) if is_id(s) => s.clone(),
            None => {
                push(span, scan, key, &format!("links[{}]: '{}' is required", i, key), out);
                String::new()
            }
            Some(_) => {
                push(span, scan, key, &format!("links[{}]: '{}' must be a neuron id", i, key), out);
                String::new()
            }
        }
    };
    let from = get("from");
    let to = get("to");
    // `label` is descriptive (SPEC 2.5, decision 0026): a literal string of at
    // least one character, or absent. No engine acts on it.
    let label = match lv.get("label") {
        None => None,
        Some(Value::Str(s)) if !s.is_empty() => Some(s.clone()),
        Some(Value::Str(_)) => {
            push(
                span,
                scan,
                "label",
                &format!("links[{}]: 'label' must be a string of at least one character", i),
                out,
            );
            None
        }
        Some(_) => {
            push(span, scan, "label", &format!("links[{}]: 'label' must be a string", i), out);
            None
        }
    };
    let group = match lv.get("group") {
        None => false,
        Some(Value::Bool(true)) => true,
        Some(_) => {
            push(span, scan, "group", &format!("links[{}]: 'group' is true", i), out);
            false
        }
    };
    Link {
        from,
        to,
        label,
        group,
        group_said: lv.get("group").is_some(),
    }
}

/// The neuron an entry with `neuron` stands for (SPEC 2.10, decision 0019),
/// as it would be written inline: the file's kind and own options, the
/// entry's on top, the file's relative paths made the file's own. `None`
/// when the entry or the file is wrong; the findings are in `out`, anchored
/// to the entry, and name the file.
///
/// What is the neuron's sits in its file (the kind, `cwd`, `effect`, `each`, and
/// `may`, `env`, `timeout`); what is the network's sits on the entry (`id`,
/// `at`, `threshold`, `within`, `gather`, `count`, `maxHops`, `cost`). The entry may restate
/// `timeout`, `env`, `may` and `maxInflight` only to narrow them. Its `args` (decision 0022)
/// are appended to the file's command, after its own arguments, and are gone
/// from the neuron returned: nothing after this knows of them.
fn neuron_of_file(
    nv: &Value,
    i: usize,
    dir: Option<&Path>,
    scan: &Scan,
    span: Span,
    out: &mut Vec<Diag>,
) -> Option<(Value, bool, Option<Share>)> {
    let before = out.len();
    let id = nv.get("id").and_then(|v| v.as_str()).unwrap_or("");
    let what = format!("neurons[{}] ({})", i, id);
    for k in nv.keys() {
        if matches!(k, "source" | "run" | "serve" | "http" | "human" | "network") {
            push(span, scan, k, &format!("{}: a neuron has exactly one kind field", what), out);
        } else if !matches!(
            k,
            "id" | "description"
                | "at"
                | "neuron"
                | "args"
                | "threshold"
                | "within"
                | "gather"
                | "count"
                | "maxHops"
                | "cost"
                | "claims"
                | "timeout"
                | "silence"
                | "env"
                | "may"
                | "maxInflight"
                | "retry"
        ) {
            push(
                span,
                scan,
                k,
                &format!("{}: '{}' is the neuron's own: it is written in the neuron's file (2.10)", what, k),
                out,
            );
        }
    }
    let Some(rel) = nv.get("neuron").and_then(|v| v.as_str()).filter(|s| is_literal(s) && !s.is_empty()) else {
        push(span, scan, "neuron", &format!("{}: neuron names a file", what), out);
        return None;
    };
    let Some(dir) = dir else {
        push(
            span,
            scan,
            "neuron",
            &format!("{}: the neuron file '{}' cannot be read from here", what, rel),
            out,
        );
        return None;
    };
    let path = dir.join(rel);
    let Ok(text) = std::fs::read_to_string(&path) else {
        push(span, scan, "neuron", &format!("the neuron file '{}' is missing", rel), out);
        return None;
    };
    let of = match parse(&text) {
        Ok(v) if v.is_obj() => v,
        _ => {
            push(
                span,
                scan,
                "neuron",
                &format!("the neuron file '{}' is not a JSON object", rel),
                out,
            );
            return None;
        }
    };
    let kinds: Vec<&str> = ["run", "serve", "http", "human"].into_iter().filter(|k| of.has(k)).collect();
    if kinds.len() != 1 {
        push(
            span,
            scan,
            "neuron",
            &format!("the neuron file '{}' has exactly one of run, serve, http and human", rel),
            out,
        );
        return None;
    }
    let program = matches!(kinds[0], "run" | "serve");
    // `maxInflight` (2.4): a serve program says its own in `ready`, and a
    // person's queue is the desk's.
    let limited = matches!(kinds[0], "run" | "http");
    // The file's own fields as an inline neuron has them, to be checked below.
    let mut alone: Vec<(String, Value)> = vec![("id".to_string(), Value::Str("a".to_string()))];
    let Value::Obj(entries) = &of else { return None };
    let mut shared = false;
    for (k, v) in entries {
        let k = k.as_str();
        // `share` (2.10, decision 0030): a serve neuron's own, and `true`.
        if k == "share" {
            if kinds[0] != "serve" {
                push(
                    span,
                    scan,
                    "neuron",
                    &format!(
                        "the neuron file '{}': 'share' is for a serve neuron, and this one's kind is {} (2.10)",
                        rel, kinds[0]
                    ),
                    out,
                );
            } else if v.as_bool() != Some(true) {
                push(span, scan, "neuron", &format!("the neuron file '{}': share must be true", rel), out);
            } else {
                shared = true;
            }
            continue;
        }
        let own = matches!(k, "$schema" | "version" | "description" | "timeout" | "silence" | "effect")
            || k == kinds[0]
            || (program && matches!(k, "env" | "cwd" | "may"))
            || (limited && k == "maxInflight")
            // `each` (2.4): how the program's answer goes on, so the neuron's
            // own; a person answers one thing.
            || (kinds[0] != "human" && matches!(k, "each" | "retry"));
        if !own {
            push(
                span,
                scan,
                "neuron",
                &format!("the neuron file '{}': '{}' is not the neuron's own (2.10)", rel, k),
                out,
            );
        } else if k == "$schema" && v.as_str().is_none() {
            push(
                span,
                scan,
                "neuron",
                &format!("the neuron file '{}': $schema must be a string", rel),
                out,
            );
        } else if !matches!(k, "$schema" | "version") {
            alone.push((k.to_string(), v.clone()));
        }
    }
    // The file answers for its own values before the entry is laid over it
    // (2.7): an entry that states an option never hides a bad one.
    let mut found = Vec::new();
    neuron(&Value::Obj(alone), 0, None, scan, span, &mut found);
    for d in &found {
        let why = d.message.strip_prefix("neurons[0] (a): ").unwrap_or(&d.message);
        push(span, scan, "neuron", &format!("the neuron file '{}': {}", rel, why), out);
    }
    // The neuron file's version takes the network file's forms (2.10,
    // decision 0029); the file itself arrived at minor 0.6.
    match of.get("version").map(crate::format::declared) {
        None => push(
            span,
            scan,
            "neuron",
            &format!("the neuron file '{}': version is required", rel),
            out,
        ),
        Some(Err(why)) => push(span, scan, "neuron", &format!("the neuron file '{}': {}", rel, why), out),
        Some(Ok(declared)) => {
            if let Some(why) = declared.refuses("a neuron file", crate::format::NEURON_FILE) {
                push(span, scan, "neuron", &format!("the neuron file '{}': {}", rel, why), out);
            }
            for k in of.keys() {
                // A `share` that is wrong in kind or value is said once, for that.
                if k == "share" && !shared {
                    continue;
                }
                if let Some(why) = declared.refuses(k, crate::format::neuron_file_member(k)) {
                    push(span, scan, "neuron", &format!("the neuron file '{}': {}", rel, why), out);
                }
            }
        }
    }
    if !found.is_empty() {
        return None; // nothing to narrow from
    }
    // Narrowing: the entry may ask for less than the file gives, never more.
    let wider = |thing: String| {
        format!(
            "{}: {} is wider than the neuron's own ('{}'): the entry that names a neuron may only narrow it (2.10)",
            what, thing, rel
        )
    };
    let limit = of.get("timeout").and_then(|v| v.as_u64()).unwrap_or(30_000);
    if let Some(t) = nv.get("timeout").and_then(|v| v.as_u64()) {
        if t > limit {
            push(span, scan, "timeout", &wider(format!("timeout {} (over {})", t, limit)), out);
        }
    }
    // `silence` (2.4) says the program answers while it works, which only its
    // own file can say: an entry may lower it and not add it.
    if let Some(mine) = nv.get("silence").and_then(|v| v.as_u64()) {
        match of.get("silence").and_then(|v| v.as_u64()) {
            Some(theirs) if mine > theirs => push(span, scan, "silence", &wider(format!("silence {} (over {})", mine, theirs)), out),
            None => push(
                span,
                scan,
                "silence",
                &wider(format!("silence {} (the file has no silence)", mine)),
                out,
            ),
            _ => {}
        }
    }
    if nv.has("maxInflight") && !limited {
        push(
            span,
            scan,
            "maxInflight",
            &format!(
                "{}: 'maxInflight' is an option of run, http and network neurons, and '{}' is a {} neuron",
                what, rel, kinds[0]
            ),
            out,
        );
    }
    // A file that states no limit has none, so any limit on the entry
    // narrows it.
    if let (Some(mine), Some(theirs)) = (
        nv.get("maxInflight").and_then(|v| v.as_u64()),
        of.get("maxInflight").and_then(|v| v.as_u64()),
    ) {
        if mine > theirs {
            push(
                span,
                scan,
                "maxInflight",
                &wider(format!("maxInflight {} (over {})", mine, theirs)),
                out,
            );
        }
    }
    // `retry` (2.4) is the neuron's own: the entry may lower `times`, and
    // nothing else. A file without it retries nothing, so there is nothing
    // to lower.
    if let Some(mine) = nv.get("retry") {
        let times = mine.get("times").and_then(|v| v.as_u64());
        let theirs = of.get("retry").and_then(|r| r.get("times")).and_then(|v| v.as_u64());
        if mine.has("wait") {
            push(
                span,
                scan,
                "retry",
                &format!(
                    "{}: the wait of 'retry' is the neuron's own: the entry that names a neuron may only lower its times (2.10)",
                    what
                ),
                out,
            );
        }
        match (times, theirs) {
            (Some(t), Some(limit)) if t > limit => push(span, scan, "retry", &wider(format!("retry times {} (over {})", t, limit)), out),
            (Some(t), None) => push(
                span,
                scan,
                "retry",
                &wider(format!("retry times {} (the file has no retry)", t)),
                out,
            ),
            _ => {}
        }
    }
    for key in ["env", "may"] {
        if nv.has(key) && !program {
            push(
                span,
                scan,
                key,
                &format!(
                    "{}: '{}' narrows a program's, and '{}' is not a run or serve neuron",
                    what, key, rel
                ),
                out,
            );
        }
    }
    // `args` adds to a command: a non-empty array of literal strings, and
    // only where the file has a command to add to.
    let mut args: Vec<Value> = Vec::new();
    if let Some(av) = nv.get("args") {
        match av.as_arr() {
            _ if !program => push(
                span,
                scan,
                "args",
                &format!(
                    "{}: 'args' adds to a command, and '{}' is not a run or serve neuron: it has none (2.10)",
                    what, rel
                ),
                out,
            ),
            Some(items) if !items.is_empty() && items.iter().all(|x| x.as_str().is_some_and(is_literal)) => {
                args = items.to_vec();
            }
            _ => push(
                span,
                scan,
                "args",
                &format!("{}: args must be a non-empty array of literal strings", what),
                out,
            ),
        }
    }
    let strings = |v: Option<&Value>| -> Vec<String> {
        v.and_then(|v| v.as_arr())
            .map(|items| items.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
            .unwrap_or_default()
    };
    let theirs = strings(of.get("env"));
    for name in strings(nv.get("env")) {
        if !theirs.contains(&name) {
            push(span, scan, "env", &wider(format!("env '{}'", name)), out);
        }
    }
    if let Some(mine) = nv.get("may") {
        for member in MAY_MEMBERS {
            let listed = strings(of.get("may").and_then(|m| m.get(member)));
            for v in strings(mine.get(member)) {
                if !listed.contains(&v) {
                    push(span, scan, "may", &wider(format!("may {} '{}'", member, v)), out);
                }
            }
        }
    }
    if out.len() != before {
        return None;
    }
    // The entry answers for its own values too: a neuron of the file's kind
    // with what the entry states and nothing of the file's options.
    if let Value::Obj(entries) = nv {
        let mut alone: Vec<(String, Value)> = entries.iter().filter(|(k, _)| k != "neuron" && k != "args").cloned().collect();
        alone.extend(of.get(kinds[0]).map(|v| (kinds[0].to_string(), v.clone())));
        // How long `timeout` may be depends on the file's `silence` (2.4).
        if !nv.has("silence") {
            alone.extend(of.get("silence").map(|v| ("silence".to_string(), v.clone())));
        }
        neuron(&Value::Obj(alone), i, None, scan, span, out);
        if out.len() != before {
            return None;
        }
    }
    // The neuron, inline: the file's own, then the entry's on top.
    let mut merged: Vec<(String, Value)> = Vec::new();
    if let Value::Obj(entries) = &of {
        merged.extend(
            entries
                .iter()
                .filter(|(k, _)| !matches!(k.as_str(), "$schema" | "version"))
                .cloned(),
        );
    }
    if let Value::Obj(entries) = nv {
        for (k, v) in entries.iter().filter(|(k, _)| k != "neuron" && k != "args") {
            match merged.iter_mut().find(|(mk, _)| mk == k) {
                // The entry's `times` in the file's `retry`: its wait stays.
                Some((_, Value::Obj(own))) if k == "retry" => {
                    if let (Some(slot), Some(times)) = (own.iter_mut().find(|(f, _)| f == "times"), v.get("times")) {
                        slot.1 = times.clone();
                    }
                }
                Some(slot) => slot.1 = v.clone(),
                None => merged.push((k.clone(), v.clone())),
            }
        }
    }
    let mut share = None;
    if shared {
        // One process has one command: the entry's `args` ride on its signal
        // lines instead (3.2). `merged` has no `share`: the file's value is
        // taken out above, and the neuron it describes is a plain serve.
        merged.retain(|(k, _)| k != "share");
        let file = std::fs::canonicalize(&path).unwrap_or_else(|_| std::path::absolute(&path).unwrap_or(path.clone()));
        let args = args.iter().filter_map(|a| a.as_str().map(str::to_string)).collect();
        share = Some(Share {
            file: file.to_string_lossy().to_string(),
            args,
        });
    } else if !args.is_empty() {
        // Appended, after the file's own arguments.
        if let Some((_, Value::Arr(command))) = merged.iter_mut().find(|(k, _)| k == kinds[0]) {
            command.extend(args);
        }
    }
    let absolute = of.get("cwd").and_then(|v| v.as_str()).is_some_and(|c| Path::new(c).is_absolute());
    if program {
        // The file's relative paths are relative to the file's own directory,
        // so the working directory is written whole.
        let own = of.get("cwd").and_then(|v| v.as_str()).unwrap_or(".");
        let base = path.parent().map(Path::to_path_buf).unwrap_or_default().join(own);
        let whole = std::path::absolute(&base).unwrap_or(base).to_string_lossy().to_string();
        merged.retain(|(k, _)| k != "cwd");
        merged.push(("cwd".to_string(), Value::Str(whole)));
    }
    Some((Value::Obj(merged), absolute, share))
}

fn neuron(nv: &Value, i: usize, dir: Option<&Path>, scan: &Scan, span: Span, out: &mut Vec<Diag>) -> Node {
    if !nv.is_obj() {
        push(span, scan, "neurons", &format!("neurons[{}] is not an object", i), out);
        return empty_node(Kind::Source);
    }
    if nv.has("neuron") {
        // Named by its own file (2.10): from here on it is the neuron the
        // file describes, checked as any inline neuron is.
        // Its settings are read beside its own file (decision 0022, point 6).
        let own_dir = nv.get("neuron").and_then(|v| v.as_str()).map(|rel| {
            let file = dir.map(|d| d.join(rel)).unwrap_or_else(|| PathBuf::from(rel));
            let parent = file.parent().map(Path::to_path_buf).unwrap_or_default();
            std::path::absolute(&parent).unwrap_or(parent)
        });
        let said_before = out.len();
        return match neuron_of_file(nv, i, dir, scan, span, out) {
            Some((inline, absolute, share)) => {
                // The inline form is checked against its own file's settings,
                // not the network's: the network's directory is not offered.
                let mut node = neuron(&inline, i, None, scan, span, out);
                if let Some(d) = &own_dir {
                    settings_checked(d, &node, scan, span, out);
                }
                node.settings_dir = own_dir;
                node.cwd_absolute = absolute;
                node.share = share;
                node
            }
            // Refused, and why is said. What the entry states of the graph is
            // kept, or the rules on budgets and cycles would miss it here.
            None => {
                let mut node = empty_node(Kind::Run(Vec::new()));
                node.id = nv.get("id").and_then(|v| v.as_str()).filter(|s| is_id(s)).unwrap_or("").to_string();
                // The entry's id is said here too, as an inline neuron's is: a
                // file refused before its neuron was read does not hide it
                // (issue #91). Once, if reading it said it already.
                let bad_id = format!("neurons[{}]: id is missing or not an id", i);
                if node.id.is_empty() && !out[said_before..].iter().any(|d| d.message == bad_id) {
                    push(span, scan, "id", &bad_id, out);
                }
                node.opts.max_hops = nv.get("maxHops").and_then(|v| v.as_u64());
                // A counted entry stays counted (refused, 0), so its links
                // are not judged a second time (2.11).
                if nv.has("count") {
                    node.opts.count = Some(0);
                }
                node.opts.cost = nv
                    .get("cost")
                    .and_then(|x| units(x, "cost", scan, span, span, "cost", &mut Vec::new()));
                node
            }
        };
    }
    let id = match nv.get("id") {
        Some(Value::Str(s)) if is_id(s) => s.clone(),
        _ => {
            push(span, scan, "id", &format!("neurons[{}]: id is missing or not an id", i), out);
            String::new()
        }
    };
    let what = format!("neurons[{}] ({})", i, id);
    let desc = match nv.get("description") {
        None | Some(Value::Str(_)) => nv.get("description").and_then(|d| d.as_str()).unwrap_or("").to_string(),
        Some(_) => {
            push(span, scan, "description", &format!("{}: description must be a string", what), out);
            String::new()
        }
    };
    // `at` (decision 0011): three finite numbers, for a drawing. Kept on the
    // node and read by nothing that routes.
    let at = match nv.get("at") {
        None => None,
        Some(Value::Arr(xs)) if xs.len() == 3 => {
            let nums: Vec<f64> = xs
                .iter()
                .filter_map(|x| match x {
                    Value::Int(n) => Some(*n as f64),
                    Value::Float(f) => Some(f.get()),
                    _ => None,
                })
                .filter(|f| f.is_finite() && f.abs() <= 1_000_000.0)
                .collect();
            if nums.len() == 3 {
                Some([nums[0], nums[1], nums[2]])
            } else {
                push(
                    span,
                    scan,
                    "at",
                    &format!("{}: at is three numbers from -1000000 to 1000000", what),
                    out,
                );
                None
            }
        }
        Some(_) => {
            push(span, scan, "at", &format!("{}: at is three numbers [x, y, z]", what), out);
            None
        }
    };
    let kind_key = ["source", "run", "serve", "http", "human", "network"]
        .iter()
        .find(|k| nv.has(k))
        .copied()
        .unwrap_or("");
    if ids_of_kind(nv) != 1 {
        push(span, scan, "id", &format!("{}: a neuron has exactly one kind field", what), out);
    }
    let kind = match nv.get("network") {
        Some(v @ Value::Obj(_)) if kind_key == "network" => Kind::Team(team(v, &what, dir, scan, span, out)),
        _ => kind_value(nv, kind_key, scan, span, &what, out),
    };
    let is_source = matches!(kind, Kind::Source);
    if is_source {
        // Only a source: no options at all beyond id and description.
        for k in nv.keys() {
            if !matches!(k, "id" | "description" | "at" | "source") {
                push(span, scan, k, &format!("{}: option '{}' is not allowed on a source", what, k), out);
            }
        }
        return Node {
            id,
            desc,
            at,
            kind,
            opts: Opts::default(),
            settings_dir: None,
            cwd_absolute: false,
            copy_of: None,
            share: None,
        };
    }
    let is_network = matches!(kind, Kind::Network(_) | Kind::Team(_));
    let is_command = matches!(kind, Kind::Run(_) | Kind::Serve(_));
    for k in nv.keys() {
        if matches!(
            k,
            "id" | "description" | "at" | "source" | "run" | "serve" | "http" | "human" | "network"
        ) {
            continue;
        }
        let allowed = match k {
            "threshold" | "within" => !is_network,
            "maxHops" | "timeout" | "cost" => true,
            "silence" => matches!(kind, Kind::Serve(_)),
            "claims" => is_command,
            "effect" => true,
            "env" | "cwd" => is_command,
            "may" => is_command || is_network,
            "maxInflight" => is_network || matches!(kind, Kind::Run(_) | Kind::Http(_)),
            "each" | "retry" => is_network || matches!(kind, Kind::Run(_) | Kind::Serve(_) | Kind::Http(_)),
            "gather" | "count" => matches!(kind, Kind::Run(_) | Kind::Serve(_) | Kind::Http(_)),
            _ => false,
        };
        if k == "share" {
            push(
                span,
                scan,
                k,
                &format!(
                    "{}: 'share' is written in a serve neuron's own file, not on a neuron of the network file (2.10)",
                    what
                ),
                out,
            );
        } else if !allowed {
            push(span, scan, k, &format!("{}: option '{}' is not allowed here", what, k), out);
        }
    }
    let mut opts = Opts::default();
    for (key, min, which) in [("threshold", 1u64, 0), ("maxHops", 0, 1)] {
        if let Some(x) = nv.get(key) {
            match x.as_u64() {
                Some(n) if n >= min => {
                    match which {
                        0 => opts.threshold = Some(n),
                        _ => opts.max_hops = Some(n),
                    };
                }
                _ => push(span, scan, key, &format!("{}: {} is an integer at least {}", what, key, min), out),
            }
        }
    }
    if let Some(x) = nv.get("within") {
        match x.as_u64() {
            Some(n) if (1..=WEEK_MS).contains(&n) => opts.within = Some(n),
            _ => push(
                span,
                scan,
                "within",
                &format!(
                    "{}: within is an integer ms from 1 to 604800000 (a week: a held input may wait for the longest call, decision 0042)",
                    what
                ),
                out,
            ),
        }
        if opts.threshold.is_none() && !matches!(nv.get("gather"), Some(x) if x.as_bool() == Some(true)) {
            push(
                span,
                scan,
                "within",
                &format!("{}: within is allowed only with threshold or gather", what),
                out,
            );
        }
    }
    if let Some(x) = nv.get("timeout") {
        // How long a call may run, by what else would notice that it hangs
        // (2.4, decision 0042).
        let (cap, cap_label) = match kind {
            Kind::Serve(_) if nv.has("silence") => (WEEK_MS, "at most 604800000 (a week) on a serve neuron with silence"),
            Kind::Serve(_) => (
                3_600_000,
                "at most 3600000 (an hour) on a serve neuron without silence, and 604800000 (a week) with it",
            ),
            Kind::Network(_) | Kind::Team(_) => (WEEK_MS, "at most 604800000 (a week) on network"),
            Kind::Human => (DAY_MS, "at most 86400000 (a day) on human"),
            _ => (DAY_MS, "at most 86400000 (a day)"),
        };
        match x.as_u64() {
            Some(n) if (1..=cap).contains(&n) => opts.timeout = Some(n),
            _ => push(
                span,
                scan,
                "timeout",
                &format!("{}: timeout is an integer ms at least 1 and {}", what, cap_label),
                out,
            ),
        }
    }
    if let Some(x) = nv.get("silence") {
        match x.as_u64() {
            Some(n) if (1..=3_600_000).contains(&n) => opts.silence = Some(n),
            _ => push(
                span,
                scan,
                "silence",
                &format!("{}: silence is an integer ms from 1 to 3600000 (an hour)", what),
                out,
            ),
        }
    }
    if let Some(x) = nv.get("maxInflight") {
        match x.as_u64() {
            Some(n) if n >= 1 => opts.max_inflight = Some(n),
            _ => push(
                span,
                scan,
                "maxInflight",
                &format!("{}: maxInflight is an integer at least 1", what),
                out,
            ),
        }
    }
    if let Some(x) = nv.get("env") {
        match x.as_arr() {
            Some(items) => {
                let mut seen = HashSet::new();
                for item in items {
                    match item.as_str() {
                        Some(s) if is_env_name(s) && !s.is_empty() => {
                            if !seen.insert(s.to_string()) {
                                push(span, scan, "env", &format!("{}: env names '{}' twice", what, s), out);
                            }
                        }
                        _ => push(span, scan, "env", &format!("{}: env is an array of unique names", what), out),
                    }
                }
                opts.env = items
                    .iter()
                    .filter_map(|x| x.as_str())
                    .filter(|s| is_env_name(s))
                    .map(|s| s.to_string())
                    .collect();
            }
            None => push(span, scan, "env", &format!("{}: env is an array of names", what), out),
        }
    }
    if let Some(x) = nv.get("cwd") {
        match x {
            Value::Str(s) if is_literal(s) => opts.cwd = Some(s.clone()),
            _ => push(span, scan, "cwd", &format!("{}: cwd is a path", what), out),
        }
    }
    if let Some(x) = nv.get("effect") {
        match x.as_bool() {
            Some(true) => opts.effect = true,
            _ => push(span, scan, "effect", &format!("{}: effect is true", what), out),
        }
    }
    if let Some(x) = nv.get("retry") {
        let times = x.get("times").and_then(|v| v.as_u64()).filter(|n| *n >= 1);
        let wait = match x.get("wait") {
            None => Some(0),
            Some(v) => v.as_u64().filter(|n| *n <= 3_600_000),
        };
        let closed = x.is_obj() && x.keys().iter().all(|k| matches!(*k, "times" | "wait"));
        match (times, wait, closed) {
            (Some(times), Some(wait), true) => opts.retry = Some((times, wait)),
            _ => push(
                span,
                scan,
                "retry",
                &format!(
                    "{}: retry is an object of times (an integer at least 1) and, optionally, wait (ms, 0 to 3600000)",
                    what
                ),
                out,
            ),
        }
    }
    if let Some(x) = nv.get("each") {
        match x.as_bool() {
            Some(true) => opts.each = true,
            _ => push(span, scan, "each", &format!("{}: each is true", what), out),
        }
    }
    if let Some(x) = nv.get("gather") {
        match x.as_bool() {
            Some(true) => opts.gather = true,
            _ => push(span, scan, "gather", &format!("{}: gather is true", what), out),
        }
        // A threshold groups every input by trace and sender; a gather, the
        // returns of one answer. One neuron does not do both (decision 0031).
        if opts.threshold.is_some_and(|t| t > 1) {
            push(
                span,
                scan,
                "gather",
                &format!("{}: gather and a threshold above 1 do not go together", what),
                out,
            );
        }
    }
    if let Some(x) = nv.get("cost") {
        let (cost_anchor, cost_probe) = crate::net::anchor_point(scan, (span.0, span.1.min(scan.len())), "cost");
        opts.cost = units(x, &format!("{}: cost", what), scan, cost_anchor, cost_probe, "cost", out);
    }
    if let Some(x) = nv.get("claims") {
        opts.claims = x == &Value::Bool(true);
        if !opts.claims {
            push(span, scan, "claims", &format!("{}: claims is true or left out", what), out);
        } else if !nv.has("cost") {
            push(
                span,
                scan,
                "claims",
                &format!(
                    "{}: claims needs a cost: what a call says it used is taken from what it reserved (10.4)",
                    what
                ),
                out,
            );
        }
    }
    // `count` (2.11, decision 0031): copies of this entry, from 1 to 100,000.
    // A refused `count` (a bad value, or on a kind that has none) is
    // `Some(0)`: the entry is still counted, so its links are judged as a
    // counted entry's, and no later rule speaks of it again.
    if let Some(x) = nv.get("count") {
        let kind_takes = matches!(kind, Kind::Run(_) | Kind::Serve(_) | Kind::Http(_));
        match x.as_u64() {
            Some(n) if kind_takes && (1..=MAX_COUNT).contains(&n) => opts.count = Some(n),
            Some(n) if !kind_takes && (1..=MAX_COUNT).contains(&n) => opts.count = Some(0),
            _ => {
                if kind_takes {
                    push(
                        span,
                        scan,
                        "count",
                        &format!("{}: count is an integer from 1 to {}", what, MAX_COUNT),
                        out,
                    );
                }
                opts.count = Some(0);
            }
        }
    }
    if let Some(x) = nv.get("may") {
        opts.may = Some(may(x, &what, scan, span, out));
    }
    let node = Node {
        id,
        desc,
        at,
        kind,
        cwd_absolute: opts.cwd.as_deref().is_some_and(|c| Path::new(c).is_absolute()),
        opts,
        settings_dir: None,
        copy_of: None,
        share: None,
    };
    if let Some(d) = dir {
        settings_checked(d, &node, scan, span, out);
    }
    if let Kind::Team(team) = &node.kind {
        team_rules(&node, team, scan, span, out);
    }
    node
}

/// A `network` that is an object (2.12): `helpers`, the approved list's file,
/// and `most`. The list is read here, and each helper is the neuron its own
/// file describes, as an entry of a network file that names it would be.
fn team(v: &Value, what: &str, dir: Option<&Path>, scan: &Scan, span: Span, out: &mut Vec<Diag>) -> Team {
    let mut say = |why: String| push(span, scan, "network", &format!("{what}: {why}"), out);
    let mut team = Team {
        file: String::new(),
        most: 0,
        dir: PathBuf::new(),
        files: Vec::new(),
        helpers: Default::default(),
    };
    for k in v.keys() {
        if !matches!(k, "helpers" | "most") {
            say(format!("network has no member '{k}'"));
        }
    }
    match v.get("most").and_then(|x| x.as_u64()) {
        Some(n) if (1..=MOST_HELPERS).contains(&n) => team.most = n,
        _ => say(format!("network.most is an integer from 1 to {MOST_HELPERS}")),
    }
    let Some(rel) = v.get("helpers").and_then(|x| x.as_str()).filter(|s| is_literal(s) && !s.is_empty()) else {
        say("network.helpers names a file".into());
        return team;
    };
    team.file = rel.to_string();
    let Some(dir) = dir else {
        say(format!("the helpers file '{rel}' cannot be read from here"));
        return team;
    };
    let path = normalized_path(&dir.join(rel));
    team.dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
    team.files.push(path.clone());
    let Ok(text) = std::fs::read_to_string(&path) else {
        say(format!("the helpers file '{rel}' is missing"));
        return team;
    };
    let list = match parse(&text) {
        Ok(v) if v.is_obj() => v,
        _ => {
            say(format!("the helpers file '{rel}' is not a JSON object"));
            return team;
        }
    };
    for k in list.keys() {
        if !matches!(k, "$schema" | "version" | "description" | "helpers") {
            say(format!("the helpers file '{rel}': unknown field '{k}'"));
        }
    }
    for k in ["$schema", "description"] {
        if list.get(k).is_some_and(|v| v.as_str().is_none()) {
            say(format!("the helpers file '{rel}': {k} must be a string"));
        }
    }
    match list.get("version").map(crate::format::declared) {
        None => say(format!("the helpers file '{rel}': version is required")),
        Some(Err(why)) => say(format!("the helpers file '{rel}': {why}")),
        Some(Ok(says)) => {
            if let Some(why) = says.refuses("a helpers file", crate::format::HELPERS_FILE) {
                say(format!("the helpers file '{rel}': {why}"));
            }
        }
    }
    let Some(Value::Obj(entries)) = list.get("helpers").filter(|h| !h.keys().is_empty()) else {
        say(format!(
            "the helpers file '{rel}': helpers is an object that names one helper at least"
        ));
        return team;
    };
    let mut helpers = Vec::new();
    for (i, (name, entry)) in entries.iter().enumerate() {
        let mut say = |why: String| push(span, scan, "network", &format!("{what}: the helper '{name}' {why}"), out);
        if !is_id(name) {
            say("has a name that is not an id".into());
            continue;
        }
        let Value::Obj(members) = entry else {
            say("is not an object".into());
            continue;
        };
        if let Some((k, _)) = members.iter().find(|(k, _)| !matches!(k.as_str(), "neuron" | "cost" | "claims")) {
            say(format!("may not say '{k}': only neuron, cost and claims"));
            continue;
        }
        if !entry.has("neuron") {
            say("names no neuron file".into());
            continue;
        }
        if let Some(own) = entry.get("neuron").and_then(|v| v.as_str()) {
            team.files.push(normalized_path(&team.dir.join(own)));
        }
        let mut inline = vec![("id".to_string(), Value::Str(name.clone()))];
        inline.extend(members.iter().cloned());
        let mut found = Vec::new();
        let node = neuron(&Value::Obj(inline), i, Some(&team.dir), &Scan::new(""), NONE_SPAN, &mut found);
        for d in found {
            let bare = d.message.strip_prefix(&format!("neurons[{i}] ({name}): ")).unwrap_or(&d.message);
            push(span, scan, "network", &format!("{what}: the helper '{name}': {bare}"), out);
        }
        if matches!(node.kind, Kind::Serve(_)) {
            let why = "is a serve neuron: a helper is a run, http or human neuron (2.12)";
            push(span, scan, "network", &format!("{what}: the helper '{name}' {why}"), out);
        }
        helpers.push(node);
    }
    team.helpers = std::sync::Arc::new(helpers);
    team
}

/// What a team neuron owes its list, as a composed neuron owes its file: it
/// covers the helpers' `may` and `effect` (2.7, 11.5), and with a `cost` every
/// helper costs something it names (10.1).
fn team_rules(node: &Node, team: &Team, scan: &Scan, span: Span, out: &mut Vec<Diag>) {
    let list = Network {
        budget: node.opts.cost.clone(),
        nodes: team.helpers.to_vec(),
        ..empty_network()
    };
    if let Some(why) = may_fold_error(node, &list).or_else(|| effect_fold_error(node, &list)) {
        push(span, scan, "network", &why, out);
    }
    let mut found = Vec::new();
    check_budget(&list, &Scan::new(""), &mut found);
    for d in found {
        push(span, scan, "network", &format!("the helpers of '{}': {}", node.id, d.message), out);
    }
}

/// A plan that a team neuron was given and may run: which helper each neuron
/// is, by its place on the list, with what the plan says of it.
pub struct Plan {
    pub net: Network,
    pub helpers: Vec<usize>,
    pub input: Value,
}

/// Judges a team neuron's input (2.12): `{"network": a plan, "input": any}`.
/// The plan names helpers of the list and arranges them. Nothing in it can add
/// a program, a permission or money, so any other field is refused by name.
///
/// The refusal quotes a text nobody vouches for, so it is kept short and plain.
pub fn plan(team: &Team, input: &Value) -> Result<Plan, String> {
    let plain = |c: char| if c.is_control() { ' ' } else { c };
    judged(team, input).map_err(|why| why.chars().take(300).map(plain).collect())
}

fn judged(team: &Team, input: &Value) -> Result<Plan, String> {
    let only = |v: &Value, keys: &[&str], who: &str| match v.keys().iter().find(|k| !keys.contains(k)) {
        Some(k) => Err(format!("{who} may not say '{k}'")),
        None => Ok(()),
    };
    // A person's yes to a plan comes as text (3.4), so text that holds the same
    // JSON is the same input (decision 0051).
    let read = input.as_str().and_then(|text| crate::json::parse(text).ok());
    let input = read.as_ref().unwrap_or(input);
    let (Value::Obj(_), Some(said), Some(given)) = (input, input.get("network"), input.get("input")) else {
        return Err("the input of a team is an object with network and input".into());
    };
    only(input, &["network", "input"], "the input of a team")?;
    if !said.is_obj() {
        return Err("the plan is not an object".into());
    }
    only(
        said,
        &["$schema", "version", "name", "description", "neurons", "links", "entry", "exit"],
        "a plan",
    )?;
    let Some(neurons) = said.get("neurons").and_then(|v| v.as_arr()) else {
        return Err("a plan has neurons".into());
    };
    if neurons.len() as u64 > team.most {
        return Err(format!("the plan has {} neurons, and the most is {}", neurons.len(), team.most));
    }
    let mut helpers = Vec::new();
    let mut inline = Vec::new();
    for (i, n) in neurons.iter().enumerate() {
        let who = match n.get("id").and_then(|v| v.as_str()) {
            Some(id) => format!("'{}'", id.chars().take(64).collect::<String>()),
            None => format!("neurons[{i}]"),
        };
        let Value::Obj(members) = n else {
            return Err(format!("{who} is not an object"));
        };
        only(
            n,
            &["id", "description", "at", "helper", "threshold", "within", "gather", "maxHops"],
            &format!("{who} of a plan"),
        )?;
        let Some(name) = n.get("helper").and_then(|v| v.as_str()) else {
            return Err(format!("{who} names no helper"));
        };
        let Some(at) = team.helpers.iter().position(|h| h.id == name) else {
            let name: String = name.chars().take(64).collect();
            return Err(format!("{who} names '{name}', which is not on the approved list"));
        };
        // The rules on options by kind are those of any neuron of that kind.
        let kind = match team.helpers[at].kind {
            Kind::Http(_) => ("http", Value::Str("http://helper".into())),
            Kind::Human => ("human", Value::Bool(true)),
            _ => ("run", Value::Arr(vec![Value::Str("helper".into())])),
        };
        let mut one: Vec<(String, Value)> = members.iter().filter(|(k, _)| k != "helper").cloned().collect();
        one.push((kind.0.to_string(), kind.1));
        inline.push(Value::Obj(one));
        helpers.push(at);
    }
    let mut file = vec![];
    if let Value::Obj(members) = said {
        file.extend(members.iter().filter(|(k, _)| k != "neurons").cloned());
    }
    if !said.has("version") {
        file.push(("version".into(), Value::Str(crate::format::highest())));
    }
    file.push(("neurons".into(), Value::Arr(inline)));
    // Whoever wrote the plan is not trusted with the engine's time, and it has
    // one thread: links are judged one by one up to the first that is wrong, so
    // the rules below, which find every error and where it is, see few.
    let ids: HashSet<&str> = neurons.iter().filter_map(|n| n.get("id")?.as_str()).collect();
    let mut pairs = HashSet::new();
    for (i, l) in said.get("links").and_then(|v| v.as_arr()).into_iter().flatten().enumerate() {
        let end = |k: &str| l.get(k).and_then(|v| v.as_str()).filter(|id| ids.contains(id));
        let (Some(from), Some(to)) = (end("from"), end("to")) else {
            return Err(format!("links[{i}] of the plan does not join two of its neurons"));
        };
        if !pairs.insert((from, to)) {
            return Err(format!("links[{i}] of the plan is there twice"));
        }
        only(l, &["from", "to", "label"], &format!("links[{i}] of a plan"))?;
    }
    let mut found = Vec::new();
    let mut net = check_value(&Value::Obj(file), None, true, &Scan::new(""), &mut found);
    if let Some(d) = found.iter().find(|d| d.error) {
        return Err(format!("the plan is not valid: {}", d.message));
    }
    for (n, &at) in net.nodes.iter_mut().zip(&helpers) {
        let h = &team.helpers[at];
        let mine = std::mem::take(&mut n.opts);
        n.kind = h.kind.clone();
        n.opts = Opts {
            threshold: mine.threshold,
            within: mine.within,
            gather: mine.gather,
            max_hops: mine.max_hops,
            ..h.opts.clone()
        };
    }
    Ok(Plan {
        net,
        helpers,
        input: given.clone(),
    })
}

/// `host:port` (2.4): lower-case letters, digits, dots and hyphens, starting
/// and ending with a letter or digit, at most 253; then a port from 1 to 65535
/// with no leading zero. For this computer, `localhost` or `127.0.0.1`, the
/// port may be `*`, any (decision 0050).
fn is_host_port(s: &str) -> bool {
    let Some((host, port)) = s.rsplit_once(':') else { return false };
    let edge = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    if port == "*" {
        return matches!(host, "localhost" | "127.0.0.1");
    }
    let host_ok = !host.is_empty()
        && host.len() <= 253
        && host.chars().all(|c| edge(c) || c == '.' || c == '-')
        && host.chars().next().is_some_and(edge)
        && host.chars().last().is_some_and(edge);
    let port_ok = !port.is_empty()
        && port.len() <= 5
        && !port.starts_with('0')
        && port.chars().all(|c| c.is_ascii_digit())
        && port.parse::<u32>().is_ok_and(|p| p <= 65_535);
    host_ok && port_ok
}

/// A `may` (2.4): a closed object of `connect`, `listen`, `read` and `write`,
/// each an array of unique literal strings; the first two hold `host:port`,
/// the last two paths that are not empty. The diagnostics sit at `may`.
fn may(v: &Value, what: &str, scan: &Scan, span: Span, out: &mut Vec<Diag>) -> May {
    let mut m = May::default();
    let Value::Obj(entries) = v else {
        push(span, scan, "may", &format!("{}: may is an object", what), out);
        return m;
    };
    for (member, items) in entries {
        if !MAY_MEMBERS.contains(&member.as_str()) {
            push(span, scan, "may", &format!("{}: may has no member '{}'", what, member), out);
            continue;
        }
        let Some(items) = items.as_arr() else {
            push(span, scan, "may", &format!("{}: may.{} is an array of strings", what, member), out);
            continue;
        };
        let mut seen: Vec<String> = Vec::new();
        for item in items {
            let Some(s) = item.as_str().filter(|s| is_literal(s)) else {
                push(
                    span,
                    scan,
                    "may",
                    &format!("{}: may.{} is an array of literal strings", what, member),
                    out,
                );
                continue;
            };
            let net = matches!(member.as_str(), "connect" | "listen");
            if net && !is_host_port(s) {
                push(
                    span,
                    scan,
                    "may",
                    &format!("{}: may.{}: '{}' is not host:port", what, member, s),
                    out,
                );
            } else if !net && s.is_empty() {
                push(span, scan, "may", &format!("{}: may.{}: a path is not empty", what, member), out);
            }
            if seen.iter().any(|x| x == s) {
                push(span, scan, "may", &format!("{}: may.{} names '{}' twice", what, member, s), out);
            } else {
                seen.push(s.to_string());
            }
        }
        *m.member_mut(member) = seen;
    }
    m
}

/// How many kind fields the neuron carries.
fn ids_of_kind(nv: &Value) -> usize {
    ["source", "run", "serve", "http", "human", "network"]
        .iter()
        .filter(|k| nv.has(k))
        .count()
}

/// A neuron's settings file (decision 0022, point 6) must read: one that
/// cannot be read is an error, and so is a line that is not `NAME=value`, named
/// by its file and line and never its text.
fn settings_checked(dir: &Path, node: &Node, scan: &Scan, span: Span, out: &mut Vec<Diag>) {
    if !matches!(node.kind, Kind::Run(_) | Kind::Serve(_)) {
        return;
    }
    if let Err(bad) = crate::settings::for_names(dir, &node.opts.env) {
        push(span, scan, "env", &format!("neuron {}: its settings file {}", node.id, bad), out);
    }
}

fn empty_node(kind: Kind) -> Node {
    Node {
        id: String::new(),
        desc: String::new(),
        at: None,
        kind,
        opts: Opts::default(),
        settings_dir: None,
        cwd_absolute: false,
        copy_of: None,
        share: None,
    }
}

/// A kind's value: `source`/`human` true, a command an array, `http` an
/// `http(s)://...` string, `network` a name. The diagnostics sit at the kind's
/// field (2.7's closed schema).
fn kind_value(nv: &Value, field: &str, scan: &Scan, span: Span, what: &str, out: &mut Vec<Diag>) -> Kind {
    let kind_span = match scan.token(span.0, span.1.min(scan.len()), field) {
        Some(t) => (t, span.1),
        None => span,
    };
    let Some(v) = nv.get(field) else {
        return Kind::Source; // zero kind fields: counted above
    };
    match (field, v) {
        ("source", Value::Bool(true)) => Kind::Source,
        ("human", Value::Bool(true)) => Kind::Human,
        ("run", _) => Kind::Run(command(v, scan, kind_span, field, what, out)),
        ("serve", _) => Kind::Serve(command(v, scan, kind_span, field, what, out)),
        ("http", Value::Str(s)) if is_literal(s) && (s.starts_with("http://") || s.starts_with("https://")) => Kind::Http(s.clone()),
        ("network", Value::Str(s)) if is_literal(s) => Kind::Network(s.clone()),
        _ => {
            push(kind_span, scan, field, &format!("{}: bad {} value", what, field), out);
            if field == "run" {
                Kind::Run(Vec::new())
            } else if field == "serve" {
                Kind::Serve(Vec::new())
            } else if field == "http" {
                Kind::Http(String::new())
            } else if field == "network" {
                Kind::Network(String::new())
            } else {
                Kind::Source
            }
        }
    }
}

/// The rules of entries that share a process (2.10, decision 0030 step 3): what
/// shapes the one process is the file's, or an entry's narrowing of it, and
/// the entries must say the same, so no entry's word is silently the first's.
/// Placement on a peer is the peers file's and is judged when the engine
/// plants the network. The refusal names the entries, once for each entry
/// that differs from the first of its file.
fn share_rules(nodes: &[Node], spans: &[Span], scan: &Scan, out: &mut Vec<Diag>) {
    let mut firsts: HashMap<&str, usize> = HashMap::new();
    for (i, n) in nodes.iter().enumerate() {
        let Some(share) = &n.share else { continue };
        let span = spans.get(i).copied().unwrap_or(NONE_SPAN);
        // The copies of a counted entry are one process: one command.
        if n.opts.count.is_some() && matches!(&n.kind, Kind::Serve(cmd) if cmd.iter().any(|c| c.contains("{i}"))) {
            let why = "its copies share one process, and a {i} in the file's command would make them many (2.10, 2.11)";
            push(span, scan, "count", &format!("neurons[{}] ({}): {}", i, n.id, why), out);
        }
        let Some(&first) = firsts.get(share.file.as_str()) else {
            firsts.insert(share.file.as_str(), i);
            continue;
        };
        let a = &nodes[first];
        let timeout = |n: &Node| n.opts.timeout.unwrap_or(30_000);
        let env = |n: &Node| {
            let mut e = n.opts.env.clone();
            e.sort();
            e
        };
        let may = |n: &Node| n.opts.may.clone().unwrap_or_default();
        let differs = if timeout(a) != timeout(n) {
            "timeout"
        } else if a.opts.silence != n.opts.silence {
            "silence"
        } else if env(a) != env(n) {
            "env"
        } else if may(a) != may(n) {
            "may"
        } else {
            continue;
        };
        let why = format!(
            "shares one process with '{}', and the two differ in {}: entries of one shared process must agree (2.10)",
            a.id, differs
        );
        push(span, scan, "neuron", &format!("neurons[{}] ({}): {}", i, n.id, why), out);
    }
}

/// The rules of a counted entry that need the whole file (2.11): its copies'
/// ids are free and are ids, and it is not what names one neuron (a composed
/// file's `entry` or `exit`, the ground's `deposit.by`).
fn counted_rules(
    nodes: &[Node],
    entry: &Option<String>,
    exit: &Option<String>,
    ground: &Option<Ground>,
    spans: &[Span],
    scan: &Scan,
    out: &mut Vec<Diag>,
) {
    let counted: HashMap<&str, u64> = nodes.iter().filter_map(|n| n.opts.count.map(|c| (n.id.as_str(), c))).collect();
    if counted.is_empty() {
        return;
    }
    // One file declares at most MAX_COUNT neurons by counting, all its
    // counted entries together (2.11).
    let total: u64 = counted.values().sum();
    if total > MAX_COUNT {
        push(
            FILE_SPAN,
            scan,
            "neurons",
            &format!(
                "the counted entries of this file declare {} neurons; at most {} (2.11)",
                total, MAX_COUNT
            ),
            out,
        );
    }
    for (i, n) in nodes.iter().enumerate() {
        let span = spans.get(i).copied().unwrap_or(NONE_SPAN);
        if let Some(c) = n.opts.count.filter(|&c| c > 0 && !n.id.is_empty()) {
            let last = copy_id(&n.id, c - 1);
            if !is_id(&last) {
                push(
                    span,
                    scan,
                    "count",
                    &format!(
                        "neurons[{}] ({}): its copy '{}' is not an id (at most 64 characters)",
                        i, n.id, last
                    ),
                    out,
                );
            }
        }
        // An id that is also a copy's: `<counted>-<number below its count>`.
        for (&cid, &c) in &counted {
            if c == 0 || cid.is_empty() {
                continue;
            }
            let Some(rest) = n.id.strip_prefix(cid).and_then(|r| r.strip_prefix('-')) else {
                continue;
            };
            let is_copy = !rest.is_empty()
                && rest.bytes().all(|b| b.is_ascii_digit())
                && (rest == "0" || !rest.starts_with('0'))
                && rest.parse::<u64>().is_ok_and(|k| k < c);
            if is_copy {
                push(
                    span,
                    scan,
                    "id",
                    &format!("the id '{}' is also a copy of the counted entry '{}' (2.11)", n.id, cid),
                    out,
                );
            }
        }
    }
    for (key, named) in [("entry", entry), ("exit", exit)] {
        if let Some(id) = named.as_deref().filter(|id| counted.contains_key(id)) {
            push(
                FILE_SPAN,
                scan,
                key,
                &format!("{} names '{}', a counted entry: it names one neuron (2.11)", key, id),
                out,
            );
        }
    }
    if let Some(by) = ground.as_ref().and_then(|g| g.deposit.as_ref()).and_then(|d| d.by.as_deref()) {
        if counted.contains_key(by) {
            push(
                FILE_SPAN,
                scan,
                "ground",
                &format!("ground.deposit.by names '{}', a counted entry: it names one neuron (2.11)", by),
                out,
            );
        }
    }
}

fn check_graph(net: &Network, scan: &Scan, out: &mut Vec<Diag>) {
    // A neuron or a link end that is not an id is kept as "" and was said
    // already: the graph says nothing more of it (issue #91), where two of
    // them read as one neuron, a duplicated link and a cycle.
    let ids: HashSet<&str> = net.nodes.iter().map(|n| n.id.as_str()).filter(|id| !id.is_empty()).collect();
    let mut pairs: HashSet<(String, String)> = HashSet::new();
    let link_spans = scan.array_spans("links");
    for (i, l) in net.links.iter().enumerate() {
        let span = link_spans.get(i).copied().unwrap_or(NONE_SPAN);
        if l.from.is_empty() || l.to.is_empty() {
            continue;
        }
        if !ids.contains(l.from.as_str()) || !ids.contains(l.to.as_str()) {
            // Point at the end the file does not have, nearest-id suggestion
            // included (2.7).
            let (unknown, at_key) = if ids.contains(l.from.as_str()) {
                (&l.to, &l.to)
            } else {
                (&l.from, &l.from)
            };
            let near = nearest(&net.nodes, unknown);
            push(
                span,
                scan,
                at_key,
                &format!(
                    "links[{}]: '{}' names a neuron the file does not have (the nearest id is '{}')",
                    i, unknown, near
                ),
                out,
            );
            continue;
        }
        // A group link (2.11): one end names a counted entry (or both, of one count: pairs), and a
        // link to or from a counted entry is a group link.
        let count_of = |id: &str| net.node(id).and_then(|n| n.opts.count);
        // A refused `count` (0) or `group` was said already.
        match (count_of(&l.from), count_of(&l.to), l.group_said) {
            (Some(0), _, _) | (_, Some(0), _) => {}
            // A counted entry paired with itself would link each copy only to itself; all to all is not built (decision 0037).
            (Some(_), Some(_), true) if l.from == l.to => push(
                span,
                scan,
                "to",
                &format!(
                    "links[{}]: a group link from '{}' to itself pairs each copy with itself only; copies reaching each other (all to all) is not built (2.11)",
                    i, l.from
                ),
                out,
            ),
            // Two counted ends are pairs, copy i to copy i, when their counts are equal.
            (Some(a), Some(b), true) if a != b => push(
                span,
                scan,
                "from",
                &format!(
                    "links[{}]: a group link between two counted entries pairs copy i with copy i: '{}' has {} copies, '{}' has {} (2.11)",
                    i, l.from, a, l.to, b
                ),
                out,
            ),
            (Some(c), _, false) | (None, Some(c), false) => {
                let id = if count_of(&l.from).is_some() { &l.from } else { &l.to };
                push(
                    span,
                    scan,
                    if id == &l.from { "from" } else { "to" },
                    &format!(
                        "links[{}]: '{}' is counted ({} copies): its links say \"group\": true (2.11)",
                        i, id, c
                    ),
                    out,
                );
            }
            (None, None, true) if l.group => push(
                span,
                scan,
                "group",
                &format!("links[{}]: group is for a link with a counted end (2.11)", i),
                out,
            ),
            _ => {}
        }
        if let Some(n) = net.node(&l.to) {
            if n.kind == Kind::Source {
                push(span, scan, "to", &format!("links[{}]: a link into the source '{}'", i, l.to), out);
            }
        }
        if !pairs.insert((l.from.clone(), l.to.clone())) {
            push(
                span,
                scan,
                "from",
                &format!("links[{}]: the link {} -> {} is duplicated", i, l.from, l.to),
                out,
            );
        }
    }
}

fn nearest(nodes: &[Node], unknown: &str) -> String {
    let mut best = ("", i64::MAX);
    for n in nodes {
        let d = edit_distance(n.id.as_str(), unknown);
        if d.1 < best.1 {
            best = (n.id.as_str(), d.1);
        }
    }
    best.0.to_string()
}

/// A small Levenshtein distance, only for the nearest-id suggestion.
fn edit_distance(a: &str, b: &str) -> (bool, i64) {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<i64> = (0..=b.len() as i64).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut cur = vec![(i + 1) as i64];
        for (j, cb) in b.iter().enumerate() {
            let cost = if ca == cb { 0 } else { 1 };
            let v = (prev[j] + cost).min(prev[j + 1] + 1).min(cur[j] + 1);
            cur.push(v);
        }
        prev = cur;
    }
    (a.is_empty() || b.is_empty(), prev[b.len()])
}

/// A cycle in which no neuron has maxHops is an error (2.7): after removing
/// every maxHops neuron, a left-over cycle is exactly a cycle that never
/// passes a maxHops neuron. The links block is where the diagnostic points.
fn check_cycles(net: &Network, scan: &Scan, out: &mut Vec<Diag>) {
    let keep: HashSet<&str> = net
        .nodes
        .iter()
        .filter(|n| n.opts.max_hops.is_none() && !n.id.is_empty())
        .map(|n| n.id.as_str())
        .collect();
    if !has_cycle(&keep, net) {
        return;
    }
    push(
        FILE_SPAN,
        scan,
        "links",
        "a cycle in which no neuron has maxHops (every cycle must pass a neuron with maxHops)",
        out,
    );
}

fn has_cycle(keep: &HashSet<&str>, net: &Network) -> bool {
    let mut adj: HashMap<&str, Vec<&str>> = HashMap::new();
    for l in &net.links {
        if keep.contains(l.from.as_str()) && keep.contains(l.to.as_str()) {
            adj.entry(l.from.as_str()).or_default().push(l.to.as_str());
        }
    }
    let mut colour: HashMap<&str, u8> = HashMap::new(); // keyed by the node's name; 1 visiting, 2 done
    fn dfs<'a>(u: &'a str, adj: &HashMap<&'a str, Vec<&'a str>>, colour: &mut HashMap<&'a str, u8>) -> bool {
        if colour.get(u) == Some(&1) {
            return true;
        }
        if colour.get(u) == Some(&2) {
            return false;
        }
        colour.insert(u, 1);
        if let Some(nexts) = adj.get(u) {
            for v in nexts.clone() {
                if dfs(v, adj, colour) {
                    return true;
                }
            }
        }
        colour.insert(u, 2);
        false
    }
    for u in keep {
        if dfs(u, &adj, &mut colour) {
            return true;
        }
    }
    false
}

/// The budget-related errors of 2.7 and 10.1: a cost naming a unit the file's
/// budget lacks, and a non-source neuron without a cost in a file that has a
/// budget (a composed neuron included, 10.5). The diagnostics point at the
/// offending cost's unit, or at the neuron for a cost that is missing.
fn check_budget(net: &Network, scan: &Scan, out: &mut Vec<Diag>) {
    let Some(budget) = &net.budget else { return };
    let neuron_spans = scan.array_spans("neurons");
    for (i, n) in net.nodes.iter().enumerate() {
        if matches!(n.kind, Kind::Source) {
            continue; // a source is never metered (10.1)
        }
        let span = neuron_spans.get(i).copied().unwrap_or(NONE_SPAN);
        let Some(cost) = &n.opts.cost else {
            push(
                span,
                scan,
                "id",
                &format!("a budget requires a cost on every non-source neuron ('{}' has none, 10.1)", n.id),
                out,
            );
            continue;
        };
        for (u, _) in cost {
            if !budget.iter().any(|(bu, _)| bu == u) {
                push(
                    span,
                    scan,
                    u,
                    &format!("the cost of '{}' names the unit '{}' which the file's budget lacks", n.id, u),
                    out,
                );
            }
        }
    }
}

/// The rules a file used as a composed neuron adds (2.6). Each points at the
/// neuron (or the field) it is about.
fn composed_rules(net: &Network, used_as_composed: bool, scan: &Scan, out: &mut Vec<Diag>) {
    if !used_as_composed {
        return;
    }
    let neuron_spans = scan.array_spans("neurons");
    if net.ground.is_some() {
        // 4.5: a composed network's inner file MUST NOT declare a ground;
        // the scope question waits (decision 0012).
        push(FILE_SPAN, scan, "ground", "a composed file declares a ground (4.5)", out);
    }
    if net.source() {
        let first = net.nodes.iter().position(|n| n.kind == Kind::Source).unwrap_or(0);
        let span = neuron_spans.get(first).copied().unwrap_or(NONE_SPAN);
        push(span, scan, "source", "a composed file contains a source", out);
    }
    match (&net.entry, &net.exit) {
        (Some(e), Some(x)) => {
            if net.node(e).is_none() {
                push(
                    FILE_SPAN,
                    scan,
                    "entry",
                    &format!("entry names a neuron the file does not have ('{}')", e),
                    out,
                );
            }
            if net.node(x).is_none() {
                push(
                    FILE_SPAN,
                    scan,
                    "exit",
                    &format!("exit names a neuron the file does not have ('{}')", x),
                    out,
                );
            } else if !net.out(x).is_empty() {
                push(FILE_SPAN, scan, "exit", "exit has outgoing links", out);
            }
        }
        _ => push(FILE_SPAN, scan, "entry", "a composed file must have entry and exit", out),
    }
}
