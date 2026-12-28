// `https` through the system's `curl` (decision 0044), by real runs against
// the test servers over TLS, with a certificate made for each test. `curl`
// trusts it only where CURL_CA_BUNDLE names it.
use rust_engine::json::{self, Value};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

static COUNTER: AtomicUsize = AtomicUsize::new(0);
const ENGINE: &str = env!("CARGO_BIN_EXE_neuron-engine");

struct World {
    dir: PathBuf,
    server: Child,
    url: String,
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = self.server.kill();
        let _ = self.server.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl World {
    fn new(script: &str, args: &[&str]) -> World {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("neuron-https-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let made = Command::new("openssl")
            .args([
                "req",
                "-x509",
                "-newkey",
                "rsa:2048",
                "-nodes",
                "-days",
                "2",
                "-subj",
                "/CN=localhost",
            ])
            .args(["-addext", "subjectAltName=IP:127.0.0.1", "-keyout", "key.pem", "-out", "cert.pem"])
            .current_dir(&dir)
            .output()
            .expect("openssl, for the test's certificate");
        assert!(made.status.success(), "{made:?}");
        let read = |f: &str| std::fs::read_to_string(dir.join(f)).unwrap();
        std::fs::write(dir.join("both.pem"), read("key.pem") + &read("cert.pem")).unwrap();
        let mut server = Command::new("python3")
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/progs").join(script))
            .args(args)
            .env("TLS_CERT", dir.join("both.pem"))
            .env("MCP_LOG", dir.join("log"))
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("the server starts");
        let mut port = String::new();
        BufReader::new(server.stdout.take().unwrap())
            .read_line(&mut port)
            .expect("its port");
        let url = format!("https://127.0.0.1:{}/mcp", port.trim());
        World { dir, server, url }
    }

    /// `src -> n`, where `n` is this neuron.
    fn run(&self, neuron: &str, input: &str, with: &[(&str, &str)]) -> Output {
        let net = format!(
            r#"{{"version": 0, "neurons": [{{"id": "src", "source": true}}, {{"id": "n", {neuron}}}], "links": [{{"from": "src", "to": "n"}}]}}"#
        );
        std::fs::write(self.dir.join("net.json"), net).unwrap();
        std::fs::write(
            self.dir.join("in.jsonl"),
            format!(r#"{{"at": 0, "source": "src", "payload": {input}}}"#),
        )
        .unwrap();
        let _ = std::fs::remove_file(self.dir.join("stream"));
        Command::new(ENGINE)
            .args([
                "run", "net.json", "--inputs", "in.jsonl", "--stream", "stream", "--result", "result",
            ])
            .current_dir(&self.dir)
            .env("CURL_CA_BUNDLE", self.dir.join("cert.pem"))
            .env("KEY", "k-1")
            .envs(with.iter().copied())
            .output()
            .expect("the engine runs")
    }

    fn http(&self, more: &str, input: &str) -> Output {
        self.run(&format!(r#""http": "{}"{more}"#, self.url), input, &[])
    }

    fn mcp(&self, tool: &str, more: &str, with: &[(&str, &str)]) -> Output {
        let neuron = format!(
            r#""serve": ["{ENGINE}", "mcp-neuron", "--tool", "{tool}", "--url", "{}", "--bearer-env", "KEY"], "env": ["KEY", "CURL_CA_BUNDLE"]{more}"#,
            self.url
        );
        self.run(&neuron, &format!(r#"{{"tool": "{tool}", "arguments": {{"a": "x\ny\"\\"}}}}"#), with)
    }

    /// The events of one type, from the live stream.
    fn events(&self, kind: &str) -> Vec<Value> {
        let text = std::fs::read_to_string(self.dir.join("stream")).unwrap_or_default();
        text.lines()
            .filter_map(|l| json::parse(l).ok())
            .filter(|e| e.get("type").and_then(Value::as_str) == Some(kind))
            .collect()
    }

    fn answer(&self) -> String {
        let all = self.events("answer");
        assert_eq!(all.len(), 1, "{all:?}, errors {:?}", self.events("error"));
        json::write(all[0].get("payload").and_then(|p| p.get("data")).unwrap())
    }

    fn message(&self, kind: &str) -> String {
        let all = self.events(kind);
        assert_eq!(all.len(), 1, "{kind} events: {all:?}");
        all[0].get("message").and_then(Value::as_str).unwrap_or_default().to_string()
    }

    fn times(&self, line: &str) -> usize {
        let log = std::fs::read_to_string(self.dir.join("log")).unwrap_or_default();
        log.lines().filter(|l| *l == line).count()
    }
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).to_string()
}

#[test]
fn an_http_neuron_answers_over_tls_with_what_it_was_sent() {
    let w = World::new("httpsrv.py", &["echo"]);
    // What `curl`'s configuration could take for its own, and a body of some size.
    let input = format!(
        r#"{{"a":"x\ny\"\\","b":"\"\nurl = \"https://no.invalid","c":"é{}"}}"#,
        "z".repeat(300_000)
    );
    let out = w.http("", &input);
    assert!(out.status.success(), "{out:?}");
    // The run's stdout has it whole; the stream cuts a payload of this size.
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(said.contains(&input), "{}", said.chars().take(300).collect::<String>());
}

#[test]
fn an_http_neuron_reports_a_status_a_cut_body_and_an_unknown_effect() {
    let w = World::new("httpsrv.py", &["bad"]);
    w.http("", "1");
    assert!(w.message("error").contains("answered 500"), "{}", w.message("error"));
    let w = World::new("httpsrv.py", &["cut"]);
    w.http("", "1");
    assert!(w.message("error").starts_with("http: the body"), "{}", w.message("error"));
    w.http(r#", "effect": true"#, "1");
    assert_eq!(w.events("unknown").len(), 1);
}

#[test]
fn an_http_neuron_that_times_out_does_not_wait_for_its_server() {
    let w = World::new("httpsrv.py", &["hang 20000"]);
    let since = std::time::Instant::now();
    w.http(r#", "timeout": 1500"#, "1");
    assert!(w.message("error").contains("timed out"), "{}", w.message("error"));
    assert!(since.elapsed().as_secs() < 15, "the run waited for the server");
}

#[test]
fn a_certificate_that_is_not_trusted_is_refused_and_nothing_is_sent() {
    let w = World::new("mcp_tools.py", &["http", "json"]);
    let out = w.mcp("echo", "", &[("CURL_CA_BUNDLE", "/dev/null")]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("cannot reach the server"), "{out:?}");
    assert_eq!(w.times("initialize"), 0);
    let neuron = format!(r#""http": "{}""#, w.url);
    w.run(&neuron, "1", &[("CURL_CA_BUNDLE", "/dev/null")]);
    assert!(w.message("error").contains("curl exit"), "{}", w.message("error"));
}

#[test]
fn an_mcp_server_over_tls_answers_as_json_and_as_a_stream() {
    for mode in ["json", "sse"] {
        let w = World::new("mcp_tools.py", &["http", mode]);
        let out = w.mcp("echo", "", &[]);
        assert!(out.status.success(), "{mode}: {out:?}");
        assert_eq!(w.answer(), r#"{"tool":"echo","result":{"a":"x\ny\"\\"}}"#, "{mode}");
        assert_eq!(w.times("DELETE s-1"), 1, "{mode}: the session is ended");
        assert!(!stderr(&out).contains("warning"), "{mode}: {out:?}");
    }
}

#[test]
fn an_mcp_call_that_was_sent_and_lost_is_unknown_and_not_sent_again() {
    let w = World::new("mcp_tools.py", &["http", "json"]);
    w.mcp("dies", r#", "effect": true"#, &[]);
    assert_eq!(w.events("unknown").len(), 1);
    assert_eq!(w.times("tools/call dies"), 1);
}

#[test]
fn an_mcp_call_that_times_out_is_cancelled() {
    let w = World::new("mcp_tools.py", &["http", "json"]);
    w.mcp("slow", r#", "timeout": 500, "silence": 10000"#, &[]);
    assert!(w.message("error").contains("timed out"), "{}", w.message("error"));
    assert_eq!(w.times("notifications/cancelled"), 1);
}

#[test]
fn a_run_that_needs_curl_does_not_start_without_it() {
    let w = World::new("httpsrv.py", &["json"]);
    let neuron = format!(r#""http": "{}""#, w.url);
    let out = w.run(&neuron, "1", &[("PATH", "/nowhere")]);
    assert!(!out.status.success());
    let err = stderr(&out);
    assert!(
        err.contains("refused the run") && err.contains("'n'") && err.contains("curl"),
        "{err}"
    );
    let out = w.mcp("echo", "", &[("PATH", "/nowhere")]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("needs the system's `curl`"), "{out:?}");
}

#[test]
fn a_key_that_leaves_this_machine_in_the_clear_is_remarked_on() {
    let w = World::new("httpsrv.py", &["json"]);
    // A name that is nowhere:
    // the run fails, and has said it before.
    let neuron = format!(
        r#""serve": ["{ENGINE}", "mcp-neuron", "--tool", "t", "--url", "http://notes.invalid/mcp", "--bearer-env", "KEY"], "env": ["KEY"]"#
    );
    let out = w.run(&neuron, "1", &[]);
    assert!(
        stderr(&out).contains("warning: 'n': its key goes to notes.invalid over plain http"),
        "{out:?}"
    );
    let out = w.run(&neuron.replace("notes.invalid", "127.0.0.1:1"), "1", &[]);
    assert!(!stderr(&out).contains("warning"), "{out:?}");
}

#[test]
fn a_key_or_an_address_from_the_settings_file_is_remarked_on_too() {
    let w = World::new("httpsrv.py", &["json"]);
    let neuron = format!(
        r#""serve": ["{ENGINE}", "mcp-neuron", "--tool", "t", "--url-env", "WHERE", "--bearer-env", "HIDDEN"], "env": ["WHERE", "HIDDEN"]"#
    );
    let warned = "warning: 'n': its key goes to notes.invalid over plain http";
    // The file's value is the one the neuron gets, whatever the engine's own environment says.
    std::fs::write(w.dir.join(".env"), "HIDDEN=k-2\nWHERE=http://notes.invalid/mcp\n").unwrap();
    let out = w.run(&neuron, "1", &[("WHERE", "http://127.0.0.1:1/mcp")]);
    assert!(stderr(&out).contains(warned), "{out:?}");
    assert!(!stderr(&out).contains("k-2"), "{out:?}");
    std::fs::write(w.dir.join(".env"), "HIDDEN=k-2\nWHERE=http://127.0.0.1:1/mcp\n").unwrap();
    let out = w.run(&neuron, "1", &[("WHERE", "http://notes.invalid/mcp")]);
    assert!(!stderr(&out).contains("warning"), "{out:?}");
}
