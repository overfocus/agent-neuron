// The operator's inspection of a composed neuron's inside (SPEC 2.6, decision
// 0039): `run --inspect <instance path> --inspect-stream <file>`.
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

struct Temp(PathBuf);

impl Temp {
    fn new() -> Temp {
        let dir = std::env::temp_dir().join(format!(
            "neuron-inspect-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        Temp(dir)
    }
    fn write(&self, name: &str, contents: &str) -> PathBuf {
        let p = self.0.join(name);
        std::fs::write(&p, contents).expect("write");
        p
    }
    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// An outer network of a source and `r0` (composed: `cat` then `mid`, itself
/// composed of one `cat` called `leaf`), and an inputs file of one signal.
fn setup(t: &Temp) -> (PathBuf, PathBuf) {
    t.write(
        "leaf.network.json",
        r#"{"version":0,"neurons":[{"id":"leaf","run":["/bin/cat"]}],"links":[],"entry":"leaf","exit":"leaf"}"#,
    );
    t.write(
        "robot.network.json",
        r#"{"version":0,"neurons":[{"id":"sense","run":["/bin/cat"]},{"id":"mid","network":"leaf.network.json"}],
"links":[{"from":"sense","to":"mid"}],"entry":"sense","exit":"mid"}"#,
    );
    let net = t.write(
        "network.json",
        r#"{"version":0,"neurons":[{"id":"src","source":true},{"id":"r0","network":"robot.network.json"}],"links":[{"from":"src","to":"r0"}]}"#,
    );
    let inputs = t.write("inputs.jsonl", "{\"at\":0,\"source\":\"src\",\"payload\":{\"n\":1}}\n");
    (net, inputs)
}

fn run(t: &Temp, net: &Path, inputs: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_neuron-engine"))
        .arg("run")
        .arg(net)
        .arg("--inputs")
        .arg(inputs)
        .args(args)
        .current_dir(&t.0)
        .output()
        .expect("the engine runs")
}

/// A run's file with its times taken out: the real host's clock differs from run to run.
fn untimed(p: &Path) -> String {
    let text = std::fs::read_to_string(p).expect("a file");
    let mut out = String::new();
    let mut rest = text.as_str();
    while let Some(i) = rest.find("\"t\":") {
        out.push_str(&rest[..i + 4]);
        rest = rest[i + 4..].trim_start_matches(|c: char| c.is_ascii_digit());
    }
    out + rest
}

fn lines(p: &Path) -> Vec<String> {
    std::fs::read_to_string(p).expect("a file").lines().map(String::from).collect()
}

#[test]
fn an_inspected_run_writes_the_inside_tagged_with_its_instance_path() {
    let t = Temp::new();
    let (net, inputs) = setup(&t);
    let out = t.path("inside.jsonl");
    let o = run(&t, &net, &inputs, &["--inspect", "r0", "--inspect-stream", out.to_str().unwrap()]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let got = lines(&out);
    let on = |path: &str| got.iter().filter(|l| l.contains(&format!("\"instance\":\"{path}\""))).count();
    assert!(
        on("r0") > 0 && on("r0/mid") > 0,
        "both the inside and the nested inside are written: {got:?}"
    );
    assert_eq!(on("r0") + on("r0/mid"), got.len(), "every line is tagged: {got:?}");
    // The `exit`'s reply is the composed neuron's own reply (2.6 step 2): in the outer trace, not an inner event.
    assert!(
        !got.iter()
            .any(|l| l.contains("\"from\":\"leaf\"") || l.contains("\"from\":\"mid\",\"to\":[\"r0\"]")),
        "{got:?}"
    );
    assert!(
        got.iter()
            .any(|l| l.contains("\"to\":[\"sense\"]") && l.contains("\"type\":\"signal\"")),
        "{got:?}"
    );
    assert!(
        got.iter()
            .any(|l| l.contains("\"to\":[\"leaf\"]") && l.contains("\"instance\":\"r0/mid\"")),
        "{got:?}"
    );
}

#[test]
fn inspecting_a_nested_instance_alone_leaves_out_its_parent() {
    let t = Temp::new();
    let (net, inputs) = setup(&t);
    let out = t.path("inside.jsonl");
    let o = run(
        &t,
        &net,
        &inputs,
        &["--inspect", "r0/mid", "--inspect-stream", out.to_str().unwrap()],
    );
    assert!(o.status.success());
    let got = lines(&out);
    assert!(
        !got.is_empty() && got.iter().all(|l| l.contains("\"instance\":\"r0/mid\"")),
        "{got:?}"
    );
}

#[test]
fn inspection_changes_nothing_the_outer_run_shows() {
    let t = Temp::new();
    let (net, inputs) = setup(&t);
    // (A trace names its demo after its file, so the two traces differ in directory only.)
    std::fs::create_dir_all(t.path("a")).unwrap();
    std::fs::create_dir_all(t.path("b")).unwrap();
    let (plain_stream, plain_trace) = (t.path("a.json"), t.path("a/trace.json"));
    let (seen_stream, seen_trace, inside) = (t.path("b.json"), t.path("b/trace.json"), t.path("inside.jsonl"));
    let a = run(
        &t,
        &net,
        &inputs,
        &["--stream", plain_stream.to_str().unwrap(), "--trace", plain_trace.to_str().unwrap()],
    );
    let b = run(
        &t,
        &net,
        &inputs,
        &[
            "--stream",
            seen_stream.to_str().unwrap(),
            "--trace",
            seen_trace.to_str().unwrap(),
            "--inspect",
            "r0",
            "--inspect-stream",
            inside.to_str().unwrap(),
        ],
    );
    assert!(a.status.success() && b.status.success());
    assert_eq!(a.stdout, b.stdout, "the printed answers");
    assert_eq!(untimed(&plain_stream), untimed(&seen_stream), "the stream");
    assert_eq!(untimed(&plain_trace), untimed(&seen_trace), "the trace");
    assert!(!std::fs::read_to_string(&seen_stream).unwrap().contains("\"instance\""));
}

#[test]
fn an_inspection_stream_ending_in_gz_is_gzip() {
    let t = Temp::new();
    let (net, inputs) = setup(&t);
    let out = t.path("inside.jsonl.gz");
    let o = run(&t, &net, &inputs, &["--inspect", "r0", "--inspect-stream", out.to_str().unwrap()]);
    assert!(o.status.success());
    assert_eq!(&std::fs::read(&out).unwrap()[..2], &[0x1f, 0x8b]);
}

#[test]
fn the_flags_go_together_and_a_path_must_name_a_composed_instance() {
    let t = Temp::new();
    let (net, inputs) = setup(&t);
    let out = t.path("inside.jsonl");
    let o = run(&t, &net, &inputs, &["--inspect", "r0"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&o.stderr).contains("go together"));
    let o = run(&t, &net, &inputs, &["--inspect-stream", out.to_str().unwrap()]);
    assert_eq!(o.status.code(), Some(1));
    let o = run(&t, &net, &inputs, &["--inspect", "r9", "--inspect-stream", out.to_str().unwrap()]);
    assert_eq!(o.status.code(), Some(1));
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(err.contains("--inspect r9") && err.contains("no composed neuron"), "{err}");
    assert!(o.stdout.is_empty(), "nothing ran");
    // A plain neuron is not a composed instance.
    let o = run(
        &t,
        &net,
        &inputs,
        &["--inspect", "r0/sense", "--inspect-stream", out.to_str().unwrap()],
    );
    assert_eq!(o.status.code(), Some(1));
}
