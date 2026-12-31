// The real-process layer of M1, tested end to end: every behavior of the
// milestone's list, one test each, through the engine binary against the
// small invented programs of `tests/progs/`. Assertions read the run's stdout,
// stderr and exit code, and the trace it wrote: the trace's events are in the
// engine's own compact JSON form, so a search for a substring is an exact
// match on that output.
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

struct Temp {
    dir: PathBuf,
}

impl Temp {
    fn new(tag: &str) -> Temp {
        let dir = std::env::temp_dir().join(format!(
            "neuron-rs-{}-{}-{}",
            tag,
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        Temp { dir }
    }
    fn write(&self, name: &str, contents: &str) -> PathBuf {
        let p = self.dir.join(name);
        std::fs::write(&p, contents).expect("write file");
        p
    }
    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn progs(name: &str) -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/progs")
        .join(name)
        .to_string_lossy()
        .to_string()
}

/// A network of a source and, per entry, one neuron: (id, kind field, command
/// JSON, extra options JSON). `extra_network` is the network's other fields
/// (none, a `budget`, ...), already written as JSON members.
fn network(extra_network: &str, entries: &[(&str, &str, &str, &str)]) -> String {
    let mut neurons = String::from("{\"id\": \"src\", \"description\": \"in\", \"source\": true}");
    let mut links = Vec::new();
    for (id, kind, cmd, opts) in entries {
        neurons.push_str(&format!(
            ",\n    {{\"id\": \"{}\", \"description\": \"{}\", {}: {}{}}}",
            id, id, kind, cmd, opts
        ));
        links.push(format!("{{\"from\": \"src\", \"to\": \"{}\"}}", id));
    }
    let mut extra = extra_network.trim().trim_end_matches(',').to_string();
    if !extra.is_empty() {
        extra = format!("  {},\n", extra);
    }
    format!(
        "{{\n  \"version\": 0,\n  \"name\": \"test\",\n  \"description\": \"a test network\",\n{extra}  \"neurons\": [\n{neurons}\n  ],\n  \"links\": [\n{links}\n  ]\n}}\n",
        extra = extra,
        neurons = neurons,
        links = links.join(",\n    ")
    )
}

fn inputs_file(temp: &Temp, entries: &[(&str, &str, &str)]) -> PathBuf {
    let p = temp.path("inputs.jsonl");
    let mut f = std::fs::File::create(&p).expect("inputs");
    for (at, source, payload) in entries {
        writeln!(f, "{{\"at\": {}, \"source\": \"{}\", \"payload\": {}}}", at, source, payload).expect("inputs line");
    }
    p
}

fn engine() -> &'static str {
    env!("CARGO_BIN_EXE_neuron-engine")
}

fn run_cli(temp: &Temp, net: &Path, inputs: &Path, extra_args: &[&str]) -> Output {
    let mut cmd = Command::new(engine());
    cmd.arg("run").arg(net).arg("--inputs").arg(inputs);
    for a in extra_args {
        cmd.arg(a);
    }
    cmd.current_dir(temp.dir.clone());
    cmd.output().expect("the engine runs")
}

fn run_with_env(temp: &Temp, net: &Path, inputs: &Path, extra_args: &[&str], vars: &[(&str, &str)]) -> Output {
    let mut cmd = Command::new(engine());
    cmd.arg("run").arg(net).arg("--inputs").arg(inputs);
    for a in extra_args {
        cmd.arg(a);
    }
    for (k, v) in vars {
        cmd.env(k, v);
    }
    cmd.current_dir(temp.dir.clone());
    cmd.output().expect("the engine runs")
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).to_string()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).to_string()
}

fn has(hay: &str, needle: &str) -> bool {
    hay.contains(needle)
}

fn count(hay: &str, needle: &str) -> usize {
    hay.matches(needle).count()
}

// -- Level 0 (SPEC 3.1) ------------------------------------------------------

#[test]
fn root_lexical_spelling_governs_default_cwd() {
    let temp = Temp::new("root-spelling-cwd");
    let root = temp.path("root");
    std::fs::create_dir_all(root.join("target/nested")).unwrap();
    std::fs::write(root.join("answer.sh"), "#!/bin/sh\necho '{\"cwd\":\"lexical\"}'\n").unwrap();
    std::fs::write(root.join("target/answer.sh"), "#!/bin/sh\necho '{\"cwd\":\"kernel\"}'\n").unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        for path in [root.join("answer.sh"), root.join("target/answer.sh")] {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    std::os::unix::fs::symlink("target/nested", root.join("link")).unwrap();
    temp.write("root/network.json", &network("", &[("r", "\"run\"", "[\"./answer.sh\"]", "")]));
    let spelled = root.join("link/../network.json");
    let inputs = inputs_file(&temp, &[("0", "src", "{}")]);

    let out = run_cli(&temp, &spelled, &inputs, &[]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out).trim(), "{\"cwd\":\"lexical\"}");
}

#[test]
fn l0_answer() {
    let temp = Temp::new("l0-answer");
    let net = temp.write(
        "network.json",
        &network("", &[("a", "\"run\"", &format!("[\"python3\", \"{}\"]", progs("echo.py")), "")]),
    );
    let inputs = inputs_file(&temp, &[("0", "src", "21")]);
    let out = run_cli(&temp, &net, &inputs, &[]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    // The neuron answers, and the run prints it (it has no outgoing links).
    assert_eq!(stdout(&out).trim(), "{\"seen\":21}");
}

#[test]
fn l0_quiet() {
    let temp = Temp::new("l0-quiet");
    let net = temp.write(
        "network.json",
        &network("", &[("q", "\"run\"", &format!("[\"sh\", \"{}\"]", progs("quiet.sh")), "")]),
    );
    let inputs = inputs_file(&temp, &[("0", "src", "{}")]);
    let out = run_cli(&temp, &net, &inputs, &["--trace", &temp.path("t.json").to_string_lossy()]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out), ""); // a quiet prints nothing
    let trace = std::fs::read_to_string(temp.path("t.json")).unwrap();
    assert_eq!(count(&trace, "\"type\":\"quiet\""), 1);
}

#[test]
fn l0_junk() {
    let temp = Temp::new("l0-junk");
    let net = temp.write(
        "network.json",
        &network("", &[("j", "\"run\"", &format!("[\"sh\", \"{}\"]", progs("junk.sh")), "")]),
    );
    let inputs = inputs_file(&temp, &[("0", "src", "{}")]);
    let out = run_cli(&temp, &net, &inputs, &["--trace", &temp.path("t.json").to_string_lossy()]);
    let trace = std::fs::read_to_string(temp.path("t.json")).unwrap();
    assert!(
        has(&trace, "\"code\":\"junk\"") && has(&trace, "\"message\":\"not JSON: not a json value at all\""),
        "{}",
        trace
    );
    assert_eq!(count(&trace, "\"type\":\"error\""), 1);
    let _ = out;
}

/// An output that names one key twice is not JSON (SPEC 2): readers differ on
/// which value it means, so the call fails as junk rather than as the first.
#[test]
fn l0_a_reply_that_repeats_a_key_is_junk() {
    let temp = Temp::new("l0-repeat");
    let net = temp.write(
        "network.json",
        &network("", &[("j", "\"run\"", r#"["sh", "-c", "echo '{\"n\":1,\"n\":2}'"]"#, "")]),
    );
    let inputs = inputs_file(&temp, &[("0", "src", "{}")]);
    let _ = run_cli(&temp, &net, &inputs, &["--trace", &temp.path("t.json").to_string_lossy()]);
    let trace = std::fs::read_to_string(temp.path("t.json")).unwrap();
    assert!(
        has(&trace, "\"code\":\"junk\"") && has(&trace, "\"message\":\"not JSON: {\\\"n\\\":1,\\\"n\\\":2}\""),
        "{}",
        trace
    );
    assert_eq!(count(&trace, "\"type\":\"error\""), 1, "{trace}");
    assert_eq!(count(&trace, "\"type\":\"answer\""), 0, "{trace}");
}

#[test]
fn l0_exit_error() {
    let temp = Temp::new("l0-exit");
    let net = temp.write(
        "network.json",
        &network("", &[("e", "\"run\"", &format!("[\"sh\", \"{}\"]", progs("err.sh")), "")]),
    );
    let inputs = inputs_file(&temp, &[("0", "src", "{}")]);
    let out = run_cli(&temp, &net, &inputs, &["--trace", &temp.path("t.json").to_string_lossy()]);
    let trace = std::fs::read_to_string(temp.path("t.json")).unwrap();
    assert!(
        out.status.success(),
        "a failing call is an event, not a failed run: {}",
        stderr(&out)
    );
    assert!(
        has(&trace, "\"code\":\"exit\"") && has(&trace, "\"message\":\"exit 7: boom on stderr\""),
        "{}",
        trace
    );
}

#[test]
fn l0_signal_error() {
    let temp = Temp::new("l0-signal");
    let net = temp.write(
        "network.json",
        &network("", &[("s", "\"run\"", &format!("[\"sh\", \"{}\"]", progs("signal.sh")), "")]),
    );
    let inputs = inputs_file(&temp, &[("0", "src", "{}")]);
    let out = run_cli(&temp, &net, &inputs, &["--trace", &temp.path("t.json").to_string_lossy()]);
    assert!(out.status.success());
    let trace = std::fs::read_to_string(temp.path("t.json")).unwrap();
    assert!(has(&trace, "\"message\":\"signal SIGUSR1: "), "{}", trace);
}

#[test]
fn l0_overlong_output() {
    let temp = Temp::new("l0-overlong");
    let net = temp.write(
        "network.json",
        &network("", &[("o", "\"run\"", &format!("[\"python3\", \"{}\"]", progs("overlong.py")), "")]),
    );
    let inputs = inputs_file(&temp, &[("0", "src", "{}")]);
    let out = run_cli(&temp, &net, &inputs, &["--trace", &temp.path("t.json").to_string_lossy()]);
    assert!(out.status.success());
    let trace = std::fs::read_to_string(temp.path("t.json")).unwrap();
    assert!(
        has(&trace, "\"code\":\"output\"") && has(&trace, "\"message\":\"output too large\""),
        "{}",
        trace
    );
    // The group went down at once: the kill note follows the error (6.3).
    assert!(has(&trace, "\"what\":\"kill\""), "{}", trace);
}

#[test]
fn l0_timeout_and_cancel() {
    let temp = Temp::new("l0-timeout");
    let net = temp.write(
        "network.json",
        &network(
            "",
            &[(
                "h",
                "\"run\"",
                &format!("[\"python3\", \"{}\"]", progs("hang.py")),
                ", \"timeout\": 300",
            )],
        ),
    );
    let inputs = inputs_file(&temp, &[("0", "src", "{}")]);
    let out = run_cli(&temp, &net, &inputs, &["--trace", &temp.path("t.json").to_string_lossy()]);
    assert!(out.status.success());
    let trace = std::fs::read_to_string(temp.path("t.json")).unwrap();
    assert!(
        has(&trace, "\"code\":\"timeout\"") && has(&trace, "\"message\":\"timed out after 300 ms\""),
        "{}",
        trace
    );
    assert!(has(&trace, "\"what\":\"cancel\"") && has(&trace, "\"what\":\"term\""), "{}", trace);
}

#[test]
fn l0_spawn_failure() {
    let temp = Temp::new("l0-spawn");
    let net = temp.write(
        "network.json",
        &network(
            "",
            &[(
                "x",
                "\"run\"",
                &format!("[\"{}\", \"--help\"]", temp.path("no-such-executable").to_string_lossy()),
                "",
            )],
        ),
    );
    let inputs = inputs_file(&temp, &[("0", "src", "{}")]);
    let out = run_cli(&temp, &net, &inputs, &["--trace", &temp.path("t.json").to_string_lossy()]);
    assert!(out.status.success());
    let trace = std::fs::read_to_string(temp.path("t.json")).unwrap();
    assert!(has(&trace, "\"message\":\"exit 127: "), "{}", trace);
}

#[test]
fn l0_env_isolation() {
    let temp = Temp::new("l0-env");
    let net = temp.write(
        "network.json",
        &network(
            "",
            &[(
                "v",
                "\"run\"",
                &format!("[\"python3\", \"{}\"]", progs("envcheck.py")),
                ", \"env\": [\"EXTRA\"]",
            )],
        ),
    );
    let inputs = inputs_file(&temp, &[("0", "src", "{}")]);
    let out = run_with_env(
        &temp,
        &net,
        &inputs,
        &[],
        &[("EXTRA", "passed-through"), ("SECRET", "must-not-leak")],
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let answer = stdout(&out);
    assert!(has(&answer, "\"extra\":\"passed-through\""), "{}", answer);
    assert!(has(&answer, "\"path\":true"), "{}", answer);
    assert!(has(&answer, "\"secret\":null"), "{}", answer);
}

#[test]
fn l0_cwd_and_relative_command() {
    // The cwd option, a relative command path, and the declaring file's
    // directory as the default working directory (SPEC 2.4, 2.3): both
    // probes live in `sub`, which is the working directory of their neurons.
    let temp = Temp::new("l0-cwd");
    let sub = temp.path("sub");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::write(
        sub.join("cwdprobe.py"),
        "import json, os\nprint(json.dumps({\"cwd\": os.path.basename(os.getcwd())}))\n",
    )
    .unwrap();
    std::fs::write(sub.join("relprog.sh"), "#!/bin/sh\necho '{\"rel\": true}'\n").unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(sub.join("relprog.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let net_path = temp.write(
        "network.json",
        &network(
            "",
            &[
                ("w", "\"run\"", "[\"python3\", \"cwdprobe.py\"]", ", \"cwd\": \"sub\""),
                ("r", "\"run\"", "[\"./relprog.sh\"]", ", \"cwd\": \"sub\""),
            ],
        ),
    );
    let inputs = inputs_file(&temp, &[("0", "src", "{}")]);
    let out = run_cli(&temp, &net_path, &inputs, &[]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert_eq!(count(&stdout(&out), "\"cwd\":\"sub\""), 1, "{}", stdout(&out));
    assert_eq!(count(&stdout(&out), "\"rel\":true"), 1, "{}", stdout(&out));
}

#[test]
fn l0_term_then_kill_with_survivor() {
    // A cut call whose group ignores SIGTERM: term, then the kill 2 s later,
    // and the run waits for the group (6.3, 6.2 rule 6). The 1500 ms timeout
    // is an order past the leader's own start-up (python's imports, the
    // survivor's spawn): the leader must be running when the cut signs it —
    // a term that arrives before the survivor exists owes no kill, and on a
    // loaded machine the 250 ms cut raced the spawn.
    let temp = Temp::new("l0-leaves");
    let net = temp.write(
        "network.json",
        &network(
            "",
            &[(
                "l",
                "\"run\"",
                &format!("[\"python3\", \"{}\"]", progs("leaves_ignore.py")),
                ", \"timeout\": 1500",
            )],
        ),
    );
    let inputs = inputs_file(&temp, &[("0", "src", "\"hello\"")]);
    let out = run_cli(&temp, &net, &inputs, &["--trace", &temp.path("t.json").to_string_lossy()]);
    assert!(out.status.success());
    let trace = std::fs::read_to_string(temp.path("t.json")).unwrap();
    assert!(has(&trace, "\"what\":\"term\"") && has(&trace, "\"what\":\"kill\""), "{}", trace);
    // The finished of the trace comes after the kill note (6.2 rule 8).
    let term = trace.find("\"what\":\"kill\"").expect("kill note");
    let fin = trace.find("\"type\":\"finished\"").expect("finished event");
    assert!(term < fin, "the kill note comes after the error, before the finished");
    let _ = out;
}

// -- Level 1 (SPEC 3.2) ------------------------------------------------------

/// The network of one serve neuron on `serve.py`; its `maxInflight` of 2 is
/// the program's own word in `ready` (3.2), not a field of the file.
fn serve_network(delay_ms: u64, timeout_ms: u64) -> String {
    network(
        "",
        &[(
            "s",
            "\"serve\"",
            &format!("[\"python3\", \"{}\", \"{}\"]", progs("serve.py"), delay_ms),
            &format!(", \"timeout\": {}", timeout_ms),
        )],
    )
}

#[test]
fn l1_handshake_run_and_finish() {
    let temp = Temp::new("l1-basics");
    let net = temp.write("network.json", &serve_network(10, 3000));
    let inputs = inputs_file(&temp, &[("0", "src", "{\"n\": 2}")]);
    let out = run_cli(&temp, &net, &inputs, &["--trace", &temp.path("t.json").to_string_lossy()]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    // The threshold call's input rides as {payload, inputs} only above 1.
    assert_eq!(stdout(&out).trim(), "{\"n\":4}");
    let trace = std::fs::read_to_string(temp.path("t.json")).unwrap();
    assert!(
        trace.contains("\"kind\":\"serve\"") && trace.contains("\"kind\":\"source\""),
        "{}",
        trace
    );
}

#[test]
fn l1_ready_validation_refuses() {
    let temp = Temp::new("l1-badready");
    let net = temp.write(
        "network.json",
        &network(
            "",
            &[(
                "s",
                "\"serve\"",
                &format!("[\"python3\", \"{}\"]", progs("serve_badready.py")),
                ", \"timeout\": 400",
            )],
        ),
    );
    let inputs = inputs_file(&temp, &[("0", "src", "{}")]);
    let out = run_cli(&temp, &net, &inputs, &[]);
    assert!(!out.status.success(), "stdout: {}", stdout(&out));
    assert!(has(&stderr(&out), "failed its first start"), "{}", stderr(&out));
    assert!(has(&stderr(&out), "ready.v differs from hello.v"), "{}", stderr(&out));
}

#[test]
fn l1_never_ready_refuses() {
    let temp = Temp::new("l1-noready");
    let net = temp.write(
        "network.json",
        &network(
            "",
            &[(
                "s",
                "\"serve\"",
                &format!("[\"python3\", \"{}\"]", progs("serve_noready.py")),
                ", \"timeout\": 300",
            )],
        ),
    );
    let inputs = inputs_file(&temp, &[("0", "src", "{}")]);
    let out = run_cli(&temp, &net, &inputs, &[]);
    assert!(!out.status.success());
    assert!(has(&stderr(&out), "no ready within 300 ms"), "{}", stderr(&out));
}

#[test]
fn l1_maxinflight_queue() {
    // maxInflight 2 and three calls of 200 ms: two run, one queues; the
    // answers still arrive for all three (3.2).
    let temp = Temp::new("l1-queue");
    let net = temp.write("network.json", &serve_network(200, 5000));
    let inputs = inputs_file(&temp, &[("0", "src", "1"), ("50", "src", "2"), ("100", "src", "3")]);
    let out = run_cli(&temp, &net, &inputs, &["--trace", &temp.path("t.json").to_string_lossy()]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out).lines().count(), 3);
}

#[test]
fn l1_a_long_queue_drains_in_time_linear_in_its_length() {
    // Ten thousand calls at one instant into a neuron that takes one at a
    // time: all but one queue (3.2). Each call that ends looks for traces
    // that may have finished; that look must cost what is quiet, not every
    // open trace times every open call, or each call is slower than the last
    // and a burst like this takes minutes instead of well under a second.
    let temp = Temp::new("l1-long-queue");
    let net = temp.write(
        "network.json",
        &network(
            "",
            &[(
                "s",
                "\"serve\"",
                &format!("[\"python3\", \"{}\"]", progs("serve_quick.py")),
                ", \"timeout\": 60000",
            )],
        ),
    );
    let n = 10_000;
    let lines: Vec<(&str, &str, String)> = (0..n).map(|i| ("0", "src", i.to_string())).collect();
    let refs: Vec<(&str, &str, &str)> = lines.iter().map(|(a, s, p)| (*a, *s, p.as_str())).collect();
    let inputs = inputs_file(&temp, &refs);
    let t0 = std::time::Instant::now();
    let out = run_cli(&temp, &net, &inputs, &["--result", "-"]);
    let took = t0.elapsed();
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert!(took < std::time::Duration::from_secs(20), "{} queued calls took {:?}", n, took);
}

#[test]
fn l1_cancel_of_running_call() {
    // An input's newer sibling cancels a call that is still running: the drop
    // is running, the cancel note follows it (5.4, 6.2), and the neuron's
    // quiet for the cancelled re is discarded; the second call answers.
    let temp = Temp::new("l1-cancel");
    let net = temp.write("network.json", &serve_network(1200, 2500));
    let p = temp.path("inputs.jsonl");
    std::fs::write(
        &p,
        "{\"at\":0,\"source\":\"src\",\"payload\":{\"n\":1},\"replaces\":\"k\"}\n{\"at\":150,\"source\":\"src\",\"payload\":{\"n\":2},\"replaces\":\"k\"}\n",
    )
    .unwrap();
    let out = run_cli(&temp, &net, &p, &["--trace", &temp.path("t.json").to_string_lossy()]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let trace = std::fs::read_to_string(temp.path("t.json")).unwrap();
    assert!(has(&trace, "\"reason\":\"replaced\",\"phase\":\"running\""), "{}", trace);
    assert!(has(&trace, "\"what\":\"cancel\""), "{}", trace);
    assert_eq!(stdout(&out).lines().count(), 1);
}

#[test]
fn l1_timeout_sends_cancel_and_frees_the_slot_for_queued_work() {
    // One slot and two calls that both exceed the timeout: each real cancel
    // reply frees its slot, so the second starts after the first reply rather
    // than after a hang kill and restart. The cost makes each commit visible.
    let temp = Temp::new("l1-timeout-cancel-queue");
    let log = temp.path("serve.log");
    let net = temp.write(
        "network.json",
        &network(
            "\"budget\": {\"credits\": 10}",
            &[(
                "s",
                "\"serve\"",
                &format!(
                    "[\"python3\", \"{}\", \"1\", \"5000\", \"{}\"]",
                    progs("composed_serve.py"),
                    log.to_string_lossy()
                ),
                ", \"timeout\": 1000, \"cost\": {\"credits\": 1}",
            )],
        ),
    );
    // The timeout is also how long a cancelled call may take to reply before
    // the process is ended: a busy machine can take a tenth of a second
    // (the CI Mac did), so it is wide.
    let inputs = inputs_file(&temp, &[("0", "src", "{}"), ("25", "src", "{}")]);
    let out = run_cli(&temp, &net, &inputs, &["--trace", &temp.path("t.json").to_string_lossy()]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));

    let said = std::fs::read_to_string(&log).unwrap_or_default();
    assert_eq!(
        said,
        concat!(
            "{\"what\":\"start\",\"re\":1}\n",
            "{\"what\":\"cancel\",\"re\":1}\n",
            "{\"what\":\"start\",\"re\":2}\n",
            "{\"what\":\"cancel\",\"re\":2}\n",
        ),
        "the program's own record of the protocol"
    );
    let trace = std::fs::read_to_string(temp.path("t.json")).unwrap();
    assert_eq!(count(&trace, "\"code\":\"timeout\""), 2, "{}", trace);
    assert_eq!(count(&trace, "\"what\":\"cancel\""), 2, "{}", trace);
    assert_eq!(count(&trace, "\"what\":\"commit\""), 2, "{}", trace);
    assert_eq!(count(&trace, "\"type\":\"finished\""), 2, "{}", trace);
    assert!(
        !has(&trace, "\"what\":\"term\"")
            && !has(&trace, "\"what\":\"kill\"")
            && !has(&trace, "\"what\":\"restart\"")
            && !has(&trace, "\"code\":\"crash\""),
        "a cancellation reply avoided a hang and restart: {}",
        trace
    );
    let mut rest = trace.as_str();
    for needle in [
        "\"code\":\"timeout\"",
        "\"what\":\"cancel\"",
        "\"what\":\"commit\"",
        "\"type\":\"finished\"",
        "\"code\":\"timeout\"",
        "\"what\":\"cancel\"",
        "\"what\":\"commit\"",
        "\"type\":\"finished\"",
    ] {
        let at = rest
            .find(needle)
            .unwrap_or_else(|| panic!("missing {} after the prior event: {}", needle, trace));
        rest = &rest[at + needle.len()..];
    }
}

#[test]
fn l1_effect_timeout_sends_cancel_and_records_unknown() {
    let temp = Temp::new("l1-effect-timeout-cancel");
    let log = temp.path("serve.log");
    let net = temp.write(
        "network.json",
        &network(
            "",
            &[(
                "s",
                "\"serve\"",
                &format!(
                    "[\"python3\", \"{}\", \"1\", \"5000\", \"{}\"]",
                    progs("composed_serve.py"),
                    log.to_string_lossy()
                ),
                ", \"timeout\": 1000, \"effect\": true",
            )],
        ),
    );
    let inputs = inputs_file(&temp, &[("0", "src", "{}")]);
    let out = run_cli(&temp, &net, &inputs, &["--trace", &temp.path("t.json").to_string_lossy()]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let said = std::fs::read_to_string(&log).unwrap_or_default();
    assert_eq!(
        said, "{\"what\":\"start\",\"re\":1}\n{\"what\":\"cancel\",\"re\":1}\n",
        "the effect call received its cancellation"
    );
    let trace = std::fs::read_to_string(temp.path("t.json")).unwrap();
    assert!(
        has(&trace, "\"type\":\"unknown\"") && has(&trace, "\"code\":\"timeout\""),
        "{}",
        trace
    );
    assert!(
        !has(&trace, "\"what\":\"term\"") && !has(&trace, "\"what\":\"restart\""),
        "{}",
        trace
    );
}

#[test]
fn l1_ping_and_pong() {
    // Long idle gap with a short ping interval: pings are answered and
    // nobody hangs.
    let temp = Temp::new("l1-ping");
    // The network file is rewritten from the same shape the other tests use;
    // its path is read again, at the run, below.
    temp.write("network.json", &serve_network(10, 2000));
    let p2 = temp.path("i2.jsonl");
    std::fs::write(
        &p2,
        "{\"at\":0,\"source\":\"src\",\"payload\":{\"n\":1}}\n{\"at\":0,\"source\":\"src\",\"payload\":{\"n\":2}}\n",
    )
    .unwrap();
    let out = run_with_env(
        &temp,
        &temp.path("network.json"),
        &p2,
        &["--trace", &temp.path("t.json").to_string_lossy(), "--ping", "150"],
        &[],
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let trace = std::fs::read_to_string(temp.path("t.json")).unwrap();
    assert!(!has(&trace, "\"code\":\"crash\""), "no hang: {}", trace);
    assert_eq!(stdout(&out).lines().count(), 2);
}

#[test]
fn l1_hang_on_pong() {
    // A process that never pongs: the pong deadline hangs it, the calls fail,
    // and the neuron restarts (3.2; the restart note is written, 6.3).
    let temp = Temp::new("l1-hang");
    let net = temp.write(
        "network.json",
        &network(
            "",
            &[(
                "s",
                "\"serve\"",
                &format!("[\"python3\", \"{}\"]", progs("serve_hang.py")),
                // Also the limit of its first start, and Python can take over 300 ms.
                ", \"timeout\": 2000",
            )],
        ),
    );
    let inputs = inputs_file(&temp, &[("0", "src", "{\"n\": 1}")]);
    let out = run_cli(
        &temp,
        &net,
        &inputs,
        &["--trace", &temp.path("t.json").to_string_lossy(), "--ping", "200"],
    );
    assert!(out.status.success());
    let trace = std::fs::read_to_string(temp.path("t.json")).unwrap();
    // The hang is of an idle process: the restart note is the fact; a crash
    // would be of a call. Either way the run ends and reports the term.
    assert!(has(&trace, "\"what\":\"term\"") || has(&trace, "\"what\":\"restart\""), "{}", trace);
    assert!(out.status.success());
}

#[test]
fn l1_crash_and_restart() {
    // A process that dies before its call answers: the call fails with crash,
    // the process restarts with the backoff, and the next call answers (3.2).
    let temp = Temp::new("l1-crash");
    temp.write(
        "network.json",
        &network(
            "",
            &[(
                "s",
                "\"serve\"",
                &format!("[\"python3\", \"{}\"]", progs("serve_crash.py")),
                ", \"timeout\": 2000",
            )],
        ),
    );
    let p = temp.path("inputs.jsonl");
    std::fs::write(
        &p,
        "{\"at\":0,\"source\":\"src\",\"payload\":{\"n\":1}}\n{\"at\":300,\"source\":\"src\",\"payload\":{\"n\":2}}\n",
    )
    .unwrap();
    let out = run_cli(
        &temp,
        &temp.path("network.json"),
        &p,
        &["--trace", &temp.path("t.json").to_string_lossy()],
    );
    let trace = std::fs::read_to_string(temp.path("t.json")).unwrap();
    assert!(
        has(&trace, "\"code\":\"crash\"") && has(&trace, "process failed"),
        "crash: {}",
        trace
    );
    assert!(has(&trace, "\"what\":\"restart\""), "restart: {}", trace);
    // The restarted process answers the second call.
    assert_eq!(count(&stdout(&out), "\"seen\":"), 1, "{}", stdout(&out));
    assert!(out.status.success());
}

#[test]
fn l1_junk_line_fails_one_call() {
    let temp = Temp::new("l1-junk");
    let net = temp.write(
        "network.json",
        &network(
            "",
            &[(
                "s",
                "\"serve\"",
                &format!("[\"python3\", \"{}\"]", progs("serve_junk.py")),
                ", \"timeout\": 2000",
            )],
        ),
    );
    let inputs = inputs_file(&temp, &[("0", "src", "{}")]);
    let out = run_cli(&temp, &net, &inputs, &["--trace", &temp.path("t.json").to_string_lossy()]);
    assert!(out.status.success());
    let trace = std::fs::read_to_string(temp.path("t.json")).unwrap();
    // The note carries the line (from 1, ready included) and its text; the
    // junk error follows the note (6.3).
    assert!(has(&trace, "\"what\":\"junk\",\"line\""), "{}", trace);
    assert!(has(&trace, "junk on stdout: this line is junk"), "{}", trace);
}

#[test]
fn l1_overlong_line() {
    let temp = Temp::new("l1-longline");
    let net = temp.write(
        "network.json",
        &network(
            "",
            &[(
                "s",
                "\"serve\"",
                &format!("[\"python3\", \"{}\"]", progs("serve_longline.py")),
                ", \"timeout\": 2000",
            )],
        ),
    );
    let inputs = inputs_file(&temp, &[("0", "src", "{}")]);
    let out = run_cli(&temp, &net, &inputs, &["--trace", &temp.path("t.json").to_string_lossy()]);
    assert!(out.status.success());
    let trace = std::fs::read_to_string(temp.path("t.json")).unwrap();
    assert!(has(&trace, "\"code\":\"output\"") && has(&trace, "output too large"), "{}", trace);
}

#[test]
fn l1_protocol_error() {
    let temp = Temp::new("l1-protocol");
    let net = temp.write(
        "network.json",
        &network(
            "",
            &[(
                "s",
                "\"serve\"",
                &format!("[\"python3\", \"{}\"]", progs("serve_reject.py")),
                ", \"timeout\": 2000",
            )],
        ),
    );
    let inputs = inputs_file(&temp, &[("0", "src", "{}")]);
    let out = run_cli(&temp, &net, &inputs, &["--trace", &temp.path("t.json").to_string_lossy()]);
    assert!(out.status.success());
    let trace = std::fs::read_to_string(temp.path("t.json")).unwrap();
    assert!(
        has(&trace, "\"code\":\"protocol\"") && has(&trace, "protocol: to names"),
        "{}",
        trace
    );
}

// -- The run command's surfaces ----------------------------------------------

#[test]
fn run_refuses_https_without_curl() {
    // An `https://` neuron needs the system's `curl` (decision 0044); without
    // one the run is refused at the start. The reason names the neuron and
    // what is missing. What it does with one: tests/https.rs.
    let temp = Temp::new("run-https");
    let net = temp.write("network.json", &network("", &[("h", "\"http\"", "\"https://127.0.0.1:9/x\"", "")]));
    let inputs = inputs_file(&temp, &[("0", "src", "{}")]);
    let out = run_with_env(&temp, &net, &inputs, &[], &[("PATH", "/nowhere")]);
    assert!(!out.status.success());
    let err = stderr(&out);
    assert!(has(&err, "refused the run"), "{}", err);
    assert!(has(&err, "https needs the system's `curl`"), "{}", err);
    assert!(has(&err, "'h'"), "{}", err);
}

#[test]
fn run_refuses_a_file_that_does_not_check() {
    let temp = Temp::new("run-check-fail");
    let net = temp.write(
        "network.json",
        &network(
            "",
            &[("b", "\"run\"", "[\"python3\", \"-c\", \"pass\"]", ", \"cost\": {\"credits\": 3}")],
        ),
    );
    let mut with_budget = std::fs::read_to_string(&net).unwrap();
    with_budget = with_budget.replace(
        "\"description\": \"a test network\",",
        "\"description\": \"a test network\",\n  \"budget\": {},",
    );
    std::fs::write(&net, with_budget).unwrap();
    let inputs = inputs_file(&temp, &[("0", "src", "{}")]);
    let out = run_cli(&temp, &net, &inputs, &[]);
    assert!(!out.status.success());
    assert!(has(&stderr(&out), "empty"), "{}", stderr(&out));
}

#[test]
fn deep_input_json_is_refused_without_aborting() {
    let temp = Temp::new("deep-input");
    let net = temp.write("network.json", &network("", &[]));
    let deep = format!("{}null{}", "[".repeat(100_000), "]".repeat(100_000));
    let inputs = inputs_file(&temp, &[("0", "src", &deep)]);
    let out = run_cli(&temp, &net, &inputs, &[]);
    assert_eq!(out.status.code(), Some(1), "the process did not exit cleanly");
    let err = stderr(&out);
    assert!(has(&err, "line 1: not JSON") && has(&err, "nesting limit of 128 exceeded"), "{err}");
}

/// What breaks JSON's grammar is refused where it comes in, never put right on
/// the way (#41): in the inputs, in the network file and in a program's output.
#[test]
fn malformed_json_is_refused_and_not_put_right() {
    let temp = Temp::new("malformed");
    let cat = |ground: &str| temp.write("network.json", &network(ground, &[("a", "\"run\"", "[\"/bin/cat\"]", "")]));
    let good = inputs_file(&temp, &[("0", "src", "1")]);
    let out = run_cli(&temp, &cat("\"ground\": {\"base\": 1.}"), &good, &[]);
    assert_eq!((out.status.code(), stdout(&out).as_str()), (Some(1), ""), "{}", stderr(&out));
    assert!(has(&stderr(&out), "not JSON"), "{}", stderr(&out));
    for payload in ["01", "-.1", "\"a\tb\""] {
        let inputs = inputs_file(&temp, &[("0", "src", payload)]);
        let out = run_cli(&temp, &cat(""), &inputs, &[]);
        assert_eq!(
            (out.status.code(), stdout(&out).as_str()),
            (Some(1), ""),
            "{payload}: {}",
            stderr(&out)
        );
        assert!(has(&stderr(&out), "line 1: not JSON"), "{payload}: {}", stderr(&out));
    }
    let spaced = temp.write("spaced.jsonl", "\u{a0}{\"at\": 0, \"source\": \"src\", \"payload\": 1}\u{c}\n");
    let out = run_cli(&temp, &cat(""), &spaced, &[]);
    assert_eq!((out.status.code(), stdout(&out).as_str()), (Some(1), ""), "{}", stderr(&out));
    assert!(has(&stderr(&out), "line 1: not JSON"), "{}", stderr(&out));
    for printed in ["01", "1.", r#"\"a\\tb\""#, r#"\"a\\nb\""#] {
        let run = format!(r#"["/usr/bin/printf", "{printed}"]"#);
        let net = temp.write("network.json", &network("", &[("a", "\"run\"", &run, "")]));
        let good = inputs_file(&temp, &[("0", "src", "1")]);
        let trace = temp.path("t.json");
        let out = run_cli(&temp, &net, &good, &["--trace", &trace.to_string_lossy()]);
        let trace = std::fs::read_to_string(trace).unwrap();
        assert_eq!(stdout(&out), "", "{printed}: {}", stderr(&out));
        assert!(has(&trace, "\"code\":\"junk\""), "{printed}: {trace}");
    }
}

/// A byte that is not UTF-8 is not JSON text (3.1): the output is junk, never
/// an answer with the byte replaced.
#[test]
fn l0_output_that_is_not_utf8_is_junk() {
    let temp = Temp::new("l0-utf8");
    let net = temp.write(
        "network.json",
        &network("", &[("j", "\"run\"", r#"["/bin/sh", "-c", "printf '\"\\377\"'"]"#, "")]),
    );
    let inputs = inputs_file(&temp, &[("0", "src", "1")]);
    let trace = temp.path("t.json");
    let out = run_cli(&temp, &net, &inputs, &["--trace", &trace.to_string_lossy()]);
    let trace = std::fs::read_to_string(trace).unwrap();
    assert_eq!(stdout(&out), "", "a replaced byte was printed as an answer");
    assert!(has(&trace, "\"code\":\"junk\"") && has(&trace, "not JSON: "), "{trace}");
    assert!(!has(&trace, "\"type\":\"answer\""), "{trace}");
}

/// The same at level 1, whose framing is UTF-8 (3.2): the line is junk, which
/// fails the one call running. Text in UTF-8 beyond ASCII still answers.
#[test]
fn l1_line_that_is_not_utf8_is_junk() {
    let temp = Temp::new("l1-utf8");
    let command = format!("[\"python3\", \"{}\"]", progs("serve_utf8.py"));
    let net = temp.write("network.json", &network("", &[("s", "\"serve\"", &command, ", \"timeout\": 5000")]));
    let inputs = inputs_file(&temp, &[("0", "src", "\"bad\""), ("300", "src", "\"good\"")]);
    let trace = temp.path("t.json");
    let out = run_cli(&temp, &net, &inputs, &["--trace", &trace.to_string_lossy()]);
    let trace = std::fs::read_to_string(trace).unwrap();
    assert_eq!(stdout(&out), "\u{e9}\n", "{trace}");
    assert_eq!(count(&trace, "\"type\":\"answer\""), 1, "{trace}");
    assert!(has(&trace, "\"what\":\"junk\"") && has(&trace, "junk on stdout"), "{trace}");
}

#[test]
fn deep_process_output_is_junk_without_aborting() {
    let temp = Temp::new("deep-output");
    let deep = format!("{}null{}", "[".repeat(100_000), "]".repeat(100_000));
    let script = temp.write("deep.sh", &format!("#!/bin/sh\nprintf '%s' '{deep}'\n"));
    let net = temp.write(
        "network.json",
        &network("", &[("j", "\"run\"", &format!("[\"sh\", \"{}\"]", script.to_string_lossy()), "")]),
    );
    let inputs = inputs_file(&temp, &[("0", "src", "{}")]);
    let out = run_cli(&temp, &net, &inputs, &["--trace", &temp.path("t.json").to_string_lossy()]);
    assert!(out.status.success(), "the engine survived: {}", stderr(&out));
    let trace = std::fs::read_to_string(temp.path("t.json")).unwrap();
    assert!(
        has(&trace, "\"code\":\"junk\"") && count(&trace, "\"type\":\"error\"") == 1,
        "{trace}"
    );
}

#[test]
fn overflowing_input_is_refused_before_a_program_or_output() {
    let temp = Temp::new("overflow-input");
    let net = temp.write("network.json", &network("", &[("a", "\"run\"", "[\"/bin/cat\"]", "")]));
    let inputs = inputs_file(&temp, &[("0", "src", "1e400")]);
    let out = run_cli(
        &temp,
        &net,
        &inputs,
        &["--trace", "trace.json", "--stream", "stream.jsonl", "--result", "result.json"],
    );
    assert_eq!(out.status.code(), Some(1));
    let error = stderr(&out);
    assert!(
        error.contains("line 1: not JSON") && error.contains("1e400") && error.contains("finite"),
        "{error}"
    );
    for path in ["trace.json", "result.json"] {
        assert!(!temp.path(path).exists(), "a refused run writes no {path}");
    }
    assert_eq!(std::fs::read_to_string(temp.path("stream.jsonl")).expect("stream"), "");
}

#[test]
fn overflowing_ground_configuration_is_refused() {
    let temp = Temp::new("overflow-ground-config");
    let net = temp.write(
        "network.json",
        &network("\"ground\": {\"evaporate\": 1e400}", &[("a", "\"run\"", "[\"/bin/cat\"]", "")]),
    );
    let inputs = inputs_file(&temp, &[("0", "src", "1")]);
    let out = run_cli(&temp, &net, &inputs, &[]);
    assert_eq!(out.status.code(), Some(1));
    let error = stderr(&out);
    assert!(
        error.contains("not JSON") && error.contains("1e400") && error.contains("finite"),
        "{error}"
    );
}

#[test]
fn overflowing_program_output_is_junk_and_every_artifact_is_json() {
    let temp = Temp::new("overflow-output");
    let net = temp.write(
        "network.json",
        &network("", &[("a", "\"run\"", "[\"/bin/sh\", \"-c\", \"printf 1e400\"]", "")]),
    );
    let inputs = inputs_file(&temp, &[("0", "src", "null")]);
    let out = run_cli(
        &temp,
        &net,
        &inputs,
        &["--trace", "trace.json", "--stream", "stream.jsonl", "--result", "result.json"],
    );
    assert_eq!(out.status.code(), Some(3), "{}", stderr(&out));
    let trace = std::fs::read_to_string(temp.path("trace.json")).expect("trace");
    let stream = std::fs::read_to_string(temp.path("stream.jsonl")).expect("stream");
    let result = std::fs::read_to_string(temp.path("result.json")).expect("result");
    rust_engine::json::parse(&trace).expect("the trace is JSON");
    for line in stream.lines() {
        rust_engine::json::parse(line).expect("each stream line is JSON");
    }
    let result = rust_engine::json::parse(&result).expect("the result is JSON");
    assert_eq!(result.get("ok"), Some(&rust_engine::json::Value::Bool(false)));
    assert!(trace.contains("\"code\":\"junk\"") && trace.contains("1e400"), "{trace}");
}

#[test]
fn the_largest_finite_float_still_round_trips_through_a_program() {
    let temp = Temp::new("finite-boundary");
    let net = temp.write("network.json", &network("", &[("a", "\"run\"", "[\"/bin/cat\"]", "")]));
    let inputs = inputs_file(&temp, &[("0", "src", "1.7976931348623157e308")]);
    let out = run_cli(
        &temp,
        &net,
        &inputs,
        &["--trace", "trace.json", "--stream", "stream.jsonl", "--result", "result.json"],
    );
    assert!(out.status.success(), "{}", stderr(&out));
    let answer = rust_engine::json::parse(stdout(&out).trim()).expect("the answer is JSON");
    let boundary = rust_engine::json::parse("1.7976931348623157e308").expect("the boundary is finite");
    assert_eq!(answer, boundary);
    for path in ["trace.json", "result.json"] {
        let text = std::fs::read_to_string(temp.path(path)).expect(path);
        rust_engine::json::parse(&text).unwrap_or_else(|error| panic!("{path}: {error}"));
    }
    for line in std::fs::read_to_string(temp.path("stream.jsonl")).expect("stream").lines() {
        rust_engine::json::parse(line).expect("each stream line is JSON");
    }
}

#[test]
fn run_resolves_a_file_named_bare_against_the_callers_cwd() {
    // The declaring file's directory is the working directory of its neurons
    // (2.4); a file named bare (no directory in the argument) sits in the
    // caller's cwd, whose directory the spawns must be able to chdir to.
    let temp = Temp::new("run-bare");
    let _net = temp.write(
        "network.json",
        &network("", &[("a", "\"run\"", &format!("[\"sh\", \"{}\"]", progs("quiet.sh")), "")]),
    );
    let inputs = inputs_file(&temp, &[("0", "src", "{}")]);
    let mut cmd = Command::new(engine());
    cmd.arg("run")
        .arg(temp.path("network.json").file_name().unwrap())
        .arg("--inputs")
        .arg(inputs.to_string_lossy().as_ref());
    cmd.current_dir(temp.dir.clone());
    let out = cmd.output().expect("the engine runs");
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out), ""); // the quiet prints nothing
}

// -- The trace and the stream -------------------------------------------------

#[test]
fn trace_carries_a_neurons_at() {
    // Decision 0025: a trace's neuron shape carries the network file's `at`
    // when it has one, because a drawing tool reads a trace and nowhere else.
    // Nothing acts on it; a neuron without one simply has no `at` member.
    let temp = Temp::new("trace-at");
    let net = temp.write(
        "network.json",
        &network(
            "",
            &[
                (
                    "a",
                    "\"run\"",
                    &format!("[\"sh\", \"{}\"]", progs("quiet.sh")),
                    ", \"at\": [-2.5, 0, 1.25]",
                ),
                ("b", "\"run\"", &format!("[\"sh\", \"{}\"]", progs("quiet.sh")), ""),
            ],
        ),
    );
    let inputs = inputs_file(&temp, &[("0", "src", "{}")]);
    let out = run_cli(&temp, &net, &inputs, &["--trace", &temp.path("t.json").to_string_lossy()]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let trace = std::fs::read_to_string(temp.path("t.json")).unwrap();
    assert!(has(&trace, "\"at\":[-2.5,0,1.25]"), "{}", trace);
    assert_eq!(count(&trace, "\"at\":"), 1, "only the neuron that has one: {}", trace);
}

#[test]
fn trace_carries_a_links_label() {
    // Decision 0026: a trace's link entry carries the network file's `label`
    // when it has one, because a drawing tool reads a trace and nowhere else.
    // Nothing acts on it; a link without one simply has no `label` member.
    let temp = Temp::new("trace-link-label");
    let net = temp.write(
        "network.json",
        &format!(
            "{{\n  \"version\": 0,\n  \"name\": \"link-label\",\n  \"description\": \"a test network\",\n  \"neurons\": [\n    {{\"id\": \"src\", \"description\": \"in\", \"source\": true}},\n    {{\"id\": \"a\", \"description\": \"a\", \"run\": [\"sh\", \"{}\"]}},\n    {{\"id\": \"b\", \"description\": \"b\", \"run\": [\"sh\", \"{}\"]}}\n  ],\n  \"links\": [\n    {{\"from\": \"src\", \"to\": \"a\", \"label\": \"tcp/5432\"}},\n    {{\"from\": \"a\", \"to\": \"b\"}}\n  ]\n}}\n",
            progs("quiet.sh"),
            progs("quiet.sh")
        ),
    );
    let inputs = inputs_file(&temp, &[("0", "src", "{}")]);
    let out = run_cli(&temp, &net, &inputs, &["--trace", &temp.path("t.json").to_string_lossy()]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let trace = std::fs::read_to_string(temp.path("t.json")).unwrap();
    assert!(has(&trace, "\"label\":\"tcp/5432\""), "{}", trace);
    assert_eq!(count(&trace, "\"label\":"), 1, "only the link that has one: {}", trace);
}

#[test]
fn trace_header_and_stream_lines() {
    let temp = Temp::new("trace-stream");
    let net = temp.write("network.json", &serve_network(10, 3000));
    let inputs = inputs_file(&temp, &[("0", "src", "{\"n\": 5}")]);
    let out = run_cli(
        &temp,
        &net,
        &inputs,
        &[
            "--trace",
            &temp.path("t.json").to_string_lossy(),
            "--stream",
            &temp.path("s.jsonl").to_string_lossy(),
        ],
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let trace = std::fs::read_to_string(temp.path("t.json")).unwrap();
    // The header of format v1 (docs/TRACE.md), with the engine named.
    assert!(has(&trace, "\"format\": \"agent-neuron-trace\""), "{}", trace);
    assert!(has(&trace, "\"version\": 1"));
    assert!(has(&trace, &format!("\"library\": \"{}\"", env!("CARGO_PKG_VERSION"))));
    assert!(has(&trace, "\"engine\": \"agent-neuron-rust\""));
    // The header's `ids`: the two id kinds the format names, both numbered
    // per run by this engine (written whenever the trace is written).
    assert!(
        has(&trace, "\"ids\": {\"signal\":\"run-numbered\",\"trace\":\"run-numbered\"}"),
        "{}",
        trace
    );
    assert!(has(&trace, "\"demo\": \"test\""));
    assert!(has(&trace, "\"summary\": {}"));
    // Every signal's fields and the finished at the end; the events are one
    // per line.
    assert!(
        has(&trace, "\"replaces\":\"k\"") || has(&trace, "\"type\":\"finished\""),
        "{}",
        trace
    );
    assert!(has(&trace, "\"type\":\"finished\""));
    // The stream file: the same events, one JSON object per line.
    let stream = std::fs::read_to_string(temp.path("s.jsonl")).unwrap();
    assert!(stream.ends_with('\n'));
    for line in stream.lines() {
        assert!(line.starts_with('{') && line.ends_with('}'), "{}", line);
    }
    // The stream is the trace: counting the trace's events lines matches.
    assert_eq!(stream.lines().count(), count(&trace, "\n    {\"type\":"));
}

#[test]
fn stream_pipe_without_reader_is_off() {
    // A pipe with no reader: the stream is off, with one message on stderr,
    // and the run itself is unaffected (9.1).
    let temp = Temp::new("stream-pipe");
    temp.write("network.json", &serve_network(10, 2000));
    std::fs::create_dir(temp.path("d")).unwrap();
    let fifo = temp.path("d").join("events.fifo");
    make_fifo(&fifo);
    let inputs = inputs_file(&temp, &[("0", "src", "{\"n\": 1}")]);
    let out = run_cli(&temp, &temp.path("network.json"), &inputs, &["--stream", &fifo.to_string_lossy()]);
    assert!(out.status.success(), "the run never waits on a stream: {}", stderr(&out));
    assert!(has(&stderr(&out), "no reader"), "{}", stderr(&out));
}

/// A stream that never opened, for want of a reader or a place to write, has
/// no record to check the trace against: the trace is written, the run is fine.
#[test]
fn a_stream_that_is_off_leaves_the_trace_and_the_exit_code_alone() {
    let temp = Temp::new("stream-off-trace");
    temp.write("network.json", &serve_network(10, 2000));
    let fifo = temp.path("events.fifo");
    make_fifo(&fifo);
    let inputs = inputs_file(&temp, &[("0", "src", "{\"n\": 1}")]);
    let trace = temp.path("t.json").to_string_lossy().to_string();
    for stream in [fifo, temp.path("missing").join("events.jsonl")] {
        let _ = std::fs::remove_file(&trace);
        let args = ["--stream", &stream.to_string_lossy(), "--trace", &trace];
        let out = run_cli(&temp, &temp.path("network.json"), &inputs, &args);
        let said = stderr(&out);
        assert!(out.status.success(), "{said}");
        assert!(has(&said, &stream.to_string_lossy()), "the stream's message: {said}");
        assert!(!has(&said, "self-check"), "{said}");
        assert!(!trace_event_lines(&temp).is_empty());
    }
}

/// Runs the engine with its stream on a pipe whose reader has it open but
/// takes nothing for `pause_ms`, then reads to the end: what the reader got.
fn run_with_paused_reader(temp: &Temp, inputs: &Path, pause_ms: u64) -> (Output, String, Duration) {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    #[cfg(target_vendor = "apple")]
    const O_NONBLOCK: i32 = 0x0004;
    #[cfg(not(target_vendor = "apple"))]
    const O_NONBLOCK: i32 = 0x0800;
    std::fs::create_dir(temp.path("d")).unwrap();
    let fifo = temp.path("d").join("events.fifo");
    make_fifo(&fifo);
    let mut reader = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(O_NONBLOCK)
        .open(&fifo)
        .expect("the reader opens first");
    let began = Instant::now();
    let mut child = Command::new(engine())
        .arg("run")
        .arg(temp.path("network.json"))
        .arg("--inputs")
        .arg(inputs)
        .arg("--trace")
        .arg(temp.path("t.json"))
        .arg("--stream")
        .arg(&fifo)
        .current_dir(temp.dir.clone())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("the engine starts");
    let pause = Duration::from_millis(pause_ms);
    let mut exited = None;
    while began.elapsed() < pause && exited.is_none() {
        std::thread::sleep(Duration::from_millis(5));
        exited = child.try_wait().unwrap().map(|_| began.elapsed());
    }
    let mut got = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        // Asked before the read, so nothing written before the exit is missed.
        let gone = exited.is_some() || child.try_wait().unwrap().is_some();
        if gone {
            exited.get_or_insert_with(|| began.elapsed());
        }
        match reader.read(&mut buf) {
            Ok(n) if n > 0 => got.extend_from_slice(&buf[..n]),
            _ if gone => break,
            _ => std::thread::sleep(Duration::from_millis(2)),
        }
        assert!(began.elapsed() < Duration::from_secs(30), "the run never ended");
    }
    let out = child.wait_with_output().unwrap();
    (out, String::from_utf8(got).unwrap(), exited.unwrap())
}

/// Inputs whose events overfill any pipe's buffer several times, and are
/// still coming 600 ms into the run (a trace cuts one payload to 2000
/// characters, so it takes many).
fn filling_inputs(temp: &Temp) -> PathBuf {
    filling_inputs_every(temp, 5)
}

fn filling_inputs_every(temp: &Temp, ms: usize) -> PathBuf {
    let payload = format!("{{\"n\": 1, \"pad\": \"{}\"}}", "x".repeat(1800));
    let times: Vec<String> = (0..120).map(|i| (i * ms).to_string()).collect();
    let entries: Vec<(&str, &str, &str)> = times.iter().map(|at| (at.as_str(), "src", payload.as_str())).collect();
    inputs_file(temp, &entries)
}

/// The trace's events, each as the one line the stream writes for it.
fn trace_event_lines(temp: &Temp) -> Vec<String> {
    std::fs::read_to_string(temp.path("t.json"))
        .unwrap()
        .lines()
        .filter(|l| l.starts_with("    {\"type\":"))
        .map(|l| l.trim_start().trim_end_matches(',').to_string())
        .collect()
}

#[test]
fn a_stream_reader_that_resumes_within_the_grace_gets_every_event_whole() {
    let temp = Temp::new("stream-resume");
    temp.write("network.json", &serve_network(1, 5000));
    let inputs = filling_inputs(&temp);
    let (out, stream, _) = run_with_paused_reader(&temp, &inputs, 400);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert!(!has(&stderr(&out), "cut off"), "{}", stderr(&out));
    // The stream is the trace (9.1): the same lines, none split, joined or missing.
    let events = trace_event_lines(&temp);
    assert!(
        events.iter().map(String::len).sum::<usize>() > 200_000,
        "too few events to fill a pipe"
    );
    assert!(stream.ends_with('\n'), "the last line is whole");
    let lines: Vec<&str> = stream.lines().collect();
    assert_eq!(lines.len(), events.len(), "events missing or joined");
    for (i, (line, event)) in lines.iter().zip(&events).enumerate() {
        assert!(line == event, "line {i} is not event {i}");
    }
}

#[test]
fn a_stream_reader_that_never_resumes_is_cut_off_after_the_grace() {
    let temp = Temp::new("stream-cut");
    temp.write("network.json", &serve_network(1, 5000));
    let inputs = filling_inputs(&temp);
    let (out, stream, took) = run_with_paused_reader(&temp, &inputs, 15_000);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert_eq!(count(&stderr(&out), "cut off"), 1, "{}", stderr(&out));
    assert!(took < Duration::from_secs(12), "the stream held the run up: {took:?}");
    // What was written is a prefix of the trace's lines: nothing follows the cut.
    let whole: String = trace_event_lines(&temp).iter().map(|l| format!("{l}\n")).collect();
    assert!(!stream.is_empty() && stream.len() < whole.len());
    assert!(whole.starts_with(&stream), "something follows the abandoned line");
}

/// The engine with its stream on `/dev/fd/3`, a pipe or socket it inherits
/// already open, as a shell's `--stream >(cmd)` passes it. The stream's end is
/// the command's `stdout`; stderr goes to `stderr.log`.
fn inherited_stream_command(temp: &Temp, inputs: &Path) -> Command {
    let mut command = Command::new("/bin/sh");
    command
        .args(["-c", "exec \"$0\" \"$@\" 3>&1 1>/dev/null"])
        .arg(engine())
        .arg("run")
        .arg(temp.path("network.json"))
        .arg("--inputs")
        .arg(inputs)
        .arg("--trace")
        .arg(temp.path("t.json"))
        .args(["--stream", "/dev/fd/3"])
        .current_dir(temp.dir.clone())
        .stdout(std::process::Stdio::piped())
        .stderr(std::fs::File::create(temp.path("stderr.log")).unwrap());
    command
}

/// The run ends though nobody reads its stream, with one cut-off and its trace.
fn assert_unread_stream_is_cut_off(temp: &Temp, child: &mut std::process::Child) {
    let began = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if began.elapsed() > Duration::from_secs(12) {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("the stream held the run up");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let said = std::fs::read_to_string(temp.path("stderr.log")).unwrap();
    assert!(status.success(), "{said}");
    assert_eq!(count(&said, "cut off"), 1, "{said}");
    assert!(!trace_event_lines(temp).is_empty(), "the trace is written all the same");
}

#[test]
fn an_inherited_pipe_nobody_reads_never_holds_the_run() {
    let temp = Temp::new("stream-inherited-cut");
    temp.write("network.json", &serve_network(1, 5000));
    let mut child = inherited_stream_command(&temp, &filling_inputs(&temp)).spawn().unwrap();
    let _unread = child.stdout.take().unwrap();
    assert_unread_stream_is_cut_off(&temp, &mut child);
}

/// Node gives a child sockets where a shell gives it pipes.
#[cfg(target_vendor = "apple")]
#[test]
fn an_inherited_socket_nobody_reads_never_holds_the_run() {
    let temp = Temp::new("stream-inherited-socket");
    temp.write("network.json", &serve_network(1, 5000));
    let (_unread, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
    let mut command = inherited_stream_command(&temp, &filling_inputs(&temp));
    let mut child = command.stdout(std::os::fd::OwnedFd::from(theirs)).spawn().unwrap();
    drop(command);
    assert_unread_stream_is_cut_off(&temp, &mut child);
}

#[test]
fn an_inherited_pipe_whose_reader_resumes_gets_every_event_whole() {
    use std::io::Read;
    let temp = Temp::new("stream-inherited-resume");
    temp.write("network.json", &serve_network(1, 5000));
    let mut child = inherited_stream_command(&temp, &filling_inputs(&temp)).spawn().unwrap();
    std::thread::sleep(Duration::from_millis(400));
    let mut stream = String::new();
    child.stdout.take().unwrap().read_to_string(&mut stream).unwrap();
    let status = child.wait().unwrap();
    let said = std::fs::read_to_string(temp.path("stderr.log")).unwrap();
    assert!(status.success(), "{said}");
    let whole: String = trace_event_lines(&temp).iter().map(|l| format!("{l}\n")).collect();
    assert!(
        stream == whole,
        "the stream is not the trace: {} of {} bytes",
        stream.len(),
        whole.len()
    );
}

/// The command's engine under a file size limit, which stands in for a full
/// disk: a write past it fails.
fn run_with_a_file_limit(temp: &Temp, args: &[&str], stdin: std::process::Stdio) -> Output {
    Command::new("/bin/sh")
        .args(["-c", "trap '' XFSZ; ulimit -f 8; exec \"$0\" \"$@\""])
        .arg(engine())
        .arg("run")
        .arg(temp.path("network.json"))
        .args(args)
        .current_dir(temp.dir.clone())
        .stdin(stdin)
        .output()
        .expect("the engine runs")
}

/// A stream file that can take no more: the run goes on (9.1), and says once
/// that the file is not the whole of it, and why.
#[test]
fn a_stream_that_cannot_be_written_says_so_once() {
    let temp = Temp::new("stream-full");
    temp.write("network.json", &serve_network(1, 5000));
    let inputs = filling_inputs_every(&temp, 0);
    let args = ["--inputs", &inputs.to_string_lossy(), "--stream", "s.jsonl"];
    let out = run_with_a_file_limit(&temp, &args, std::process::Stdio::null());
    let said = stderr(&out);
    assert!(out.status.success(), "{said}");
    assert!(has(&said, "ran "), "the run is whole: {said}");
    assert_eq!(count(&said, "the stream cannot be written"), 1, "{said}");
    assert!(has(&said, "too large"), "the reason: {said}");
}

/// A live run keeps no other record of its events than the stream.
#[test]
fn a_live_run_says_its_stream_cannot_be_written() {
    let temp = Temp::new("stream-full-live");
    temp.write("network.json", &serve_network(1, 5000));
    let line = format!("{{\"source\": \"src\", \"payload\": {{\"pad\": \"{}\"}}}}\n", "x".repeat(1800));
    let lines = temp.write("lines.jsonl", &line.repeat(40));
    let stdin = std::fs::File::open(lines).unwrap().into();
    let out = run_with_a_file_limit(&temp, &["--inputs", "-", "--stream", "s.jsonl"], stdin);
    let said = stderr(&out);
    assert!(out.status.success(), "{said}");
    assert_eq!(count(&said, "the stream cannot be written"), 1, "{said}");
}

/// A reader that closes its end has had what it wanted (`| head`): no word of it.
#[test]
fn a_reader_that_closes_its_stream_is_no_failure() {
    let temp = Temp::new("stream-closed");
    temp.write("network.json", &serve_network(1, 5000));
    let mut child = inherited_stream_command(&temp, &filling_inputs(&temp)).spawn().unwrap();
    drop(child.stdout.take());
    assert!(child.wait().unwrap().success());
    let said = std::fs::read_to_string(temp.path("stderr.log")).unwrap();
    assert!(has(&said, "ran ") && !has(&said, "the stream"), "{said}");
}

/// `--stream /dev/stdout | consumer`: the answers go down the same pipe, so a
/// consumer that pauses must not find one inside a line of the other.
#[test]
fn a_stream_on_the_runs_own_stdout_never_splits_a_line() {
    use std::io::Read;
    let temp = Temp::new("stream-stdout");
    temp.write("network.json", &network("", &[("echo", "\"run\"", "[\"/bin/cat\"]", "")]));
    let mut child = Command::new(engine())
        .arg("run")
        .arg(temp.path("network.json"))
        .arg("--inputs")
        .arg(filling_inputs_every(&temp, 0))
        .arg("--trace")
        .arg(temp.path("t.json"))
        .args(["--stream", "/dev/stdout"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_millis(600));
    let mut said = String::new();
    child.stdout.take().unwrap().read_to_string(&mut said).unwrap();
    assert!(child.wait().unwrap().success());
    let events = trace_event_lines(&temp);
    let streamed: Vec<&str> = said.lines().filter(|l| l.starts_with("{\"type\":")).collect();
    assert!(streamed == events, "the stream is not the trace");
    for line in said.lines() {
        assert!(rust_engine::json::parse(line).is_ok(), "a split line: {line}");
    }
}

/// The stream on the run's own stderr, unread: the cut-off message would go to
/// the very reader that stopped, so it is kept for the run's end, and the run
/// goes on to write its trace.
#[test]
fn a_stream_on_the_runs_own_stderr_never_holds_the_trace_back() {
    use std::io::Read;
    let temp = Temp::new("stream-stderr");
    temp.write("network.json", &serve_network(1, 5000));
    let trace = temp.path("t.json");
    let mut child = Command::new(engine())
        .arg("run")
        .arg(temp.path("network.json"))
        .arg("--inputs")
        // Still coming when the grace is over, so the reader is cut off.
        .arg(filling_inputs_every(&temp, 15))
        .arg("--trace")
        .arg(&trace)
        .args(["--stream", "/dev/stderr"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut unread = child.stderr.take().unwrap();
    let began = Instant::now();
    while !trace.exists() && began.elapsed() < Duration::from_secs(12) {
        std::thread::sleep(Duration::from_millis(10));
    }
    let written = trace.exists();
    let mut said = String::new();
    unread.read_to_string(&mut said).unwrap();
    assert!(child.wait().unwrap().success());
    assert!(written, "the stream held the trace back");
    assert_eq!(count(&said, "cut off"), 1, "said once the reader is back");
}

// -- A composed neuron whose inside fails (2.6 step 3) ----------------------

/// A composed neuron's `exit` failing is the composed call's `inner` error at
/// once. The inside's last work ends as a host event, and only the wake-ups
/// used to check whether the inside was empty — so the real host hung to the
/// composed call's timeout instead (found building the peer layer, 0013).
#[test]
fn a_composed_neuron_whose_exit_fails_is_an_inner_error() {
    let temp = Temp::new("composed-inner");
    temp.write(
        "inner.network.json",
        r#"{
  "version": 0,
  "name": "inner",
  "neurons": [
    {"id": "entry", "description": "in", "run": ["/bin/cat"]},
    {"id": "exit", "description": "fails", "run": ["/bin/sh", "-c", "exit 3"]}
  ],
  "links": [{"from": "entry", "to": "exit"}],
  "entry": "entry",
  "exit": "exit"
}
"#,
    );
    let net = temp.write(
        "network.json",
        &network("", &[("graph", "\"network\"", "\"inner.network.json\"", ", \"timeout\": 3000")]),
    );
    let inputs = inputs_file(&temp, &[("0", "src", "{\"n\": 1}")]);
    let trace_path = temp.path("trace.json");
    let out = run_cli(&temp, &net, &inputs, &["--trace", &trace_path.to_string_lossy()]);
    assert!(out.status.success(), "the run failed: {}", stderr(&out));
    assert_eq!(stdout(&out), "", "a failing composed neuron answers nothing");
    let trace = std::fs::read_to_string(&trace_path).expect("the trace");
    assert!(
        has(&trace, "\"code\":\"inner\"") && has(&trace, "no answer: an inner neuron failed"),
        "the trace reads: {trace}"
    );
    assert!(!has(&trace, "timed out"), "the composed call waited for its timeout: {trace}");
}

// -- A composed call cuts the work still running inside (2.6 step 2) ---------

/// The `exit`'s first reply is the composed neuron's reply and the remaining
/// inner work is cancelled (2.6 step 2). The inside has a serve neuron with
/// one slot on a slow call: the cut must reach that call — the neuron sees the
/// cancel line and frees its slot — instead of the bookkeeping alone moving on
/// while the real work keeps running (finding 2, 0014).
#[test]
fn a_composed_call_cuts_the_work_still_running_inside() {
    let temp = Temp::new("composed-cut");
    let log = temp.path("slow.log");
    let _ = std::fs::remove_file(&log);
    temp.write(
        "inner.network.json",
        &format!(
            r#"
{{
  "version": 0,
  "name": "inner-cut",
  "neurons": [
    {{"id": "entry", "description": "in", "run": ["/bin/cat"]}},
    {{"id": "slow", "description": "one slow slot", "serve": ["python3", "{}", "1", "1500", "{}"], "timeout": 30000}},
    {{"id": "exit", "description": "answers first", "run": ["/bin/sh", "-c", "sleep 0.3; printf '{{\"fast\":1}}'"]}}
  ],
  "links": [{{"from": "entry", "to": "slow"}}, {{"from": "entry", "to": "exit"}}],
  "entry": "entry",
  "exit": "exit"
}}
"#,
            progs("composed_serve.py"),
            log.to_string_lossy(),
        ),
    );
    let net = temp.write(
        "network.json",
        &network("", &[("graph", "\"network\"", "\"inner.network.json\"", ", \"timeout\": 20000")]),
    );
    let inputs = inputs_file(&temp, &[("0", "src", "{\"n\": 1}")]);
    let out = run_cli(&temp, &net, &inputs, &[]);
    assert!(out.status.success(), "the run failed: {}", stderr(&out));
    assert_eq!(stdout(&out).trim(), "{\"fast\":1}", "the composed answer: {}", stdout(&out));
    let said = std::fs::read_to_string(&log).unwrap_or_default();
    assert!(has(&said, "\"what\":\"start\""), "the inner call began: {said}");
    assert!(has(&said, "\"what\":\"cancel\""), "the cut reached the inner serve: {said}");
}

#[cfg(unix)]
fn make_fifo(path: &Path) {
    use std::os::unix::ffi::OsStrExt;
    // mkfifo via extern "C" (std-only path of this crate).
    // The C call reads up to a NUL byte, which a Rust path does not end with.
    let c = std::ffi::CString::new(path.as_os_str().as_bytes()).expect("a path without NUL");
    assert_eq!(unsafe { mkfifo(c.as_ptr(), 0o644) }, 0, "mkfifo {}", path.display());
}

extern "C" {
    fn mkfifo(path: *const core::ffi::c_char, mode: u32) -> i32;
}

// -- `each` (SPEC 2.4, 4.4, decision 0022) -----------------------------------

/// A source, `list` (a level 0 program that prints the file `printed.json`,
/// with `each`) and `one` (cat), which `list` forwards to.
fn each_network(temp: &Temp, printed: &str) -> PathBuf {
    let file = temp.write("printed.json", printed);
    temp.write(
        "network.json",
        &format!(
            r#"{{
  "version": 0,
  "name": "test",
  "neurons": [
    {{"id": "src", "source": true}},
    {{"id": "list", "run": ["/bin/cat", "{}"], "each": true}},
    {{"id": "one", "run": ["/bin/cat"]}}
  ],
  "links": [{{"from": "src", "to": "list"}}, {{"from": "list", "to": "one"}}]
}}
"#,
            file.to_string_lossy()
        ),
    )
}

#[test]
fn each_forwards_one_signal_per_item() {
    // The program prints an array of three: one answer, three forwards with
    // that answer as their cause, three calls of `one`, whose answers the
    // run prints (it has no outgoing links).
    let temp = Temp::new("each");
    let net = each_network(&temp, "[1, \"two\", {\"n\": 3}]");
    let inputs = inputs_file(&temp, &[("0", "src", "0")]);
    let out = run_cli(&temp, &net, &inputs, &["--trace", &temp.path("t.json").to_string_lossy()]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let text = stdout(&out);
    let mut answers: Vec<&str> = text.lines().collect();
    answers.sort();
    assert_eq!(answers, vec!["1", "two", "{\"n\":3}"], "{}", text);
    let trace = std::fs::read_to_string(temp.path("t.json")).expect("the trace");
    assert_eq!(
        count(&trace, "\"type\":\"answer\""),
        4,
        "one answer of list, three of one: {}",
        trace
    );
    assert_eq!(count(&trace, "\"from\":\"list\",\"to\":[\"one\"]"), 3, "{}", trace);
    assert!(
        has(&trace, "\"data\":[1,\"two\",{\"n\":3}]"),
        "the answer carries the whole array: {}",
        trace
    );
}

#[test]
fn each_fails_an_answer_that_is_not_an_array_and_forwards_nothing_for_an_empty_one() {
    let temp = Temp::new("each-not");
    let net = each_network(&temp, "{\"items\": [1, 2]}");
    let inputs = inputs_file(&temp, &[("0", "src", "0")]);
    let out = run_cli(&temp, &net, &inputs, &["--trace", &temp.path("t.json").to_string_lossy()]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out).trim(), "", "nothing was forwarded");
    let trace = std::fs::read_to_string(temp.path("t.json")).expect("the trace");
    assert!(has(&trace, "\"code\":\"output\""), "{}", trace);
    assert!(has(&trace, "\"message\":\"not an array"), "{}", trace);
    assert!(!has(&trace, "\"type\":\"answer\""), "{}", trace);

    let temp = Temp::new("each-empty");
    let net = each_network(&temp, "[]");
    let inputs = inputs_file(&temp, &[("0", "src", "0")]);
    let out = run_cli(&temp, &net, &inputs, &["--trace", &temp.path("t.json").to_string_lossy()]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out).trim(), "");
    let trace = std::fs::read_to_string(temp.path("t.json")).expect("the trace");
    assert_eq!(count(&trace, "\"type\":\"answer\""), 1, "{}", trace);
    assert!(!has(&trace, "\"from\":\"list\",\"to\":[\"one\"]"), "{}", trace);
    assert!(!has(&trace, "\"type\":\"error\""), "{}", trace);
}

// -- An effect inside a composed neuron (11.5) --------------------------------

/// A composed effect neuron whose one inner neuron is the effect: `sh` reads
/// the input, waits, appends it to `sent.log` beside the file and answers it.
fn composed_effect_network(temp: &Temp, inner_neurons: &str, inner_links: &str, entry: &str, exit: &str, opts: &str) -> PathBuf {
    temp.write(
        "inner.network.json",
        &format!(
            "{{\n  \"version\": 0,\n  \"name\": \"inner\",\n  \"neurons\": [{inner_neurons}],\n  \"links\": [{inner_links}],\n  \"entry\": \"{entry}\",\n  \"exit\": \"{exit}\"\n}}\n"
        ),
    );
    temp.write(
        "network.json",
        &network("", &[("box", "\"network\"", "\"inner.network.json\"", opts)]),
    )
}

const SEND: &str = r#"{"id": "send", "description": "the effect", "run": ["/bin/sh", "-c", "read -r x; sleep 0.8; echo \"$x\" >> sent.log; echo \"$x\""], "effect": true}"#;

/// A newer input does not cut a composed call whose effect has started
/// (11.5): both effects happen, nothing is dropped, the older answer is
/// recorded and not forwarded.
#[test]
fn a_composed_call_is_not_cut_once_its_effect_has_started() {
    let temp = Temp::new("composed-effect-stale");
    let net = composed_effect_network(&temp, SEND, "", "send", "send", ", \"effect\": true, \"timeout\": 5000");
    let inputs = temp.write(
        "inputs.jsonl",
        "{\"at\": 0, \"source\": \"src\", \"payload\": 1, \"replaces\": \"k\"}\n{\"at\": 300, \"source\": \"src\", \"payload\": 2, \"replaces\": \"k\"}\n",
    );
    let trace_path = temp.path("trace.json");
    let out = run_cli(&temp, &net, &inputs, &["--trace", &trace_path.to_string_lossy()]);
    assert!(out.status.success(), "the run failed: {}", stderr(&out));
    let sent = std::fs::read_to_string(temp.path("sent.log")).unwrap_or_default();
    assert_eq!(sent, "1\n2\n", "both effects happened");
    let trace = std::fs::read_to_string(&trace_path).expect("the trace");
    assert!(!has(&trace, "\"type\":\"drop\""), "the stale call was cut: {trace}");
    assert_eq!(count(&trace, "\"forwarded\":false"), 1, "the older answer is marked: {trace}");
    assert!(!has(&trace, "\"send\""), "the inside is sealed: {trace}");
}

/// The timeout of a composed effect call is `unknown` once its effect has
/// started, and it ends the effect call inside (11.5): the program is
/// killed before it writes, and the run does not wait for it.
#[test]
fn a_composed_effect_call_that_times_out_is_unknown_and_its_effect_is_killed() {
    let temp = Temp::new("composed-effect-timeout");
    let net = composed_effect_network(&temp, SEND, "", "send", "send", ", \"effect\": true, \"timeout\": 300");
    let inputs = inputs_file(&temp, &[("0", "src", "1")]);
    let trace_path = temp.path("trace.json");
    let out = run_cli(&temp, &net, &inputs, &["--trace", &trace_path.to_string_lossy()]);
    assert!(out.status.success(), "the run failed: {}", stderr(&out));
    assert_eq!(stdout(&out), "", "a timed-out call answers nothing");
    let trace = std::fs::read_to_string(&trace_path).expect("the trace");
    assert!(
        has(&trace, "\"type\":\"unknown\"") && has(&trace, "\"code\":\"timeout\""),
        "the trace reads: {trace}"
    );
    assert!(!has(&trace, "\"type\":\"error\""), "the timeout is not an error: {trace}");
    assert!(!temp.path("sent.log").exists(), "the effect was killed at the timeout");
}

/// `exit` replies while the effect inside still runs (11.5): the reply is
/// the composed neuron's at once, the effect is not cancelled, and the run
/// ends only when it has: its line is in the log, and the trace's `finished`
/// comes after the effect's 800 ms.
#[test]
fn an_effect_inside_outlives_the_reply_of_exit() {
    let temp = Temp::new("composed-effect-exit");
    let neurons = format!(
        "{}, {}, {}",
        r#"{"id": "entry", "description": "in", "run": ["/bin/cat"]}"#,
        r#"{"id": "exit", "description": "answers first", "run": ["/bin/sh", "-c", "printf '{\"fast\":1}'"]}"#,
        SEND
    );
    let links = r#"{"from": "entry", "to": "exit"}, {"from": "entry", "to": "send"}"#;
    let net = composed_effect_network(&temp, &neurons, links, "entry", "exit", ", \"effect\": true, \"timeout\": 5000");
    let inputs = inputs_file(&temp, &[("0", "src", "7")]);
    let trace_path = temp.path("trace.json");
    let out = run_cli(&temp, &net, &inputs, &["--trace", &trace_path.to_string_lossy()]);
    assert!(out.status.success(), "the run failed: {}", stderr(&out));
    assert_eq!(stdout(&out).trim(), "{\"fast\":1}", "the composed answer: {}", stdout(&out));
    let sent = std::fs::read_to_string(temp.path("sent.log")).unwrap_or_default();
    assert_eq!(sent, "7\n", "the effect ran to its end");
    let trace = std::fs::read_to_string(&trace_path).expect("the trace");
    let finished = trace.find("\"type\":\"finished\"").expect("a finished event");
    let t: u64 = trace[finished..]
        .split("\"t\":")
        .nth(1)
        .and_then(|rest| rest.split(|c: char| !c.is_ascii_digit()).next())
        .and_then(|n| n.parse().ok())
        .expect("the finished event's t");
    assert!(t >= 700, "the trace finished before the effect ended, at {t}: {trace}");
}

// -- retry (SPEC 2.4) ---------------------------------------------------------

/// A program that fails the first time it is called and answers the second:
/// it leaves a file beside the network to know.
const FLAKY: &str =
    r#"["/bin/sh", "-c", "read -r x; if [ -f tried ]; then echo '\"ok\"'; else : > tried; echo 'not yet' >&2; exit 3; fi"]"#;

/// A failed call is started again after the wait (2.4): the error and its
/// `retry` note are in the trace, the answer is the second attempt's, and
/// with `--result` the retried failure does not fail the run.
#[test]
fn retry_starts_a_failed_call_again() {
    let temp = Temp::new("retry");
    let net = temp.write(
        "network.json",
        &network("", &[("work", "\"run\"", FLAKY, ", \"retry\": {\"times\": 2, \"wait\": 300}")]),
    );
    let inputs = inputs_file(&temp, &[("0", "src", "1")]);
    let trace_path = temp.path("trace.json");
    let result_path = temp.path("result.json");
    let out = run_cli(
        &temp,
        &net,
        &inputs,
        &["--trace", &trace_path.to_string_lossy(), "--result", &result_path.to_string_lossy()],
    );
    assert_eq!(
        out.status.code(),
        Some(0),
        "a retried failure does not fail the run: {}",
        stderr(&out)
    );
    assert_eq!(stdout(&out).trim(), "ok", "the second attempt's answer: {}", stdout(&out));
    let trace = std::fs::read_to_string(&trace_path).expect("the trace");
    assert_eq!(count(&trace, "\"type\":\"error\""), 1, "one failed attempt: {trace}");
    assert!(
        has(&trace, "\"what\":\"retry\"") && has(&trace, "\"attempt\":2") && has(&trace, "\"wait\":300"),
        "the retry note: {trace}"
    );
    let answer = trace.find("\"type\":\"answer\"").expect("an answer");
    let t: u64 = trace[answer..]
        .split("\"t\":")
        .nth(1)
        .and_then(|rest| rest.split(|c: char| !c.is_ascii_digit()).next())
        .and_then(|n| n.parse().ok())
        .expect("the answer's t");
    assert!(t >= 300, "the second attempt came before its wait was over, at {t}: {trace}");
    let result = std::fs::read_to_string(&result_path).expect("the result");
    assert!(has(&result, "\"ok\":true"), "the result: {result}");
    assert!(
        has(&result, "\"errors\":0") && has(&result, "\"retried\":1") && has(&result, "\"retried\":true"),
        "the retried failure is listed and not counted as an error: {result}"
    );
}

/// With the attempts used up the last failure is the call's (2.4): two
/// errors in the trace, one note, and `--result` exits 3.
#[test]
fn retry_used_up_fails_the_call() {
    let temp = Temp::new("retry-used-up");
    let net = temp.write(
        "network.json",
        &network(
            "",
            &[(
                "work",
                "\"run\"",
                "[\"/bin/sh\", \"-c\", \"exit 3\"]",
                ", \"retry\": {\"times\": 1}",
            )],
        ),
    );
    let inputs = inputs_file(&temp, &[("0", "src", "1")]);
    let trace_path = temp.path("trace.json");
    let out = run_cli(&temp, &net, &inputs, &["--trace", &trace_path.to_string_lossy(), "--result", "-"]);
    assert_eq!(out.status.code(), Some(3), "the last failure fails the run: {}", stderr(&out));
    let trace = std::fs::read_to_string(&trace_path).expect("the trace");
    assert_eq!(count(&trace, "\"type\":\"error\""), 2, "two failed attempts: {trace}");
    assert_eq!(count(&trace, "\"what\":\"retry\""), 1, "one retry: {trace}");
    let result = stdout(&out);
    assert!(
        has(&result, "\"ok\":false") && has(&result, "\"errors\":1") && has(&result, "\"retried\":1"),
        "the result: {result}"
    );
}

/// A run refused for one of its inputs starts nothing: no program it would
/// have to stop again (decision 0006).
#[test]
fn a_run_refused_for_an_input_starts_no_program() {
    let temp = Temp::new("refused-input");
    let pids = temp.path("pids");
    let net = temp.write(
        "net.json",
        &network(
            "",
            &[(
                "s",
                "\"serve\"",
                &format!("[\"python3\", \"{}\", \"{}\", \"60000\"]", progs("serve_leaves.py"), pids.display()),
                "",
            )],
        ),
    );
    let long = "k".repeat(257);
    for (input, why) in [
        (
            r#"{"at": 0, "source": "src", "payload": 1, "budget": {"credits": 1}}"#.to_string(),
            "carries a budget but the file has none",
        ),
        (
            format!(r#"{{"at": 0, "source": "src", "payload": 1, "replaces": "{long}"}}"#),
            "256 bytes",
        ),
        (
            r#"{"at": 0, "source": "nobody", "payload": 1}"#.to_string(),
            "names 'nobody', which is not a source",
        ),
    ] {
        let inputs = temp.path("refused.jsonl");
        std::fs::write(&inputs, input).expect("the inputs");
        let out = run_cli(&temp, &net, &inputs, &[]);
        let err = String::from_utf8_lossy(&out.stderr).to_string();
        // What did start is ended, so a failing test leaves nothing behind.
        let started = std::fs::read_to_string(&pids).unwrap_or_default();
        for pid in started.lines() {
            let _ = Command::new("/bin/kill")
                .args(["-9", pid])
                .stderr(std::process::Stdio::null())
                .status();
        }
        assert!(!out.status.success() && err.contains(why), "{err}");
        assert_eq!(started, "", "a program was started: {err}");
    }
}

// -- Gather (SPEC 5.5, decision 0031) ----------------------------------------

/// A level 1 neuron with `gather` gets its targets' returns as one signal
/// line, with `payload`, `inputs` and `from` (3.2, 5.5), on the real host.
#[test]
fn l1_gather_gets_one_line_with_from() {
    let temp = Temp::new("l1-gather");
    temp.write(
        "hub.py",
        r#"import json, sys
sys.stdin.readline()
print(json.dumps({"v": 1, "type": "ready"}), flush=True)
for line in sys.stdin:
    m = json.loads(line)
    if m.get("type") != "signal":
        continue
    if "inputs" in m:
        seen = {"inputs": m["inputs"], "from": m["from"], "payload": m["payload"]}
        print(json.dumps({"type": "answer", "re": m["re"], "payload": {"seen": seen}, "to": []}), flush=True)
    else:
        print(json.dumps({"type": "answer", "re": m["re"], "payload": {"go": 1}}), flush=True)
"#,
    );
    let echo = format!("[\"python3\", \"{}\"]", progs("echo.py"));
    let net = temp.write(
        "network.json",
        &format!(
            r#"{{
  "version": 0, "name": "gather", "description": "a hub gathers what two neurons send back",
  "neurons": [
    {{"id": "src", "source": true}},
    {{"id": "hub", "serve": ["python3", "hub.py"], "gather": true, "within": 5000, "maxHops": 6}},
    {{"id": "a", "run": {echo}}},
    {{"id": "b", "run": {echo}}}
  ],
  "links": [
    {{"from": "src", "to": "hub"}},
    {{"from": "hub", "to": "a"}}, {{"from": "hub", "to": "b"}},
    {{"from": "a", "to": "hub"}}, {{"from": "b", "to": "hub"}}
  ]
}}
"#
        ),
    );
    let inputs = inputs_file(&temp, &[("0", "src", "{\"tick\": 1}")]);
    let out = run_cli(&temp, &net, &inputs, &["--stream", "stream.jsonl"]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let stream = std::fs::read_to_string(temp.path("stream.jsonl")).expect("the stream");
    let seen: Vec<&str> = stream.lines().filter(|l| l.contains("\"seen\":{\"inputs\"")).collect();
    assert_eq!(seen.len(), 1, "one gathered call: {stream}");
    let line = seen[0];
    // Both returns, each the echo of the hub's {"go":1}, and who sent each.
    assert_eq!(count(line, "{\"seen\":{\"go\":1}}"), 3, "two inputs and the payload: {line}");
    assert!(has(line, "\"from\":[\"a\",\"b\"]") || has(line, "\"from\":[\"b\",\"a\"]"), "{line}");
}

// -- Count (SPEC 2.11, decision 0031) ----------------------------------------

/// `{i}` in a counted entry's command is each copy's number, on the real host.
#[test]
fn count_puts_each_copys_number_in_its_command() {
    let temp = Temp::new("count-i");
    let net = temp.write(
        "network.json",
        r#"{
  "version": 0, "name": "count", "description": "three copies say their number",
  "neurons": [
    {"id": "src", "source": true},
    {"id": "d", "run": ["sh", "-c", "echo '{\"copy\": {i}}'"], "count": 3}
  ],
  "links": [{"from": "src", "to": "d", "group": true}]
}
"#,
    );
    let inputs = inputs_file(&temp, &[("0", "src", "{}")]);
    let out = run_cli(&temp, &net, &inputs, &["--stream", "stream.jsonl"]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let stream = std::fs::read_to_string(temp.path("stream.jsonl")).expect("the stream");
    for i in 0..3 {
        let from = format!("\"from\":\"d-{i}\"");
        let said = format!("\"data\":{{\"copy\":{i}}}");
        assert!(
            stream
                .lines()
                .any(|l| l.contains("\"type\":\"answer\"") && l.contains(&from) && l.contains(&said)),
            "d-{i} answers {{\"copy\": {i}}}: {stream}"
        );
    }
}

#[test]
fn tally_gives_a_counted_entry_once_and_leaves_the_stream_the_trace() {
    let temp = Temp::new("tally");
    let net = temp.write(
        "network.json",
        r#"{
  "version": 0, "name": "tally", "description": "three copies say their number, tallied",
  "neurons": [
    {"id": "src", "source": true},
    {"id": "d", "run": ["sh", "-c", "echo '{\"copy\": {i}}'"], "count": 3}
  ],
  "links": [{"from": "src", "to": "d", "group": true}]
}
"#,
    );
    let inputs = inputs_file(&temp, &[("0", "src", "{}")]);
    let out = run_cli(
        &temp,
        &net,
        &inputs,
        &[
            "--stream",
            "stream.jsonl",
            "--trace",
            "trace.json",
            "--tally",
            "tally.jsonl",
            "--tally-every",
            "600000",
        ],
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let tally = std::fs::read_to_string(temp.path("tally.jsonl")).expect("the tallies");
    // The one trace's finish leaves the run idle (9.2): one `idle` line, at
    // once, ahead of the window it ended in.
    let idles: Vec<&str> = tally.lines().filter(|l| l.starts_with(r#"{"type":"idle","t":"#)).collect();
    assert_eq!(idles.len(), 1, "one idle: {tally}");
    assert!(tally.starts_with(r#"{"type":"idle","t":"#), "{tally}");
    let lines: Vec<&str> = tally.lines().filter(|l| !l.starts_with(r#"{"type":"idle""#)).collect();
    assert_eq!(lines.len(), 3, "src, d and the link between them, once each: {tally}");
    assert!(
        lines[0].starts_with(
            r#"{"type":"tally","t":600000,"every":600000,"neuron":"d","copies":3,"ended":3,"events":{"answer":3},"ms":{"least":"#
        ),
        "{tally}"
    );
    assert_eq!(
        lines[1],
        r#"{"type":"tally","t":600000,"every":600000,"neuron":"src","events":{"signal":1}}"#
    );
    assert!(lines[2].starts_with(r#"{"type":"tally","t":600000,"every":600000,"link":{"from":"src","to":"d"},"copies":3,"signals":3,"ended":3,"events":{"answer":3},"ms":"#), "{tally}");
    let stream = std::fs::read_to_string(temp.path("stream.jsonl")).expect("the stream");
    assert!(!stream.contains("\"tally\""), "the stream is the trace and nothing else: {stream}");
}

#[test]
fn tally_every_without_tally_is_a_usage_error() {
    let temp = Temp::new("tally-every");
    let net = temp.write(
        "network.json",
        r#"{"version": 0, "name": "t", "neurons": [{"id": "src", "source": true}], "links": []}
"#,
    );
    let inputs = inputs_file(&temp, &[("0", "src", "{}")]);
    let out = run_cli(&temp, &net, &inputs, &["--tally-every", "100"]);
    assert!(!out.status.success());
    assert!(has(&stderr(&out), "usage:"), "{}", stderr(&out));
}

#[test]
fn tally_refuses_what_would_lose_events_or_overflow() {
    let temp = Temp::new("tally-refuses");
    let net = temp.write(
        "network.json",
        r#"{"version": 0, "name": "t", "neurons": [{"id": "src", "source": true}], "links": []}
"#,
    );
    let inputs = inputs_file(&temp, &[("0", "src", "{}")]);
    // One path for both would leave the stream holding tallies.
    let out = run_cli(&temp, &net, &inputs, &["--stream", "both.jsonl", "--tally", "both.jsonl"]);
    assert!(!out.status.success());
    assert!(has(&stderr(&out), "the same path"), "{}", stderr(&out));
    // A window of more than a day is a usage error, not a wrapped number.
    let out = run_cli(&temp, &net, &inputs, &["--tally", "t.jsonl", "--tally-every", "86400001"]);
    assert!(!out.status.success());
    assert!(has(&stderr(&out), "usage:"), "{}", stderr(&out));
    // A live run whose stream has no reader is refused, tallies or not: its
    // events would be kept nowhere.
    let fifo = temp.path("nobody.fifo");
    assert!(Command::new("mkfifo").arg(&fifo).status().expect("mkfifo").success());
    let out = run_cli(&temp, &net, Path::new("-"), &["--stream", "nobody.fifo", "--tally", "t.jsonl"]);
    assert!(!out.status.success(), "stderr: {}", stderr(&out));
    assert!(
        has(&stderr(&out), "needs --stream, and the stream did not open"),
        "{}",
        stderr(&out)
    );
}

// -- Silence (SPEC 2.4 and 3.2, decision 0042) ---------------------------------

fn silence_run(name: &str, says: bool) -> (Output, std::time::Duration) {
    let temp = Temp::new(name);
    let net = temp.write(
        "network.json",
        &format!(
            r#"{{
  "version": "0.16", "name": "silence", "description": "a program that works without reading",
  "neurons": [
    {{"id": "src", "source": true}},
    {{"id": "a", "serve": ["python3", "{}"], "timeout": 7200000, "silence": 2000}}
  ],
  "links": [{{"from": "src", "to": "a"}}]
}}
"#,
            progs("silence_serve.py")
        ),
    );
    let ms = if says { 5000 } else { 60000 };
    let inputs = inputs_file(&temp, &[("0", "src", &format!("{{\"ms\": {ms}, \"says\": {says}}}"))]);
    let began = std::time::Instant::now();
    let out = run_cli(&temp, &net, &inputs, &["--ping", "200", "--trace", "trace.json"]);
    let took = began.elapsed();
    let trace = std::fs::read_to_string(temp.path("trace.json")).unwrap_or_default();
    assert_eq!(has(&trace, "\"code\":\"crash\""), !says, "{trace}");
    (out, took)
}

/// A busy process that says nothing is found by its `silence`, with a timeout
/// of two hours.
#[test]
fn a_busy_process_that_says_nothing_for_its_silence_is_a_hang() {
    let (out, took) = silence_run("silence-hang", false);
    assert!(!has(&stdout(&out), "done"), "{}", stdout(&out));
    assert!(
        took < std::time::Duration::from_secs(30),
        "found by silence, not at the end of its work: {took:?}"
    );
}

/// A program that cannot read a ping while it works stays alive by writing a
/// message of a type the engine does not know, for longer than its `silence`.
#[test]
fn a_busy_process_that_writes_a_message_now_and_then_is_not_a_hang() {
    let (out, _) = silence_run("silence-says", true);
    assert!(has(&stdout(&out), "\"done\":true"), "{} {}", stdout(&out), stderr(&out));
}

// -- Share (SPEC 2.10, decision 0030 step 3) ---------------------------------

/// Two entries naming one shared serve file are one process: one `hello`, one
/// process id in every answer, a state for each `as`, and each entry's `args`
/// on its own lines and in no command.
#[test]
fn share_runs_the_entries_of_one_file_in_one_process() {
    let temp = Temp::new("share");
    let log = temp.path("hellos.log");
    temp.write(
        "w.neuron.json",
        &format!(
            "{{\"version\": \"0.15\", \"description\": \"keeps a state for each entry\", \"share\": true, \"serve\": [\"python3\", \"{}\", \"{}\"]}}",
            progs("share_serve.py"),
            log.to_string_lossy()
        ),
    );
    let net = temp.write(
        "network.json",
        r#"{
  "version": "0.15", "name": "share", "description": "two entries, one process",
  "neurons": [
    {"id": "src", "source": true},
    {"id": "a", "neuron": "w.neuron.json", "args": ["--for", "a"]},
    {"id": "b", "neuron": "w.neuron.json"}
  ],
  "links": [{"from": "src", "to": "a"}, {"from": "src", "to": "b"}]
}
"#,
    );
    let inputs = inputs_file(&temp, &[("0", "src", "1"), ("300", "src", "2")]);
    let out = run_cli(&temp, &net, &inputs, &[]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let said = stdout(&out);
    assert_eq!(count(&said, "\"as\":\"a\""), 2, "{said}");
    assert_eq!(count(&said, "\"as\":\"b\""), 2, "{said}");
    // A state for each entry: each one's second call is its second.
    assert_eq!(count(&said, "\"as\":\"a\",\"args\":[\"--for\",\"a\"],\"calls\":2"), 1, "{said}");
    assert_eq!(count(&said, "\"as\":\"b\",\"args\":null,\"calls\":2"), 1, "{said}");
    // The entry's args are on its lines and in no command: the one process was
    // started with the file's command alone (the log path).
    let argv = format!("\"argv\":[\"{}\"]", log.to_string_lossy());
    assert_eq!(count(&said, &argv), 4, "{said}");
    assert!(!has(&said, "--for\",\"a\"]}"), "{said}");
    // One process: a single pid in all four answers, and one `hello`.
    let pids: std::collections::BTreeSet<&str> = said
        .split("\"pid\":")
        .skip(1)
        .map(|rest| rest.split(',').next().unwrap_or(""))
        .collect();
    assert_eq!(pids.len(), 1, "one process id: {said}");
    assert_eq!(std::fs::read_to_string(&log).unwrap_or_default(), "hello\n");
}

/// The copies of a counted entry on a shared file are one process too, each
/// with its own `{i}` in the `args` its lines carry.
#[test]
fn share_runs_the_copies_of_a_counted_entry_in_one_process() {
    let temp = Temp::new("share-count");
    let log = temp.path("hellos.log");
    temp.write(
        "w.neuron.json",
        &format!(
            "{{\"version\": 0, \"description\": \"keeps a state for each entry\", \"share\": true, \"serve\": [\"python3\", \"{}\", \"{}\"]}}",
            progs("share_serve.py"),
            log.to_string_lossy()
        ),
    );
    let net = temp.write(
        "network.json",
        r#"{
  "version": 0, "name": "share-count", "description": "three copies, one process",
  "neurons": [
    {"id": "src", "source": true},
    {"id": "d", "neuron": "w.neuron.json", "count": 3, "args": ["--n", "{i}"]}
  ],
  "links": [{"from": "src", "to": "d", "group": true}]
}
"#,
    );
    let inputs = inputs_file(&temp, &[("0", "src", "1")]);
    let out = run_cli(&temp, &net, &inputs, &[]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let said = stdout(&out);
    for i in 0..3 {
        let line = format!("\"as\":\"d-{i}\",\"args\":[\"--n\",\"{i}\"],\"calls\":1");
        assert_eq!(count(&said, &line), 1, "{said}");
    }
    let pids: std::collections::BTreeSet<&str> = said
        .split("\"pid\":")
        .skip(1)
        .map(|rest| rest.split(',').next().unwrap_or(""))
        .collect();
    assert_eq!(pids.len(), 1, "one process id: {said}");
    assert_eq!(std::fs::read_to_string(&log).unwrap_or_default(), "hello\n");
}

// -- What a program says it used (SPEC 3.1, 10.4) ----------------------------

fn json_str(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// The commit's units and basis, and what is left, for one call of a neuron
/// that reserves 100 of 1000: `kind`, its command, its other options.
fn spent(tag: &str, kind: &str, cmd: &[&str], opts: &str) -> (String, String) {
    let temp = Temp::new(tag);
    let cmd: Vec<String> = cmd.iter().map(|c| json_str(c)).collect();
    let net = temp.write(
        "net.json",
        &format!(
            r#"{{"version": 0, "name": "spent", "budget": {{"cents": 1000}},
  "neurons": [{{"id": "src", "source": true}},
    {{"id": "a", "{kind}": [{}], "cost": {{"cents": 100}}{opts}}}],
  "links": [{{"from": "src", "to": "a"}}]}}"#,
            cmd.join(", ")
        ),
    );
    let inputs = inputs_file(&temp, &[("0", "src", "1")]);
    let out = run_cli(&temp, &net, &inputs, &["--trace", "trace.json"]);
    let trace = std::fs::read_to_string(temp.path("trace.json")).unwrap_or_default();
    let line = |what: &str| trace.lines().find(|l| l.contains(what)).unwrap_or_default().to_string();
    let between = |l: &str, a: &str, b: &str| l.split(a).nth(1).and_then(|r| r.split(b).next()).unwrap_or_default().to_string();
    let commit = line("\"what\":\"commit\"");
    assert!(!commit.is_empty(), "{tag}: {trace}\n{}", stderr(&out));
    let basis = between(&commit, "\"basis\":\"", "\"");
    (
        format!("{} {basis}", between(&commit, "\"cents\":", "}")),
        between(&line("\"type\":\"finished\""), "\"cents\":", "}"),
    )
}

const CLAIMS: &str = r#", "claims": true"#;

fn spent_is(got: (String, String), commit: &str, left: &str) {
    assert_eq!((got.0.as_str(), got.1.as_str()), (commit, left));
}

#[test]
fn a_run_program_says_what_it_used_on_descriptor_3() {
    let sh = "echo '{\"cents\":27}' >&3; echo 1";
    spent_is(spent("fd3-sh", "run", &["/bin/sh", "-c", sh], CLAIMS), "27 measured", "973");
    // An error says it too, and so does a quiet.
    let fails = "echo '{\"cents\":27}' >&3; exit 4";
    spent_is(spent("fd3-exit", "run", &["/bin/sh", "-c", fails], CLAIMS), "27 measured", "973");
}

#[test]
fn python_and_node_can_say_it_too() {
    let py = "import os; os.write(3, b'{\"cents\": 27}'); print(1)";
    spent_is(spent("fd3-py", "run", &["python3", "-c", py], CLAIMS), "27 measured", "973");
    let js = "require('fs').writeSync(3, '{\"cents\":27}'); console.log(1)";
    spent_is(spent("fd3-js", "run", &["node", "-e", js], CLAIMS), "27 measured", "973");
}

/// Without `claims` the program has no descriptor 3, and with it silence, junk
/// and more than 4096 bytes are no claim. None of it harms the answer.
#[test]
fn what_is_no_claim_costs_the_reservation() {
    let not_asked = "if ( : >&3 ) 2>/dev/null; then echo '{\"cents\":27}' >&3; echo '\"open\"'; else echo '\"closed\"'; fi";
    spent_is(spent("fd3-off", "run", &["/bin/sh", "-c", not_asked], ""), "100 estimated", "900");
    let long = format!("printf '%5000s' '{}' >&3; echo 1", "{\\\"cents\\\":27}").replace("\\\"", "\"");
    for (tag, script) in [
        ("fd3-silent", "echo 1"),
        ("fd3-junk", "echo hello >&3; echo 1"),
        ("fd3-two", "echo '{\"cents\":1} {\"cents\":2}' >&3; echo 1"),
        ("fd3-long", long.as_str()),
        ("fd3-killed", "echo '{\"cents\":27}' >&3; kill -9 $$"),
    ] {
        spent_is(spent(tag, "run", &["/bin/sh", "-c", script], CLAIMS), "100 estimated", "900");
    }
}

/// More than a pipe holds does not stop the program: its answer comes.
#[test]
fn a_long_write_to_descriptor_3_does_not_block_the_program() {
    let temp = Temp::new("fd3-flood");
    let net = temp.write(
        "net.json",
        r#"{"version": 0, "name": "flood", "budget": {"cents": 1000}, "neurons": [{"id": "src", "source": true},
  {"id": "a", "run": ["/bin/sh", "-c", "head -c 1000000 /dev/zero >&3; echo 1"], "timeout": 10000, "cost": {"cents": 100}, "claims": true}],
  "links": [{"from": "src", "to": "a"}]}"#,
    );
    let inputs = inputs_file(&temp, &[("0", "src", "1")]);
    let out = run_cli(&temp, &net, &inputs, &["--trace", "trace.json"]);
    let trace = std::fs::read_to_string(temp.path("trace.json")).expect("the trace");
    assert!(trace.contains("\"type\":\"answer\""), "{trace}\n{}", stderr(&out));
    assert!(trace.contains("\"basis\":\"estimated\""), "{trace}");
}

/// What the program left running holds the other end: the engine does not wait
/// for it, and has the claim all the same.
#[test]
fn a_child_left_behind_does_not_hold_the_claim_up() {
    let script = "echo '{\"cents\":27}' >&3; sleep 20 >/dev/null 2>&1 </dev/null & echo 1";
    let began = std::time::Instant::now();
    let script = script
        .replacen("; sleep", "; ( trap '' TERM; exec sleep", 1)
        .replacen(" & echo", " ) & echo", 1);
    spent_is(spent("fd3-child", "run", &["/bin/sh", "-c", &script], CLAIMS), "27 measured", "973");
    assert!(
        began.elapsed() < std::time::Duration::from_secs(15),
        "it waited: {:?}",
        began.elapsed()
    );
}

#[test]
fn a_serve_program_says_what_it_used_in_its_reply() {
    let script = "read h; echo '{\"type\":\"ready\",\"v\":1}'; while read l; do case $l in *signal*) echo '{\"type\":\"quiet\",\"re\":1,\"used\":{\"cents\":27}}';; esac; done";
    spent_is(
        spent("used-serve", "serve", &["/bin/sh", "-c", script], CLAIMS),
        "27 measured",
        "973",
    );
    spent_is(
        spent("used-serve-off", "serve", &["/bin/sh", "-c", script], ""),
        "100 estimated",
        "900",
    );
}

/// A start that fails is still reported as one when the engine was started with
/// its descriptor 3 closed, or open on something of its caller's.
#[test]
fn a_missing_program_that_may_claim_fails_to_start() {
    for redirect in ["3>&-", "3</dev/null"] {
        let temp = Temp::new("fd3-missing");
        let net = temp.write(
            "net.json",
            r#"{"version": 0, "name": "missing", "budget": {"cents": 1000}, "neurons": [{"id": "src", "source": true},
  {"id": "a", "run": ["/no/such/program"], "cost": {"cents": 100}, "claims": true}], "links": [{"from": "src", "to": "a"}]}"#,
        );
        let inputs = inputs_file(&temp, &[("0", "src", "1")]);
        let out = Command::new("/bin/sh")
            .args(["-c", &format!("exec \"$@\" {redirect}"), "sh", engine(), "run"])
            .arg(&net)
            .arg("--inputs")
            .arg(&inputs)
            .args(["--trace", "trace.json"])
            .current_dir(&temp.dir)
            .output()
            .expect("the engine runs");
        let trace = std::fs::read_to_string(temp.path("trace.json")).expect("the trace");
        assert!(
            trace.contains("\"code\":\"exit\"") || trace.contains("\"code\":\"start\""),
            "{redirect}: {trace}\n{}",
            stderr(&out)
        );
        assert!(
            trace.contains("\"what\":\"finished\"") || trace.contains("\"type\":\"finished\""),
            "{trace}"
        );
    }
}
