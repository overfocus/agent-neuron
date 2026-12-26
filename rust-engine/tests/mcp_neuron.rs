// `neuron-engine mcp-neuron` (decision 0043), through real runs of the engine:
// the neuron in a network, and a scripted MCP server (`progs/mcp_tools.py`) on
// stdio and over HTTP, whose log says what really reached it.
use rust_engine::json::{self, Value};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

static COUNTER: AtomicUsize = AtomicUsize::new(0);
const ENGINE: &str = env!("CARGO_BIN_EXE_neuron-engine");

struct World {
    dir: PathBuf,
    server: Option<Child>,
}

impl Drop for World {
    fn drop(&mut self) {
        if let Some(c) = &mut self.server {
            let _ = c.kill();
            let _ = c.wait();
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn script() -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/progs/mcp_tools.py")
        .to_string_lossy()
        .to_string()
}

impl World {
    fn new() -> World {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("neuron-mcp-neuron-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        World { dir, server: None }
    }

    fn http(&mut self, mode: &str) -> String {
        let mut child = Command::new("python3")
            .args([&script(), "http", mode])
            .env("MCP_LOG", self.dir.join("log"))
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("the server starts");
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).expect("its port");
        self.server = Some(child);
        format!("http://127.0.0.1:{}/mcp", line.trim())
    }

    /// `src -> mcp`, with these arguments and options, run on these inputs.
    fn run(&self, args: &[&str], more: &str, inputs: &[&str]) -> Output {
        let command: Vec<String> = [ENGINE, "mcp-neuron"]
            .iter()
            .chain(args)
            .map(|a| json::write(&Value::Str(a.to_string())))
            .collect();
        let net = format!(
            r#"{{"version": 0, "neurons": [{{"id": "src", "source": true}}, {{"id": "mcp", "serve": [{}], "env": ["KEY", "MCP_LOG"]{more}}}], "links": [{{"from": "src", "to": "mcp"}}]}}"#,
            command.join(", ")
        );
        let lines: Vec<String> = inputs
            .iter()
            .map(|p| format!(r#"{{"at": 0, "source": "src", "payload": {p}}}"#))
            .collect();
        std::fs::write(self.dir.join("net.json"), net).unwrap();
        std::fs::write(self.dir.join("in.jsonl"), lines.join("\n")).unwrap();
        Command::new(ENGINE)
            .args([
                "run", "net.json", "--inputs", "in.jsonl", "--stream", "stream", "--result", "result",
            ])
            .current_dir(&self.dir)
            .env("MCP_LOG", self.dir.join("log"))
            .env("KEY", "k-1")
            .output()
            .expect("the engine runs")
    }

    fn log(&self) -> Vec<String> {
        let text = std::fs::read_to_string(self.dir.join("log")).unwrap_or_default();
        text.lines().map(String::from).collect()
    }

    fn times(&self, line: &str) -> usize {
        self.log().iter().filter(|l| *l == line).count()
    }

    /// The events of one type, from the live stream.
    fn events(&self, kind: &str) -> Vec<Value> {
        let text = std::fs::read_to_string(self.dir.join("stream")).unwrap_or_default();
        text.lines()
            .filter_map(|l| json::parse(l).ok())
            .filter(|e| e.get("type").and_then(Value::as_str) == Some(kind))
            .collect()
    }

    fn payloads(&self) -> Vec<String> {
        self.events("answer")
            .iter()
            .map(|e| json::write(e.get("payload").and_then(|p| p.get("data")).unwrap()))
            .collect()
    }

    fn message(&self, kind: &str) -> String {
        let all = self.events(kind);
        assert_eq!(all.len(), 1, "{kind} events: {all:?}");
        all[0].get("message").and_then(Value::as_str).unwrap_or_default().to_string()
    }
}

fn stdio(tool: &str) -> Vec<String> {
    ["--tool", tool, "--", "python3", &script()].iter().map(|s| s.to_string()).collect()
}

fn strs(v: &[String]) -> Vec<&str> {
    v.iter().map(String::as_str).collect()
}

const ECHO: &str = r#"{"tool": "echo", "arguments": {"n": 1}, "carry": {"why": "asked"}}"#;
const ECHOED: &str = r#"{"tool":"echo","result":{"n":1},"carry":{"why":"asked"}}"#;

#[test]
fn a_tool_on_stdio_answers_and_the_carry_comes_back() {
    let w = World::new();
    let out = w.run(&strs(&stdio("echo")), "", &[ECHO, r#"{"tool": "echo"}"#]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(w.payloads(), [ECHOED, r#"{"tool":"echo","result":{}}"#]);
    assert_eq!(w.times("initialize"), 1);
}

#[test]
fn a_tool_over_http_answers_as_json_and_as_a_stream() {
    for mode in ["json", "sse"] {
        let mut w = World::new();
        let url = w.http(mode);
        let out = w.run(&["--tool", "echo", "--url", &url, "--bearer-env", "KEY"], "", &[ECHO]);
        assert!(out.status.success(), "{mode}: {out:?}");
        assert_eq!(w.payloads(), [ECHOED], "{mode}");
        assert_eq!(w.log().last().unwrap(), "DELETE s-1", "{mode}: the session is ended");
    }
}

#[test]
fn a_forgotten_session_is_opened_again_and_the_call_made_once() {
    let mut w = World::new();
    let url = w.http("forgets");
    w.run(&["--tool", "echo", "--url", &url, "--bearer-env", "KEY"], "", &[ECHO]);
    assert_eq!(w.payloads(), [ECHOED]);
    assert_eq!((w.times("forgot"), w.times("initialize"), w.times("tools/call echo")), (1, 2, 1));
}

#[test]
fn a_tool_that_was_not_named_is_never_called() {
    let w = World::new();
    w.run(&strs(&stdio("echo")), "", &[r#"{"tool": "fails", "arguments": {}}"#]);
    assert!(w.message("error").contains("may not call 'fails'"));
    assert!(!w.log().iter().any(|l| l.starts_with("tools/call")), "{:?}", w.log());
}

#[test]
fn a_failure_the_tool_reports_is_an_error_even_for_an_effect() {
    let w = World::new();
    w.run(&strs(&stdio("fails")), r#", "effect": true"#, &[r#"{"tool": "fails"}"#]);
    assert!(w.message("error").contains("no such note"));
}

#[test]
fn a_call_that_was_sent_and_lost_is_unknown_for_an_effect_and_not_sent_again() {
    let w = World::new();
    w.run(&strs(&stdio("dies")), r#", "effect": true"#, &[r#"{"tool": "dies"}"#]);
    assert_eq!(w.events("unknown").len(), 1, "stdio");
    assert_eq!(w.times("tools/call dies"), 1, "stdio");
    let mut w = World::new();
    let url = w.http("json");
    w.run(
        &["--tool", "dies", "--url", &url, "--bearer-env", "KEY"],
        r#", "effect": true"#,
        &[r#"{"tool": "dies"}"#],
    );
    assert_eq!(w.events("unknown").len(), 1, "http");
    assert_eq!(w.times("tools/call dies"), 1, "http");
}

#[test]
fn a_call_that_times_out_is_cancelled_and_the_next_one_answers() {
    for http in [false, true] {
        let mut w = World::new();
        let mut args = vec!["--tool".to_string(), "echo".into()];
        if http {
            let url = w.http("json");
            args.extend(["--tool", "slow", "--url", &url, "--bearer-env", "KEY"].map(String::from));
        } else {
            args.extend(stdio("slow"));
        }
        // `silence` is what readiness and the cancel are held to; the call has half a second.
        let out = w.run(&strs(&args), r#", "timeout": 500, "silence": 10000"#, &[r#"{"tool": "slow"}"#]);
        assert!(w.message("error").contains("timed out"), "http {http}: {out:?}");
        assert!(
            w.events("note")
                .iter()
                .all(|n| n.get("note").and_then(Value::as_str) != Some("kill")),
            "http {http}"
        );
        if http {
            assert_eq!(w.times("notifications/cancelled"), 1, "{:?}", w.log());
        }
    }
}

#[test]
fn a_run_does_not_start_without_its_server_or_its_tool_or_its_key() {
    let w = World::new();
    let out = w.run(&strs(&stdio("missing")), "", &[ECHO]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("no tool 'missing'"), "{out:?}");
    let out = w.run(&["--tool", "echo", "--url", "http://127.0.0.1:1/mcp"], "", &[ECHO]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("cannot connect"), "{out:?}");
    let mut w = World::new();
    let url = w.http("json");
    let out = w.run(&["--tool", "echo", "--url", &url], "", &[ECHO]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("401"), "{out:?}");
    let out = w.run(
        &["--tool", "echo", "--url", &format!("{url}/moved"), "--bearer-env", "KEY"],
        "",
        &[ECHO],
    );
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("it is at /mcp"), "{out:?}");
}

/// The other side here is a server that was written long before this client.
#[test]
fn the_engines_own_server_is_one_it_can_use() {
    let w = World::new();
    let ask = r#"{"tool": "check_network", "arguments": {"file": "net.json"}}"#;
    let out = w.run(&["--tool", "check_network", "--", ENGINE, "mcp"], "", &[ask]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(w.payloads().len(), 1, "{:?}", w.events("error"));
}
