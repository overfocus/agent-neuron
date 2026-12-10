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
    start_on("127.0.0.1:0")
}

fn start_on(listen: &str) -> Server {
    let mut child = Command::new(env!("CARGO_BIN_EXE_neuron-engine"))
        .args(["mcp", "--listen", listen])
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
    call_with(addr, method, path, body, session, &[])
}

fn call_with(addr: &str, method: &str, path: &str, body: &str, session: Option<&str>, extra: &[(&str, &str)]) -> Response {
    let mut stream = TcpStream::connect(addr).expect("connect");
    let _ = stream.set_read_timeout(Some(Duration::from_secs(20)));
    let mut head = format!("{method} {path} HTTP/1.1\r\nConnection: close\r\n");
    if !extra.iter().any(|(name, _)| name.eq_ignore_ascii_case("host")) {
        head.push_str(&format!("Host: {addr}\r\n"));
    }
    if !body.is_empty() {
        if !extra.iter().any(|(name, _)| name.eq_ignore_ascii_case("content-type")) {
            head.push_str("Content-Type: application/json\r\n");
        }
        head.push_str("Accept: application/json, text/event-stream\r\n");
    }
    for (name, value) in extra {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    if let Some(id) = session {
        head.push_str(&format!("Mcp-Session-Id: {id}\r\n"));
    }
    if !extra.iter().any(|(name, _)| name.eq_ignore_ascii_case("content-length")) {
        head.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).expect("the head");
    stream.write_all(body.as_bytes()).expect("the body");
    let mut raw = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => raw.extend_from_slice(&chunk[..n]),
            // An early header refusal can close with request bytes unread;
            // macOS reports that close as a reset after delivering the reply.
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset && !raw.is_empty() => break,
            Err(e) => panic!("the response: {e}"),
        }
    }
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
const TOOLS_LIST: &str = r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#;

fn initialize(addr: &str) -> Response {
    call(addr, "POST", "/mcp", INITIALIZE, None)
}

fn session_id(response: &Response) -> String {
    header(response, "mcp-session-id")
        .unwrap_or_else(|| panic!("a session id in {}", response.body))
        .to_string()
}

fn tools(addr: &str, session: Option<&str>) -> Response {
    call(addr, "POST", "/mcp", TOOLS_LIST, session)
}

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

    // After DELETE a fresh session can initialize.
    let again = call(&addr, "POST", "/mcp", INITIALIZE, None);
    assert_eq!(again.status, 200, "{}", again.body);
    assert!(header(&again, "mcp-session-id").is_some());
}

#[test]
fn http_refuses_a_request_before_the_handshake() {
    let server = start();
    let reply = tools(&server.addr, None);
    assert_eq!(reply.status, 400, "{}", reply.body);
    assert!(!reply.body.contains("\"result\""));
}

#[test]
fn http_refuses_hostile_headers_before_initialize_and_tools() {
    let server = start();
    let addr = server.addr.clone();

    let hostile_host = call_with(&addr, "POST", "/mcp", INITIALIZE, None, &[("Host", "attacker.example")]);
    assert_eq!(hostile_host.status, 403, "{}", hostile_host.body);
    assert!(header(&hostile_host, "mcp-session-id").is_none());

    let hostile_origin = call_with(&addr, "POST", "/mcp", INITIALIZE, None, &[("Origin", "https://attacker.example")]);
    assert_eq!(hostile_origin.status, 403, "{}", hostile_origin.body);
    assert!(header(&hostile_origin, "mcp-session-id").is_none());

    let plain = call_with(&addr, "POST", "/mcp", INITIALIZE, None, &[("Content-Type", "text/plain")]);
    assert_eq!(plain.status, 415, "{}", plain.body);
    assert!(header(&plain, "mcp-session-id").is_none());

    let init = initialize(&addr);
    assert_eq!(init.status, 200, "{}", init.body);
    let session = session_id(&init);
    let hostile_host = call_with(&addr, "POST", "/mcp", TOOLS_LIST, Some(&session), &[("Host", "attacker.example")]);
    assert_eq!(hostile_host.status, 403, "{}", hostile_host.body);
    assert!(!hostile_host.body.contains("\"result\""));

    let hostile_origin = call_with(
        &addr,
        "POST",
        "/mcp",
        TOOLS_LIST,
        Some(&session),
        &[("Origin", "https://attacker.example")],
    );
    assert_eq!(hostile_origin.status, 403, "{}", hostile_origin.body);
    assert!(!hostile_origin.body.contains("\"result\""));

    let plain = call_with(&addr, "POST", "/mcp", TOOLS_LIST, Some(&session), &[("Content-Type", "text/plain")]);
    assert_eq!(plain.status, 415, "{}", plain.body);
    assert!(!plain.body.contains("\"result\""));

    let own_origin = format!("http://{addr}");
    let valid = call_with(
        &addr,
        "POST",
        "/mcp",
        TOOLS_LIST,
        Some(&session),
        &[("Origin", &own_origin), ("Content-Type", "application/json; charset=utf-8")],
    );
    assert_eq!(valid.status, 200, "{}", valid.body);
    assert!(frame(&valid).get("result").is_some());
}

fn assert_duplicate_rejected(addr: &str, body: &str, session: Option<&str>, name: &str, valid: &str, hostile: &str) {
    for (first, second) in [(hostile, valid), (valid, hostile)] {
        let response = call_with(addr, "POST", "/mcp", body, session, &[(name, first), (name, second)]);
        assert_eq!(response.status, 400, "duplicate {name}: {} / {}: {}", first, second, response.body);
        assert!(header(&response, "mcp-session-id").is_none());
        assert!(!response.body.contains("\"result\""));
    }
}

#[test]
fn http_rejects_duplicate_singleton_headers_in_either_order() {
    let server = start();
    let addr = server.addr.clone();
    let session = session_id(&initialize(&addr));
    let own_origin = format!("http://{addr}");

    for body in [INITIALIZE, TOOLS_LIST] {
        let auth = (body == TOOLS_LIST).then_some(session.as_str());
        let length = body.len().to_string();
        let short = (body.len() - 1).to_string();
        let cases = [
            ("Host", addr.as_str(), "attacker.example"),
            ("Origin", own_origin.as_str(), "https://attacker.example"),
            ("Content-Type", "application/json", "text/plain"),
            ("Content-Length", length.as_str(), short.as_str()),
        ];
        for (name, valid, hostile) in cases {
            assert_duplicate_rejected(&addr, body, auth, name, valid, hostile);
        }
        assert_duplicate_rejected(&addr, body, None, "Mcp-Session-Id", &session, "00000000000000000000000000000000");
    }

    let length = TOOLS_LIST.len().to_string();
    assert_duplicate_rejected(&addr, TOOLS_LIST, Some(&session), "Content-Length", &length, &length);
    assert_eq!(tools(&addr, Some(&session)).status, 200);
}

#[test]
fn http_wildcard_listener_uses_the_connections_actual_destination() {
    let server = start_on("0.0.0.0:0");
    let port = server.addr.parse::<std::net::SocketAddr>().expect("listener address").port();
    let addr = format!("127.0.0.1:{port}");
    let init = initialize(&addr);
    assert_eq!(init.status, 200, "{}", init.body);
    let session = session_id(&init);
    assert_eq!(tools(&addr, Some(&session)).status, 200);

    let hostile = call_with(&addr, "POST", "/mcp", TOOLS_LIST, Some(&session), &[("Host", "attacker.example")]);
    assert_eq!(hostile.status, 403, "{}", hostile.body);
}

#[test]
fn http_loopback_hostname_is_an_allowed_client_authority() {
    let server = start_on("localhost:0");
    let port = server.addr.parse::<std::net::SocketAddr>().expect("listener address").port();
    let hostname = format!("localhost:{port}");
    let init = call_with(&server.addr, "POST", "/mcp", INITIALIZE, None, &[("Host", &hostname)]);
    assert_eq!(init.status, 200, "{}", init.body);
    let session = session_id(&init);
    let origin = format!("http://{hostname}");
    let valid = call_with(
        &server.addr,
        "POST",
        "/mcp",
        TOOLS_LIST,
        Some(&session),
        &[("Host", &hostname), ("Origin", &origin)],
    );
    assert_eq!(valid.status, 200, "{}", valid.body);

    let hostile = call_with(
        &server.addr,
        "POST",
        "/mcp",
        TOOLS_LIST,
        Some(&session),
        &[("Host", &hostname), ("Origin", "https://attacker.example")],
    );
    assert_eq!(hostile.status, 403, "{}", hostile.body);
}

#[test]
fn http_session_ids_are_unpredictable_credentials() {
    let server = start();
    let first = initialize(&server.addr);
    let second = initialize(&server.addr);
    assert_eq!(first.status, 200, "{}", first.body);
    assert_eq!(second.status, 200, "{}", second.body);
    let first = session_id(&first);
    let second = session_id(&second);
    assert_ne!(first, second);
    for id in [&first, &second] {
        assert_eq!(id.len(), 32, "128 bits of fresh randomness, hex encoded: {id}");
        assert!(id.bytes().all(|b| b.is_ascii_hexdigit()), "hex session id: {id}");
    }

    assert_eq!(tools(&server.addr, None).status, 400);
    let wrong = tools(&server.addr, Some("00000000000000000000000000000000"));
    assert_eq!(wrong.status, 404, "{}", wrong.body);
    assert!(!wrong.body.contains("\"result\""));
    let valid = tools(&server.addr, Some(&first));
    assert_eq!(valid.status, 200, "{}", valid.body);
    assert!(frame(&valid).get("result").is_some());
}

#[test]
fn http_sessions_are_independent_and_delete_is_scoped() {
    let server = start();
    let first = session_id(&initialize(&server.addr));
    let second = session_id(&initialize(&server.addr));
    assert_ne!(first, second);
    assert_eq!(tools(&server.addr, Some(&first)).status, 200);
    assert_eq!(tools(&server.addr, Some(&second)).status, 200);

    let reinitialize = call(&server.addr, "POST", "/mcp", INITIALIZE, Some(&first));
    assert_eq!(reinitialize.status, 200, "{}", reinitialize.body);
    assert_eq!(
        frame(&reinitialize)
            .get("error")
            .and_then(|e| e.get("message"))
            .and_then(|m| m.as_str()),
        Some("the server is already initialized")
    );

    assert_eq!(call(&server.addr, "DELETE", "/mcp", "", None).status, 400);
    assert_eq!(
        call(&server.addr, "DELETE", "/mcp", "", Some("00000000000000000000000000000000")).status,
        404
    );
    assert_eq!(call(&server.addr, "DELETE", "/mcp", "", Some(&first)).status, 204);
    assert_eq!(tools(&server.addr, Some(&first)).status, 404);
    assert_eq!(tools(&server.addr, Some(&second)).status, 200);

    let third = session_id(&initialize(&server.addr));
    assert_ne!(third, first);
    assert_ne!(third, second);
    assert_eq!(call(&server.addr, "DELETE", "/mcp", "", Some(&second)).status, 204);
    assert_eq!(tools(&server.addr, Some(&second)).status, 404);
    assert_eq!(tools(&server.addr, Some(&third)).status, 200);
}
