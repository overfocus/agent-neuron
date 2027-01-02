// The `run` command: one file, one inputs file, real processes (SPEC 9.1's
// command-line form; the answers of the neurons with no outgoing links).
use crate::engine::Engine;
use crate::fixture;
use crate::json::{self, Value};
use crate::net::{NetFiles, Network};
use crate::trace;
use std::io::Write as _;
use std::path::Path;

/// The `--inputs` value that asks for a live run: standard input.
pub const LIVE: &str = "-";

/// The live-stream sink of a run (9.1): each event, in order; never holds the
/// run up. `Send`: an MCP job runs the engine in its own thread, so the sink
/// it gives the engine crosses that thread's boundary.
pub type StreamSink = Box<dyn FnMut(Value) + Send>;

/// One finished run: the answers of the neurons with no outgoing links in
/// their printed form (4.4), the events, and the network's tree (the declared
/// file first, then every composed file it names).
pub struct RunResult {
    pub answers: Vec<String>,
    pub events: Vec<Value>,
    /// How many events the run reported: `events.len()`, except on a live
    /// run, which keeps none.
    pub event_count: u64,
    pub network: Network,
    pub files: NetFiles,
    /// The run-level result (decision 0022) and whether no call ended in an
    /// error or an unknown; `None` unless the run asked for one.
    pub result: Option<(Value, bool)>,
    /// The places a carried ground gave the run (the trace header's `carried`).
    pub carried: usize,
    /// Who is still to be told that the run ended, and whether it ended well:
    /// for the caller, once the answers and the trace are written.
    pub notifier: Option<(crate::notify::Notifier, bool)>,
}

pub struct RunOpts {
    pub inputs: String,
    pub ping_every: u64,
    /// A grants file for the desk (decision 0010): who may answer what.
    pub grants: Option<String>,
    /// A folder for the questions that need a signed answer, and for those
    /// answers (decision 0040).
    pub asks: Option<String>,
    /// The file that keeps this run's name and its questions, so that it can be
    /// started again and take the answers that came meanwhile (decision 0040).
    pub run_file: Option<String>,
    /// A peers file (decision 0013): the machines that execute some of this
    /// run's neurons, and who runs which. Absent: every call is local.
    pub peers: Option<String>,
    /// A confine file (decision 0018): asks for every program of the run to
    /// be held to its neuron's `may`. Absent: nothing is confined.
    pub confine: Option<String>,
    /// The run may start the machines its peers file says how to start
    /// (decision 0052). Starting one may cost money, so it is asked for.
    pub start_machines: bool,
    /// The engine's cap (decision 0021): at most this many level 0 programs
    /// at once, the rest queued. Absent: no cap.
    pub at_once: Option<u64>,
    /// A run-level result is wanted (decision 0022, `--result`).
    pub result: bool,
    /// A journal file (decision 0035, SPEC 4.5.2): the run starts from the ground it
    /// holds and writes its deposits to it. Absent: the ground lives for the run.
    pub journal: Option<String>,
    /// A neuron file that is told when the run needs somebody (decision 0051).
    pub notify: Option<String>,
    /// Whether it is told what a question says, too.
    pub notify_text: bool,
}

/// The inputs file: JSONL entries `{ at, source, payload, replaces?, budget? }`
/// (SPEC 4.1), the shape a fixture's `inputs` entries take.
pub fn read_inputs(path: &str) -> Result<Vec<fixture::Input>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: cannot read ({})", path, e))?;
    let mut inputs = Vec::new();
    for (i, line) in text.lines().enumerate() {
        if crate::json::is_blank(line) {
            continue;
        }
        let v = crate::json::parse(line).map_err(|e| format!("{} line {}: not JSON ({})", path, i + 1, e))?;
        let mut errs = Vec::new();
        let input = fixture::inputs_of(&v, i, &mut errs);
        if !errs.is_empty() {
            return Err(format!("{} line {}: {}", path, i + 1, errs.join("; ")));
        }
        inputs.push(input);
    }
    Ok(inputs)
}

/// One run, on real processes. Time zero is the instant the last serve
/// program said ready (CONFORMANCE 4.2's real analogue); the inputs are then
/// injected `at` ms from it, at real times; the engine returns after the
/// processes are gone (Appendix C), and never before its last event was
/// offered to the stream (9.1). On an engine that refuses (a serve program
/// that never said ready), the start's processes are stopped, silently.
///
/// Returns the run's printed answers — the whole payloads of the neurons with
/// no outgoing links, in the order they happened (4.4), a text payload as its
/// text and the rest as its JSON — the events, and the network's tree.
pub fn run_with_stream(file: &str, opts: &RunOpts, sink: Option<StreamSink>) -> Result<RunResult, String> {
    run_inspected(file, opts, sink, None)
}

/// `run_with_stream`, and an operator's inspection of composed neurons' insides:
/// the instance paths to inspect (SPEC 2.6) and the sink their events go to. A
/// path that names no composed instance refuses the run before it starts.
pub fn run_inspected(
    file: &str,
    opts: &RunOpts,
    sink: Option<StreamSink>,
    inspect: Option<(Vec<String>, StreamSink)>,
) -> Result<RunResult, String> {
    // `--inputs -` is a live run (decision 0020): the injections are read
    // from standard input as they arrive, and none is known in advance.
    let live = opts.inputs == LIVE;
    let inputs = if live { Vec::new() } else { read_inputs(&opts.inputs)? };
    if live && sink.is_none() {
        return Err(
            "cannot run: a live run (--inputs -) needs --stream, and the stream did not open: its events are kept nowhere else".into(),
        );
    }
    // Confinement (decision 0018) fails closed: a run the engine cannot
    // confine is refused before anything else is read or started. The peers it
    // uses are asked at the plant, before anything starts (decision 0047).
    let confine = match &opts.confine {
        None => None,
        Some(c) => {
            crate::confine::Confine::supported().map_err(|e| format!("cannot run: {e}"))?;
            Some(crate::confine::Confine::load(c).map_err(|e| format!("cannot run: {e}"))?)
        }
    };
    let path = Path::new(file);
    // The declaring file's directory is the default working directory of its
    // neurons (SPEC 2.4); a file named bare is resolved against the caller's
    // own working directory before its parent becomes one, because what the
    // spawns chdir to has to exist.
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|e| format!("cannot run: the working directory is unreadable ({})", e))?
            .join(path)
    };
    // The placement is read first: a `network` node placed on a peer is not
    // read by this run (decision 0038).
    let peers = match &opts.peers {
        Some(p) => Some(crate::peers::Peers::load(p).map_err(|e| format!("cannot run: {e}"))?),
        None => None,
    };
    if let (Some(p), Some(file)) = (&peers, &opts.peers) {
        if !opts.start_machines {
            p.starts_nothing()
                .map_err(|e| format!("cannot run: {e}, which may cost money: say --start-machines"))?;
        }
        for l in crate::machines::left(Path::new(file)).0.iter().filter(|l| !l.in_use) {
            crate::host::say(&format!(
                "machine {}: {} was left by a run that is gone, and may cost money. `neuron-engine peers stop {file}` stops it",
                l.peer, l.name
            ));
        }
    }
    let (outer, files) = crate::runner::load_network_tree_placed(&absolute, peers.as_ref()).map_err(|e| e.join("; "))?;
    // The declaring file's directory is the default working directory of its
    // neurons (SPEC 2.4); the engine plants with it.
    let base = absolute
        .parent()
        .map(std::path::Path::to_path_buf)
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    let mut eng = Engine::new_real(inputs, opts.ping_every);
    if opts.asks.is_some() && opts.grants.is_none() {
        return Err("cannot run: --asks needs --grants, which says who signs".into());
    }
    if opts.run_file.is_some() && opts.asks.is_none() {
        return Err("cannot run: --run-file keeps the questions of --asks, and there is no --asks folder".into());
    }
    let mut run_name = None;
    if let Some(g) = &opts.grants {
        let grants = crate::desk::Grants::load(g).map_err(|e| format!("cannot run: the grants {e}"))?;
        let placed = |path: &str| peers.as_ref().is_some_and(|p| p.place(path, false).is_some());
        grants
            .check_against(|path| crate::net::person(&outer, &base, &files, &placed, path).is_some())
            .map_err(|e| format!("cannot run: {e}"))?;
        let signed = grants.signed().map_err(|e| format!("cannot run: {e}"))?;
        match &opts.asks {
            Some(_) if signed.is_empty() => return Err("cannot run: --asks, and the grants list no key to sign an answer with".into()),
            None if !signed.is_empty() => {
                return Err(format!(
                    "cannot run: '{}' takes signed answers only (the grants list keys), and there is no --asks folder for its questions",
                    signed[0]
                ))
            }
            None => {}
            Some(folder) => {
                crate::approval::can_check().map_err(|e| format!("cannot run: signed answers need it, and {e}"))?;
                let network = crate::asks::network(
                    &absolute,
                    files
                        .keys()
                        .chain(outer.team_files())
                        .chain(files.values().flat_map(|f| f.net.team_files())),
                )
                .map_err(|e| format!("cannot run: {e}"))?;
                let uses = match opts.run_file {
                    Some(_) => crate::asks::uses(&outer, &signed).map_err(|e| format!("cannot run: {e}"))?,
                    None => Default::default(),
                };
                let asks = crate::asks::Asks::open(folder, network, signed, grants.people.clone(), opts.run_file.as_deref(), uses)
                    .map_err(|e| format!("cannot run: {e}"))?;
                run_name = Some(asks.run().to_string());
                eng.set_asks(asks);
            }
        }
        eng.set_grants(grants);
    }
    let name = if outer.name.is_empty() {
        path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default()
    } else {
        outer.name.clone()
    };
    let notifier = match &opts.notify {
        None => None,
        Some(file) => {
            let (net, dir, files) = (outer.clone(), base.clone(), files.clone());
            let about = crate::notify::About {
                run: Some(run_name.unwrap_or_else(|| format!("run-{}", crate::desk::random_hex(16)))),
                network: Some(name.clone()),
                text: opts.notify_text,
                describe: Box::new(move |path| crate::net::person(&net, &dir, &files, &|_| false, path).map(|n| n.desc.clone())),
            };
            // Held as the run's programs are, to what its own file lets it touch.
            let confine = opts.confine.as_deref().map(crate::confine::Confine::load).transpose();
            let confine = confine.map_err(|e| format!("cannot run: {e}"))?;
            Some(crate::notify::Notifier::start(file, about, confine).map_err(|e| format!("cannot run: the notifier {e}"))?)
        }
    };
    if let Some(n) = &notifier {
        eng.set_news(n.news());
    }
    if let Some(peers) = peers {
        eng.set_peers(peers);
    }
    if let Some(n) = opts.at_once {
        eng.set_at_once(n);
    }
    if let Some(confine) = confine {
        eng.set_confine(confine);
    }
    if let Some(path) = &opts.journal {
        let journal = crate::journal::Journal::open(path, &outer).map_err(|e| format!("cannot run: {e}"))?;
        eng.use_journal(&journal).map_err(|e| format!("cannot run: {e}"))?;
    }
    if let Err(e) = eng.plant(&outer, &files, Some(&base)) {
        return Err(format!("cannot run: {}", e));
    }
    // The desk's address (decision 0008, Appendix D): one page per run, its
    // token in the query, on the stderr lines (stdout carries the answers).
    if let Some(line) = eng.desk_line() {
        crate::host::say(&line);
    }
    for line in eng.desk_people_lines().into_iter().chain(eng.desk_owner_line()) {
        crate::host::say(&line);
    }
    if let Some((paths, sink)) = inspect {
        eng.set_inspect(&paths, sink).map_err(|e| format!("cannot run: {e}"))?;
    }
    // A run-level result (decision 0022) is folded from the events as they
    // are reported, beside the stream: a live run keeps none to read later.
    let tally = (opts.result || notifier.is_some()).then(|| {
        let leaves = outer
            .nodes
            .iter()
            .filter(|n| !outer.links.iter().any(|l| l.from == n.id))
            .map(|n| n.id.clone())
            .collect();
        std::sync::Arc::new(std::sync::Mutex::new(crate::result::Tally::new(leaves, !live)))
    });
    let sink: Option<StreamSink> = match (&tally, sink) {
        (None, sink) => sink,
        (Some(tally), mut sink) => {
            let tally = tally.clone();
            Some(Box::new(move |ev: Value| {
                if let Ok(mut t) = tally.lock() {
                    t.see(&ev);
                }
                if let Some(s) = &mut sink {
                    s(ev);
                }
            }))
        }
    };
    if let Some(sink) = sink {
        eng.set_stream(sink);
    }
    if let Some(why) = eng.start_serves_err() {
        eng.stop_after_refusal();
        return Err(format!("the engine refused the run: {}", why));
    }
    if live {
        // After the serve programs are up: nothing but the run's own loop
        // reads the queue from here on.
        let post = eng.go_live(Box::new(|answer: &str| {
            let mut out = std::io::stdout();
            let _ = writeln!(out, "{}", answer);
            let _ = out.flush();
        }));
        // Without its reader no input would ever arrive: the run is refused.
        if let Err(why) = crate::host::spawn_thread("live-inputs", move || read_live_inputs(post)) {
            eng.stop_after_refusal();
            return Err(format!("the engine refused the run: {}", why));
        }
    }
    let carried = eng.carried();
    let outcome = eng.run();
    if let Some(why) = &outcome.refused {
        return Err(format!("the engine refused the run: {}", why));
    }
    let result = tally.and_then(|t| {
        let mut t = t.lock().ok()?;
        t.fill(&outcome.whole_answers());
        Some((t.to_value(&name), t.ok()))
    });
    let ended_well = result.as_ref().is_some_and(|(_, ok)| *ok);
    Ok(RunResult {
        notifier: notifier.map(|n| (n, ended_well)),
        result: result.filter(|_| opts.result),
        answers: outcome.printed_answers(),
        event_count: outcome.event_count,
        events: outcome.events,
        network: outer,
        files,
        carried,
    })
}

/// The live producer (decision 0020): one injection per line of standard
/// input, `{source, payload, replaces?, budget?}`, each posted as it is read
/// and injected when the engine takes it. A line that is not an injection is
/// refused to the producer on stderr and the run goes on. `at` is refused: it
/// counts from the start of the run, which a live producer cannot know. When
/// standard input closes, no injection is still to come.
fn read_live_inputs(post: crate::host::Post) {
    use std::io::BufRead as _;
    let refuse = |n: usize, why: String| {
        let _ = writeln!(std::io::stderr(), "refused an injection (line {}): {}", n, why);
    };
    for (i, line) in std::io::stdin().lock().lines().enumerate() {
        let Ok(line) = line else { break };
        if crate::json::is_blank(&line) {
            continue;
        }
        let input = match crate::json::parse(&line)
            .map_err(|e| format!("not JSON ({})", e))
            .and_then(live_input_of)
        {
            Ok(input) => input,
            Err(why) => {
                refuse(i + 1, why);
                continue;
            }
        };
        post.post(crate::host::Ev::Inject(Box::new(input)));
    }
    post.post(crate::host::Ev::InputsClosed);
}

/// One live injection from its JSON object (SPEC 4.1): `{source, payload,
/// replaces?, budget?}`, the shape a live producer writes on standard input
/// and a caller sends a hosted graph as an `inject` line. `at` is refused: it
/// counts from the start of a run, which neither can know.
pub fn live_input_of(v: Value) -> Result<fixture::Input, String> {
    if v.has("at") {
        return Err(
            "`at` counts from the start of a run and belongs to a file of inputs; a live injection is injected when it is read".into(),
        );
    }
    // The shape of an entry of an inputs file, with the instant the engine
    // itself supplies: the moment it takes the injection.
    let v = match v {
        Value::Obj(mut members) => {
            members.push(("at".to_string(), Value::Int(0)));
            Value::Obj(members)
        }
        other => other,
    };
    let mut errs = Vec::new();
    let input = fixture::inputs_of(&v, 0, &mut errs);
    if errs.is_empty() {
        Ok(input)
    } else {
        Err(errs.join("; "))
    }
}

/// One line on stdout. A reader that is gone is an error to report, never a
/// panic (`println!`'s), which would skip the run's cleanup.
pub fn print_line(line: &str) -> std::io::Result<()> {
    use std::io::Write;
    writeln!(std::io::stdout(), "{}", line)
}

/// The answers on stdout, one per line (already the printed form).
pub fn print_answers(answers: &[String]) -> std::io::Result<()> {
    answers.iter().try_for_each(|line| print_line(line))
}

/// The trace file, and the self-check: its events (read back from the disk)
/// are the engine's events, and the stream's lines — when a stream fed the
/// run — are the same events in the same order (the P2 gate; 9.1 says the
/// stream is the trace). The `run` command and the MCP route share it.
pub fn write_trace_checked(
    out: &str,
    events: &[json::Value],
    outer: &Network,
    carried: usize,
    written: Option<&std::sync::Arc<std::sync::Mutex<Vec<String>>>>,
) -> Result<(), String> {
    write_trace_checked_inner(out, events, outer, carried, written, false)
}

/// MCP-managed traces never replace an existing path; the CLI keeps the
/// overwriting writer above.
pub fn write_trace_new_checked(
    out: &str,
    events: &[json::Value],
    outer: &Network,
    carried: usize,
    written: Option<&std::sync::Arc<std::sync::Mutex<Vec<String>>>>,
) -> Result<(), String> {
    write_trace_checked_inner(out, events, outer, carried, written, true)
}

fn write_trace_checked_inner(
    out: &str,
    events: &[json::Value],
    outer: &Network,
    carried: usize,
    written: Option<&std::sync::Arc<std::sync::Mutex<Vec<String>>>>,
    exclusive: bool,
) -> Result<(), String> {
    // `x.json.gz` is named as `x.json` is: the compression is not part of the name.
    let fallback = Path::new(out.strip_suffix(".gz").unwrap_or(out))
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let demo = if outer.name.is_empty() { fallback } else { outer.name.clone() };
    if exclusive {
        trace::write_trace_new(out, outer, &demo, events, carried)?;
    } else {
        trace::write_trace(out, outer, &demo, events, carried)?;
    }
    // The header's `ids` is written with the trace; the read-back carries it
    // whole (the ids the file declares are the ids the run assigned).
    let ids = trace::read_ids(out, usize::MAX)?;
    if !ids.deep_eq(&trace::ids_value()) {
        return Err(format!(
            "the trace self-check failed: the header's ids is {}, the writer writes {}",
            json::write(&ids),
            json::write(&trace::ids_value())
        ));
    }
    let from_trace = trace::read_events(out, usize::MAX)?;
    if from_trace.len() != events.len() {
        return Err(format!(
            "the trace self-check failed: the file holds {} events, the run reported {}",
            from_trace.len(),
            events.len()
        ));
    }
    for (i, (a, b)) in from_trace.iter().zip(events.iter()).enumerate() {
        if !a.deep_eq(b) {
            return Err(format!(
                "the trace self-check failed at event {}: {} != {}",
                i,
                json::write(a),
                json::write(b)
            ));
        }
    }
    if let Some(written) = written {
        let lines = written.lock().map(|v| v.clone()).unwrap_or_default();
        if lines.len() != events.len() {
            return Err(format!(
                "the stream self-check failed: the stream holds {} events, the run reported {}",
                lines.len(),
                events.len()
            ));
        }
        for (i, (line, ev)) in lines.iter().zip(events.iter()).enumerate() {
            if line != &json::write(ev) {
                return Err(format!("the stream self-check failed at event {}", i));
            }
        }
    }
    Ok(())
}
