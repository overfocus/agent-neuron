// The MCP server over Streamable HTTP, driven the way a client drives it: one
// JSON-RPC frame per POST, a session id at the handshake, `202` for a
// notification, `405` for the stream this server does not offer. No HTTP
// client dependency: the request is written whole and the response read whole,
// one connection each, `Connection: close`.
use rust_engine::json::{self, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

struct Server {
    child: Child,
    addr: String,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn start() -> Server {
    let mut child = Command::new(env!("CARGO_BIN_EXE_neuron-engine"))
        .args(["mcp", "--listen", "127.0.0.1:0"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the server starts");
    let stderr = child.stderr.take().expect("stderr");
    let (tx, rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        // Keep reading for the server's lifetime: a closed stderr pipe would
        // kill it with SIGPIPE on its next log line, mid-response.
        let mut sent = false;
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            if !sent {
                if tx.send(line).is_err() {
                    return;
                }
                sent = true;
            }
        }
    });
    let line = rx.recv_timeout(Duration::from_secs(10)).expect("the server says where it listens");
    let addr = line
        .split("listening on ")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .expect("the address on the listening line")
        .to_string();
    Server { child, addr }
}

struct Response {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

fn call(addr: &str, method: &str, path: &str, body: &str, session: Option<&str>) -> Response {
    let mut stream = TcpStream::connect(addr).expect("connect");
    let _ = stream.set_read_timeout(Some(Duration::from_secs(20)));
    let mut head = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n");
    if !body.is_empty() {
        head.push_str("Content-Type: application/json\r\n");
        head.push_str("Accept: application/json, text/event-stream\r\n");
    }
    if let Some(id) = session {
        head.push_str(&format!("Mcp-Session-Id: {id}\r\n"));
    }
    head.push_str(&format!("Content-Length: {}\r\n\r\n", body.len()));
    stream.write_all(head.as_bytes()).expect("the head");
    stream.write_all(body.as_bytes()).expect("the body");
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).expect("the response");
    let text = String::from_utf8(raw).expect("utf-8");
    let (head, body) = text
        .split_once("\r\n\r\n")
        .unwrap_or_else(|| panic!("no response head in {text:?}"));
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse().ok())
        .expect("a status");
    let headers = lines
        .filter_map(|line| {
            line.split_once(':')
                .map(|(name, value)| (name.to_ascii_lowercase(), value.trim().to_string()))
        })
        .collect();
    Response {
        status,
        headers,
        body: body.to_string(),
    }
}

fn header<'a>(response: &'a Response, name: &str) -> Option<&'a str> {
    response
        .headers
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}

fn frame(response: &Response) -> Value {
    json::parse(&response.body).unwrap_or_else(|e| panic!("not JSON ({e}): {}", response.body))
}

const INITIALIZE: &str = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}"#;

#[test]
fn http_transport_carries_the_mcp_surface() {
    let server = start();
    let addr = server.addr.clone();

    // The handshake: a JSON body (not an SSE stream) and a session id.
    let init = call(&addr, "POST", "/mcp", INITIALIZE, None);
    assert_eq!(init.status, 200, "{}", init.body);
    assert_eq!(header(&init, "content-type"), Some("application/json"), "a POST is answered whole");
    let session = header(&init, "mcp-session-id").expect("a session id at initialize").to_string();
    let handshake = frame(&init);
    assert_eq!(
        handshake
            .get("result")
            .and_then(|r| r.get("protocolVersion"))
            .and_then(|v| v.as_str()),
        Some("2025-06-18")
    );
    assert_eq!(
        handshake
            .get("result")
            .and_then(|r| r.get("serverInfo"))
            .and_then(|i| i.get("name"))
            .and_then(|v| v.as_str()),
        Some("agent-neuron")
    );

    // A notification is accepted with no body.
    let note = call(
        &addr,
        "POST",
        "/mcp",
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        Some(&session),
    );
    assert_eq!(note.status, 202);
    assert!(note.body.is_empty());

    // The tools, whole, with their schemas.
    let tools = call(
        &addr,
        "POST",
        "/mcp",
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
        Some(&session),
    );
    assert_eq!(tools.status, 200, "{}", tools.body);
    let tools = frame(&tools);
    let names: Vec<&str> = tools
        .get("result")
        .and_then(|r| r.get("tools"))
        .and_then(|t| t.as_arr())
        .expect("tools")
        .iter()
        .filter_map(|tool| tool.get("name").and_then(|n| n.as_str()))
        .collect();
    assert!(names.contains(&"check_network"), "{names:?}");
    assert!(names.contains(&"read_trace"), "{names:?}");

    // A resource is a file with a size and a type, then its bytes.
    let resources = call(
        &addr,
        "POST",
        "/mcp",
        r#"{"jsonrpc":"2.0","id":3,"method":"resources/list"}"#,
        Some(&session),
    );
    let resources = frame(&resources);
    let spec = resources
        .get("result")
        .and_then(|r| r.get("resources"))
        .and_then(|r| r.as_arr())
        .expect("resources")
        .iter()
        .find(|r| r.get("uri").and_then(|u| u.as_str()) == Some("spec://SPEC.md"))
        .cloned()
        .expect("spec://SPEC.md");
    assert!(
        spec.get("size").and_then(|s| s.as_i64()).is_some_and(|n| n > 0),
        "the listing sizes the file: {}",
        json::write(&spec)
    );
    assert_eq!(spec.get("mimeType").and_then(|m| m.as_str()), Some("text/markdown"));

    let read = call(
        &addr,
        "POST",
        "/mcp",
        r#"{"jsonrpc":"2.0","id":4,"method":"resources/read","params":{"uri":"spec://TRACE.md"}}"#,
        Some(&session),
    );
    let read = frame(&read);
    let text = read
        .get("result")
        .and_then(|r| r.get("contents"))
        .and_then(|c| c.as_arr())
        .and_then(|c| c.first())
        .and_then(|c| c.get("text"))
        .and_then(|t| t.as_str())
        .expect("the trace text");
    assert!(text.starts_with("# Trace format"), "{text:.40}");

    // This server pushes nothing: no event stream, and a session can be ended.
    assert_eq!(call(&addr, "GET", "/mcp", "", None).status, 405);
    assert_eq!(call(&addr, "DELETE", "/mcp", "", Some(&session)).status, 204);
    assert_eq!(call(&addr, "POST", "/elsewhere", "", Some(&session)).status, 404);

    // After DELETE the handshake is open again: one session at a time.
    let again = call(&addr, "POST", "/mcp", INITIALIZE, None);
    assert_eq!(again.status, 200, "{}", again.body);
    assert!(header(&again, "mcp-session-id").is_some());
}

#[test]
fn http_refuses_a_request_before_the_handshake() {
    let server = start();
    let reply = call(
        &server.addr,
        "POST",
        "/mcp",
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
        None,
    );
    assert_eq!(reply.status, 200);
    let frame = frame(&reply);
    assert_eq!(
        frame.get("error").and_then(|e| e.get("code")).and_then(|c| c.as_i64()),
        Some(-32600)
    );
}
