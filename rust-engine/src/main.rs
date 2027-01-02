// The command line: `neuron-engine conform <dir> [--only <text>]` and
// `neuron-engine run <file> --inputs <jsonl> [--trace <out.json>] [--grants <json>] [--asks <folder> [--run-file <file>]] [--stream
// <path>] [--ping <ms>]`. `neuron-engine --version` prints the crate version and
// the commit the binary was built from (`build.rs`).
//
// `conform` is the contract of CONFORMANCE 8: one line per fixture, `pass`/
// `fail` (first difference, two more indented lines)/`pending`, a last summary
// line, exit 0/1/2. `run` is SPEC 9.1's command-line form: the answers of the
// neurons with no outgoing links on stdout, a live stream (a file or a pipe)
// that never holds the run up, and the trace file when asked, with the
// events-vs-trace-vs-stream self-check.
use rust_engine::mcp;
use rust_engine::mcp_neuron;
use rust_engine::mounts;
use rust_engine::run::{self, RunOpts};
use rust_engine::runner;
use rust_engine::trace;
use rust_engine::{approval, approver, check, host, json, net, peers, tally};
use std::path::{Path, PathBuf};

fn usage() -> ! {
    eprintln!("usage: neuron-engine conform <dir> [--only <text>]");
    eprintln!("       neuron-engine run <file> --inputs <jsonl | -> [--trace <out.json[.gz]>] [--stream <path[.gz]>] [--inspect <instance path>]... [--inspect-stream <path[.gz]>] [--tally <path>] [--tally-every <ms>] [--ping <ms>] [--grants <json>] [--asks <folder> [--run-file <file>]] [--peers <json> [--start-machines]] [--confine <json>] [--at-once <n>] [--journal <file>] [--notify <neuron file> [--notify-text]] [--result <path | ->] [--mount <uri>]... [--mount-root <dir>] [--mcpfs <path>]");
    eprintln!("       neuron-engine check <file> [--peers <json>]");
    eprintln!("       neuron-engine desk --asks <folder> --as <person> --key <ssh key file>");
    eprintln!("       neuron-engine approval verify <ask> <answer> --grants <json>");
    eprintln!("       neuron-engine mcp [--listen <host:port>]");
    eprintln!("       neuron-engine mcp-neuron --tool <name>... (--url <http url> | --url-env <NAME>) [--bearer-env <NAME>]");
    eprintln!("       neuron-engine mcp-neuron --tool <name>... -- <command> [args]...");
    eprintln!("       neuron-engine peer --listen <host:port> --token <hex> | --stdio [--name <name>]");
    eprintln!("       neuron-engine peers [stop] <json>");
    eprintln!("       neuron-engine --version");
    std::process::exit(2);
}

struct Flags {
    named: Vec<(String, String)>,
    free: Vec<String>,
}

fn parse_flags(args: &[String]) -> Flags {
    let mut named = Vec::new();
    let mut free = Vec::new();
    let mut i = 0;
    while i < args.len() {
        if matches!(args[i].as_str(), "--notify-text" | "--start-machines") {
            named.push((args[i][2..].to_string(), String::new()));
            i += 1;
        } else if args[i].starts_with("--") {
            if i + 1 >= args.len() {
                usage();
            }
            named.push((args[i][2..].to_string(), args[i + 1].clone()));
            i += 2;
        } else {
            free.push(args[i].clone());
            i += 1;
        }
    }
    Flags { named, free }
}

fn main() {
    host::keep_third();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        usage();
    }
    match args[0].as_str() {
        "conform" => conform(&args[1..]),
        "run" => run(&args[1..]),
        "check" => check::main(&args[1..]),
        "approval" => approval::main(&args[1..]),
        "desk" => approver::main(&args[1..]),
        "mcp" => mcp::main(&args[1..]),
        "mcp-neuron" => mcp_neuron::main(&args[1..]),
        "peer" => peers::main(&args[1..]),
        "peers" => peers::ask_main(&args[1..]),
        // One line of three words, which tools read as such; `--contract`
        // adds the contract the binary embeds, as JSON (decision 0029).
        "--version" if args.get(1).map(String::as_str) == Some("--contract") => {
            println!("{}", rust_engine::json::write(&rust_engine::contract::identity()))
        }
        "--version" => println!("neuron-engine {} {}", env!("CARGO_PKG_VERSION"), env!("NEURON_ENGINE_COMMIT")),
        _ => usage(),
    }
}

fn conform(args: &[String]) {
    if args.len() != 1 && args.len() != 3 {
        usage();
    }
    let dir = args[0].clone();
    let mut only: Option<String> = None;
    if args.len() == 3 {
        if args[1] != "--only" {
            usage();
        }
        only = Some(args[2].clone());
    }
    let fixtures = match runner::discover(&dir) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("cannot read {}: {}", dir, e);
            std::process::exit(2);
        }
    };
    let fixtures: Vec<_> = fixtures
        .into_iter()
        .filter(|f| only.as_deref().map(|o| f.name.contains(o)).unwrap_or(true))
        .collect();
    if fixtures.is_empty() {
        std::process::exit(2);
    }
    let mut passed = 0usize;
    let mut failed = 0usize;
    let mut pending = 0usize;
    let mut exit = 0;
    for fx in &fixtures {
        match runner::run_fixture(Path::new(&dir), fx) {
            Ok(()) => {
                println!("pass {}", fx.name);
                passed += 1;
            }
            Err(runner::Result::Pending { reason }) => {
                println!("pending {}: {}", fx.name, reason);
                pending += 1;
            }
            Err(runner::Result::Failed { diff }) => {
                println!("fail {}", fx.name);
                for line in diff.lines() {
                    println!("  {}", line);
                }
                failed += 1;
                exit = 1;
            }
        }
    }
    println!("{} passed, {} failed, {} pending", passed, failed, pending);
    std::process::exit(exit);
}

fn teardown_mounts(mounts: Vec<mounts::Mount>) {
    if let Err(why) = mounts::teardown(mounts) {
        host::say(&format!("mount cleanup failed: {why}"));
        std::process::exit(1);
    }
}

fn run(args: &[String]) {
    let flags = parse_flags(args);
    if flags.free.len() != 1 {
        usage();
    }
    let file = flags.free[0].clone();
    let get = |name: &str| flags.named.iter().find(|(n, _)| n == name).map(|(_, v)| v.clone());
    if flags.named.iter().any(|(n, _)| {
        !matches!(
            n.as_str(),
            "inputs"
                | "trace"
                | "stream"
                | "inspect"
                | "inspect-stream"
                | "tally"
                | "tally-every"
                | "ping"
                | "grants"
                | "asks"
                | "run-file"
                | "peers"
                | "start-machines"
                | "confine"
                | "at-once"
                | "journal"
                | "notify"
                | "notify-text"
                | "result"
                | "mount"
                | "mount-root"
                | "mcpfs"
        )
    }) {
        usage();
    }
    let Some(inputs) = get("inputs") else { usage() };
    if get("notify-text").is_some() && get("notify").is_none() {
        usage();
    }
    if get("start-machines").is_some() && get("peers").is_none() {
        usage();
    }
    let ping_every = match get("ping") {
        None => 10_000,
        Some(v) => match v.parse::<u64>() {
            Ok(n) if n >= 1 => n,
            _ => usage(),
        },
    };
    let at_once = match get("at-once") {
        None => None,
        Some(v) => match v.parse::<u64>() {
            Ok(n) if n >= 1 => Some(n),
            _ => usage(),
        },
    };
    // Tallies (SPEC 9.2): one line a neuron and a link a window, for watching
    // a big run; a window is a second unless said, and a day at most.
    let tally_every = match get("tally-every") {
        None => 1000,
        Some(_) if get("tally").is_none() => usage(),
        Some(v) => match v.parse::<u64>() {
            Ok(n) if (1..=86_400_000).contains(&n) => n,
            _ => usage(),
        },
    };
    // Two writers of one file would each cut it to nothing and overwrite the other.
    if get("tally").is_some() && get("tally") == get("stream") {
        eprintln!("--tally and --stream name the same path: the tallies are a stream of their own");
        std::process::exit(1);
    }
    // An inspection (SPEC 2.6) names the insides to watch and the file it goes to.
    let inspect_paths: Vec<String> = flags.named.iter().filter(|(n, _)| n == "inspect").map(|(_, v)| v.clone()).collect();
    let inspect_path = get("inspect-stream");
    if inspect_paths.is_empty() != inspect_path.is_none() {
        eprintln!("--inspect and --inspect-stream go together: the instance paths to watch, and the file their events are written to");
        std::process::exit(1);
    }
    if let Some(p) = &inspect_path {
        if [get("stream"), get("tally"), get("trace"), get("result")]
            .iter()
            .any(|o| o.as_deref() == Some(p))
        {
            eprintln!("--inspect-stream names the path of another output: the inspection is a stream of its own");
            std::process::exit(1);
        }
    }
    // Every usage error is found above: `usage` exits at once, so nothing may
    // have started yet that a run would have to clean up.
    let trace_out = get("trace");
    let stream_path = get("stream");
    // A live run (decision 0020) does not end at a time anyone knows: its
    // events go to the stream as they happen and are kept nowhere, so there
    // is no trace to write at the end.
    let live = inputs == run::LIVE;
    if live && (stream_path.is_none() || trace_out.is_some()) {
        eprintln!(
            "a live run (--inputs -) takes --stream <path> and not --trace: its events are written as they happen and kept nowhere else"
        );
        std::process::exit(1);
    }
    // A signal that ends the CLI kills every running group first (Appendix C,
    // decision 0001); a run's own end has the engine's shutdown after it.
    host::install_signal_teardown();
    // A run's MCP mounts (docs/MCP-MOUNTS.md, shape A): mcpfs gives the run a
    // directory per server, and each mount's tools/ joins PATH, so a neuron
    // calls a mounted tool like any command. Absent, nothing changes.
    let mount_uris: Vec<String> = flags
        .named
        .iter()
        .filter(|(name, _)| name == "mount")
        .map(|(_, value)| value.clone())
        .collect();
    if !mount_uris.is_empty() {
        if get("peers").is_some() {
            eprintln!("--mount with --peers: a mounted server lives on this host, and a placed neuron runs on another machine");
            std::process::exit(1);
        }
        if get("confine").is_some() {
            eprintln!(
                "--mount with --confine: a confined program needs the mount root in its may.read, which this version does not add for you"
            );
            std::process::exit(1);
        }
    }
    let mounter = get("mcpfs").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("mcpfs-fusefs"));
    let mount_root = get("mount-root").map(PathBuf::from);
    let mut mounts = mounts::Held(Vec::new());
    if !mount_uris.is_empty() {
        match mounts::start(&mount_uris, &mounter, mount_root.as_deref()) {
            Ok(started) => {
                for mount in &started {
                    host::grant_path(mount.tools());
                }
                mounts.0 = started;
            }
            Err(why) => {
                host::say(&why);
                std::process::exit(1);
            }
        }
    }
    // The stream is in place before the engine starts, so the first event is
    // offered too (9.1: the stream is the trace, event for event).
    let written: std::sync::Arc<std::sync::Mutex<Vec<String>>> = std::sync::Arc::default();
    let mut stream: Option<trace::Stream> = None;
    if let Some(path) = &stream_path {
        match trace::Stream::open(path) {
            Ok(s) => stream = Some(s),
            Err(why) => {
                // Fail-open (9.1): a missing reader is off, with one message
                // on stderr; the run never waits on the stream.
                host::say(&why);
            }
        }
    }
    // The tallies are worked out from the same events, after the engine wrote
    // them (an observer, 9.2), and written to a stream of their own; they fail
    // open as the stream does. A counted entry's copies are tallied as it.
    let tallies: Option<(trace::Stream, std::sync::Arc<std::sync::Mutex<tally::Tally>>)> =
        get("tally").and_then(|path| match trace::Stream::open_as(&path, "the tally stream") {
            Ok(s) => {
                let t = match net::load(&file, false) {
                    Ok(n) => tally::Tally::for_network(tally_every, &n),
                    Err(_) => tally::Tally::new(tally_every, []),
                };
                Some((s, std::sync::Arc::new(std::sync::Mutex::new(t))))
            }
            Err(why) => {
                host::say(&why);
                None
            }
        });
    let mut sink: Option<run::StreamSink> = None;
    // A live run's events are kept nowhere but the stream: with it off there
    // is no sink, so run_with_stream refuses the run (and the mounts are still
    // taken down below); the tallies alone do not keep the events.
    if stream.is_some() || (tallies.is_some() && !live) {
        let (s, keep, keep_lines) = (stream.clone(), written.clone(), trace_out.is_some() && stream.is_some());
        let tallying = tallies.clone();
        sink = Some(Box::new(move |ev: json::Value| {
            // Kept only for the trace's self-check; a run with no
            // trace keeps none (a live run would grow without end).
            if keep_lines {
                if let Ok(mut w) = keep.lock() {
                    w.push(json::write(&ev));
                }
            }
            if let Some(s) = &s {
                s.emit(&ev);
            }
            if let Some((out, t)) = &tallying {
                if let Ok(mut t) = t.lock() {
                    for line in t.add(&ev) {
                        out.emit(&line);
                    }
                }
            }
        }));
    }
    // The inspection stream (SPEC 2.6): the operator's file, apart from the
    // stream and the tallies; it fails open as they do.
    let inspect_out: Option<trace::Stream> =
        inspect_path.and_then(|path| match trace::Stream::open_gz_as(&path, "the inspection stream") {
            Ok(s) => Some(s),
            Err(why) => {
                host::say(&why);
                None
            }
        });
    let inspect = inspect_out
        .clone()
        .map(|s| (inspect_paths, Box::new(move |ev: json::Value| s.emit(&ev)) as run::StreamSink));
    let mut opts = RunOpts {
        result: false,
        inputs: inputs.clone(),
        ping_every,
        grants: get("grants"),
        asks: get("asks"),
        run_file: get("run-file"),
        peers: get("peers"),
        confine: get("confine"),
        start_machines: get("start-machines").is_some(),
        at_once,
        journal: get("journal"),
        notify: get("notify"),
        notify_text: get("notify-text").is_some(),
    };
    // Whatever happens from here on, no machine the run started is left.
    let machines = rust_engine::machines::Guard;
    let result_out = get("result");
    opts.result = result_out.is_some();
    let mut notifier = None;
    let mut code = match run::run_inspected(&file, &opts, sink, inspect) {
        Ok(mut result) => {
            notifier = result.notifier.take();
            // The stream's record rides only when a stream opened: one that is
            // off (9.1) holds nothing to check the trace against.
            let record = stream.as_ref().map(|_| &written);
            report(&file, result, trace_out.as_deref(), record, result_out.as_deref())
        }
        Err(why) => {
            host::say(&why);
            1
        }
    };
    // The commands that carried the peers' wires end with the run, and then the
    // machines it started. One that may still be running is a failure.
    rust_engine::through::end();
    if !rust_engine::machines::end() {
        code = 1;
    }
    std::mem::forget(machines);
    // The one way out after the run, whatever it came to: the reader gets the
    // rest of the stream now the trace and the results are written (9.1), and
    // the mounts end with the run. (A signal has a teardown of its own, which
    // ends the stream where it is.)
    let unsaid = stream.as_ref().and_then(|s| s.finish());
    let uninspected = inspect_out.as_ref().and_then(|s| s.finish());
    let untallied = tallies.and_then(|(out, t)| {
        if let Ok(mut t) = t.lock() {
            for line in t.finish() {
                out.emit(&line);
            }
        }
        out.finish()
    });
    teardown_mounts(std::mem::take(&mut mounts.0));
    for line in [unsaid, untallied, uninspected].into_iter().flatten() {
        host::say(&line);
    }
    if let Some((notifier, ok)) = notifier {
        notifier.end(ok && code == 0);
        // One that outlasted its time does not outlive the run.
        host::kill_live_groups();
    }
    if code != 0 {
        std::process::exit(code);
    }
}

/// Write what a finished run leaves: its answers, its trace and its result.
/// Returns the exit code and never exits, so the caller's cleanup always runs.
fn report(
    file: &str,
    result: run::RunResult,
    trace_out: Option<&str>,
    record: Option<&std::sync::Arc<std::sync::Mutex<Vec<String>>>>,
    result_out: Option<&str>,
) -> i32 {
    let mut code = 0;
    if let Err(e) = run::print_answers(&result.answers) {
        host::say(&format!("cannot write the answers ({})", e));
        code = 1;
    }
    if let Some(out) = trace_out {
        if let Err(why) = run::write_trace_checked(out, &result.events, &result.network, result.carried, record) {
            host::say(&why);
            return 1;
        }
    }
    let demo = if result.network.name.is_empty() {
        Path::new(file)
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default()
    } else {
        result.network.name
    };
    host::say(&format!("ran {}: {} events", demo, result.event_count));
    // The run-level result (decision 0022): written last, and with it the run
    // exits 3 when a call ended in an error or an unknown.
    if let (Some(out), Some((value, ok))) = (result_out, &result.result) {
        let line = json::write(value);
        let wrote = if out == "-" {
            run::print_line(&line)
        } else {
            std::fs::write(out, format!("{}\n", line))
        };
        if let Err(e) = wrote {
            host::say(&format!("{}: cannot write the result ({})", out, e));
            return 1;
        }
        if !ok && code == 0 {
            code = 3;
        }
    }
    code
}
