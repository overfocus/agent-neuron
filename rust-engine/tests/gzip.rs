// A trace or stream file whose name ends in `.gz` is gzip (TRACE.md, decision
// 0030 step 2): the same content, compressed; a stream cut mid-run reads up to
// the last event written.
use rust_engine::gzip::{gunzip, gunzip_partial, MAX_INFLATED};
use rust_engine::json::{parse, write, Value};
use std::path::PathBuf;
use std::process::Command;

fn temp(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("neuron-gzip-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

/// A run of three signals through `cat`; the trace, the stream and the files' names are the caller's.
fn run(dir: &PathBuf, trace: &str, stream: &str) {
    run_net(dir, r#""name":"g","#, trace, stream);
}

fn run_net(dir: &PathBuf, name: &str, trace: &str, stream: &str) {
    std::fs::write(
        dir.join("net.json"),
        format!(
            r#"{{"version":0,{name}"neurons":[{{"id":"s","source":true}},{{"id":"a","run":["cat"]}}],"links":[{{"from":"s","to":"a"}}]}}"#
        ),
    )
    .expect("network");
    let inputs: String = (0..3)
        .map(|i| {
            format!(
                "{{\"at\":0,\"source\":\"s\",\"payload\":{{\"n\":{i},\"pad\":\"{}\"}}}}\n",
                "x".repeat(500)
            )
        })
        .collect();
    std::fs::write(dir.join("in.jsonl"), inputs).expect("inputs");
    let out = Command::new(env!("CARGO_BIN_EXE_neuron-engine"))
        .current_dir(dir)
        .args(["run", "net.json", "--inputs", "in.jsonl", "--trace", trace, "--stream", stream])
        .output()
        .expect("the engine runs");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}

/// The event types of a trace's text, or of a stream's lines, sorted: concurrent calls answer in either order
/// between runs, so ids and order differ, and the types are what two runs share.
fn types(text: &str, stream: bool) -> Vec<String> {
    let list: Vec<Value> = if stream {
        text.lines().map(|l| parse(l).expect("a line is JSON")).collect()
    } else {
        match parse(text).expect("a trace is JSON").get("events") {
            Some(Value::Arr(items)) => items.clone(),
            _ => panic!("no events"),
        }
    };
    let mut kinds: Vec<String> = list.iter().map(|e| write(e.get("type").expect("a type"))).collect();
    kinds.sort();
    kinds
}

#[test]
fn gz_files_hold_what_the_plain_ones_hold() {
    let dir = temp("same");
    run(&dir, "x.json", "y.jsonl");
    run(&dir, "x.json.gz", "y.jsonl.gz");
    let read = |name: &str| std::fs::read(dir.join(name)).expect("file");
    for name in ["x.json.gz", "y.jsonl.gz"] {
        assert!(read(name).starts_with(&[0x1f, 0x8b]), "{name} is not gzip");
    }
    for name in ["x.json", "y.jsonl"] {
        assert!(!read(name).starts_with(&[0x1f, 0x8b]), "{name} is gzip");
    }
    let text = |name: &str| String::from_utf8(gunzip(&read(name), MAX_INFLATED).expect("gunzips")).expect("UTF-8");
    let plain = |name: &str| String::from_utf8(read(name)).expect("UTF-8");
    assert_eq!(types(&text("x.json.gz"), false), types(&plain("x.json"), false));
    assert_eq!(types(&text("y.jsonl.gz"), true), types(&plain("y.jsonl"), true));
    assert!(read("y.jsonl.gz").len() < read("y.jsonl").len() / 2);
    // The system's own gzip reads it too.
    if let Ok(out) = Command::new("gzip").args(["-dc"]).arg(dir.join("y.jsonl.gz")).output() {
        assert!(out.status.success());
        assert_eq!(String::from_utf8_lossy(&out.stdout), text("y.jsonl.gz"));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_cut_gz_stream_reads_up_to_the_cut() {
    let dir = temp("cut");
    run(&dir, "x.json", "y.jsonl.gz");
    let all = std::fs::read(dir.join("y.jsonl.gz")).expect("file");
    let whole = String::from_utf8(gunzip(&all, MAX_INFLATED).expect("gunzips")).expect("UTF-8");
    let n = whole.lines().count();
    assert!(n >= 6, "{n} events");
    // Without its last block and trailer, as after a kill between events.
    let (got, why) = gunzip_partial(&all[..all.len() - 20], MAX_INFLATED);
    let got = String::from_utf8(got).expect("UTF-8");
    assert!(why.is_some(), "a cut file says so");
    // What a reader sees: every whole line, then perhaps the start of one more.
    assert!(whole.starts_with(&got), "the cut file's text is the whole's start");
    let got = &got[..got.rfind('\n').map_or(0, |i| i + 1)];
    assert!(got.lines().count() >= n - 2, "{} of {n} lines", got.lines().count());
    for line in got.lines() {
        parse(line).expect("a whole line");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// `examples/trace/read.mjs` reads `.gz` traces and streams (and a cut one) for `replay.mjs`; it runs on this build's engine.
#[test]
fn the_node_reader_reads_gz_files() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let bin = PathBuf::from(env!("CARGO_BIN_EXE_neuron-engine"));
    let Ok(out) = Command::new("node")
        .current_dir(&root)
        .env("NEURON_ENGINE", &bin)
        .args(["--test", "examples/trace/read.test.mjs"])
        .output()
    else {
        return; // no node here: CI has it
    };
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
}

/// A network with no name is called after the trace file's stem, and `x.json.gz` is `x`, as `x.json` is.
#[test]
fn a_gz_trace_is_named_as_the_plain_one_is() {
    let dir = temp("name");
    run_net(&dir, "", "x.json", "y.jsonl");
    run_net(&dir, "", "x.json.gz", "y2.jsonl");
    let demo = |text: String| parse(&text).expect("JSON").get("demo").cloned();
    let plain = demo(std::fs::read_to_string(dir.join("x.json")).expect("file"));
    let gz = demo(
        String::from_utf8(gunzip(&std::fs::read(dir.join("x.json.gz")).expect("file"), MAX_INFLATED).expect("gunzips")).expect("UTF-8"),
    );
    assert_eq!(plain, Some(Value::Str("x".into())));
    assert_eq!(gz, plain);
    let _ = std::fs::remove_dir_all(&dir);
}
