// `neuron-engine mcp-neuron`: a level 1 neuron (SPEC 3.2) that calls the tools
// of one MCP server (decision 0043). A network names it as any `serve`
// program:
//
//   "serve": ["neuron-engine", "mcp-neuron", "--url", "http://localhost:8000/mcp",
//             "--bearer-env", "NOTES_KEY", "--tool", "search", "--tool", "add"]
//
// or, for a server on stdio, `... --tool search -- some-server --its-flags`.
//
// An input is `{"tool", "arguments", "carry"}`; the answer is `{"tool",
// "result", "carry"}`. `carry` is handed back unread, so the neuron that asked
// needs no memory of what it asked for. Only a tool named by `--tool` is ever
// called, and `ready` waits until the server has said that it has them all.
//
// How a call ends matters for a neuron with `effect` (SPEC 11.3), where an
// `error` says "it did not happen":
//   - the server or the tool says it failed, or nothing was sent: `error`;
//   - the request was sent and its outcome never came: the process ends, which
//     the engine reports as `crash`, and as `unknown` for an effect. A request
//     is never sent twice, but for one the server refused for its session.
use crate::curl::{self, Curl};
use crate::http::{host_with_port, is_https, parse_url};
use crate::json::{self, Obj, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const PROTOCOL: &str = "2025-06-18";
/// The most one message of the server may hold: a level 1 line's cap (3.2).
const MESSAGE_CAP: u64 = 1_048_576;
const HEAD_CAP: u64 = 32_768;
/// How long a courtesy (a cancellation, the end of a session) may take.
const COURTESY: Duration = Duration::from_secs(1);

const USAGE: &str = "usage: neuron-engine mcp-neuron --tool <name>... (--url <url> | --url-env <NAME>) [--bearer-env <NAME>]
       neuron-engine mcp-neuron --tool <name>... -- <command> [args]...";

/// Why a call has no result.
#[derive(Debug, PartialEq)]
enum Fail {
    /// It did not happen, or the other side says that it failed.
    Refused(String),
    /// It was sent, and nobody can say what came of it.
    Lost(String),
    Cancelled,
}
use Fail::{Cancelled, Lost, Refused};

enum Server {
    Http { url: String, bearer: Option<String> },
    Stdio(Vec<String>),
}

struct Opts {
    tools: Vec<String>,
    server: Server,
}

fn options(args: &[String], env: impl Fn(&str) -> Option<String>) -> Result<Opts, String> {
    let (flags, command) = match args.iter().position(|a| a == "--") {
        Some(i) => (&args[..i], Some(args[i + 1..].to_vec())),
        None => (args, None),
    };
    let named = |name: &str| {
        env(name)
            .filter(|v| !v.is_empty())
            .ok_or(format!("{name} is not set (a neuron gets only the names in its `env`)"))
    };
    let (mut tools, mut url, mut bearer) = (Vec::new(), None, None);
    let mut it = flags.iter();
    while let Some(flag) = it.next() {
        let v = it.next().ok_or(USAGE)?;
        match flag.as_str() {
            "--tool" => tools.push(v.clone()),
            "--url" if url.is_none() => url = Some(v.clone()),
            "--url-env" if url.is_none() => url = Some(named(v)?),
            "--bearer-env" if bearer.is_none() => bearer = Some(named(v)?),
            _ => return Err(USAGE.into()),
        }
    }
    if tools.is_empty() {
        return Err(format!("no --tool: name each tool this neuron may call\n{USAGE}"));
    }
    let server = match (url, command) {
        (Some(url), None) => {
            if parse_url(&url).is_none() && !is_https(&url) {
                return Err(format!("not an http or https URL: '{url}'"));
            }
            if bearer.as_ref().is_some_and(|b| b.contains(|c: char| c.is_control())) {
                return Err("the bearer key has a control character in it".into());
            }
            Server::Http { url, bearer }
        }
        (None, Some(c)) if !c.is_empty() && bearer.is_none() => Server::Stdio(c),
        _ => return Err(USAGE.into()),
    };
    Ok(Opts { tools, server })
}

/// What a cancel closes.
enum Way {
    Sock(TcpStream),
    Curl(curl::Stop),
}

/// One call, as the thread that reads the engine's lines can stop it.
#[derive(Default)]
struct Call {
    cancelled: AtomicBool,
    way: Mutex<Option<Way>>,
}

impl Call {
    fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
    fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        match self.way.lock().unwrap_or_else(|e| e.into_inner()).take() {
            Some(Way::Sock(s)) => drop(s.shutdown(Shutdown::Both)),
            Some(Way::Curl(c)) => c.stop(),
            None => {}
        }
    }
    /// From here a cancel can close `way`. False when it came already.
    fn holds(&self, way: Option<Way>) -> bool {
        *self.way.lock().unwrap_or_else(|e| e.into_inner()) = way;
        !self.cancelled()
    }
}

enum Line {
    Said(Value),
    Ended,
}

enum Link {
    Http {
        url: String,
        bearer: Option<String>,
        session: Option<String>,
    },
    Stdio {
        child: Child,
        stdin: Option<ChildStdin>,
        said: Receiver<Line>,
    },
}

struct Client {
    link: Link,
    next: i64,
    open: bool,
}

impl Client {
    fn new(server: Server) -> Result<Client, String> {
        let link = match server {
            Server::Http { url, bearer } => Link::Http {
                url,
                bearer,
                session: None,
            },
            Server::Stdio(command) => {
                // In this neuron's own process group on purpose: what ends the
                // neuron ends its server.
                let mut child = Command::new(&command[0])
                    .args(&command[1..])
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .spawn()
                    .map_err(|e| format!("cannot start {}: {e}", command[0]))?;
                let out = child.stdout.take().ok_or("the server has no stdout")?;
                let stdin = child.stdin.take();
                let (tx, said) = channel();
                std::thread::spawn(move || read_lines(out, tx));
                Link::Stdio { child, stdin, said }
            }
        };
        Ok(Client {
            link,
            next: 0,
            open: false,
        })
    }

    fn id(&mut self) -> i64 {
        self.next += 1;
        self.next
    }

    /// The handshake, once for each session.
    fn handshake(&mut self, call: &Call) -> Result<(), Fail> {
        if self.open {
            return Ok(());
        }
        let params = Obj::new()
            .str("protocolVersion", PROTOCOL)
            .set("capabilities", Obj::new().build())
            .set(
                "clientInfo",
                Obj::new()
                    .str("name", "agent-neuron")
                    .str("version", env!("CARGO_PKG_VERSION"))
                    .build(),
            )
            .build();
        self.ask("initialize", params, call)?;
        self.tell(note("notifications/initialized", None), None)
            .map_err(|e| Refused(format!("the server did not take the handshake: {e}")))?;
        self.open = true;
        Ok(())
    }

    /// The names of the server's tools, every page of them.
    fn tools(&mut self, call: &Call) -> Result<Vec<String>, Fail> {
        let mut names = Vec::new();
        let mut cursor: Option<Value> = None;
        for _ in 0..1000 {
            let r = self.request("tools/list", Obj::new().set_if("cursor", cursor.take()).build(), call)?;
            let page = r.get("tools").and_then(Value::as_arr).unwrap_or(&[]);
            names.extend(page.iter().filter_map(|t| t.get("name")?.as_str().map(String::from)));
            match r.get("nextCursor") {
                Some(c @ Value::Str(_)) => cursor = Some(c.clone()),
                _ => return Ok(names),
            }
        }
        Err(Refused("the server's list of tools does not end".into()))
    }

    /// A request in an open session. One that the server refused because it
    /// forgot the session (404) was not acted on, so it goes once more.
    fn request(&mut self, method: &str, params: Value, call: &Call) -> Result<Value, Fail> {
        self.handshake(call)?;
        let first = self.ask(method, params.clone(), call);
        if self.open {
            return first;
        }
        self.handshake(call)?;
        self.ask(method, params, call)
    }

    fn ask(&mut self, method: &str, params: Value, call: &Call) -> Result<Value, Fail> {
        let id = self.id();
        let message = json::write(
            &Obj::new()
                .str("jsonrpc", "2.0")
                .int("id", id)
                .str("method", method)
                .set("params", params)
                .build(),
        );
        let out = match self.link {
            Link::Http { .. } => self.ask_http(id, &message, call),
            Link::Stdio { .. } => self.ask_stdio(id, &message, call),
        };
        // Whatever a closed socket looked like, the cancel is why.
        if call.cancelled() {
            let params = Obj::new().int("requestId", id).str("reason", "no longer wanted").build();
            if method != "initialize" {
                let _ = self.tell(note("notifications/cancelled", Some(params)), Some(COURTESY));
            }
            return Err(Cancelled);
        }
        let m = out?;
        if let Some(e) = m.get("error") {
            let why = e.get("message").and_then(Value::as_str).unwrap_or("an error with no message");
            return Err(Refused(why.to_string()));
        }
        m.get("result").cloned().ok_or(Lost("the server's reply has no result".into()))
    }

    fn ask_stdio(&mut self, id: i64, message: &str, call: &Call) -> Result<Value, Fail> {
        self.tell(message.to_string(), None).map_err(Lost)?;
        loop {
            let Link::Stdio { said, .. } = &self.link else { unreachable!() };
            match said.recv_timeout(Duration::from_millis(20)) {
                Ok(Line::Said(m)) => {
                    if let Some(m) = self.heard(m, id) {
                        return Ok(m);
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) if !call.cancelled() => {}
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => return Err(Cancelled),
                Ok(Line::Ended) | Err(_) => return Err(Lost("the server ended".into())),
            }
        }
    }

    fn ask_http(&mut self, id: i64, message: &str, call: &Call) -> Result<Value, Fail> {
        let mut r = self.post(message, call, None)?;
        if r.status == 404 {
            if let Link::Http { session, .. } = &mut self.link {
                if session.take().is_some() {
                    self.open = false;
                }
            }
        }
        match r.status {
            200..=299 => {}
            // Not followed: the key would go along.
            s @ 300..=399 => {
                let to = r.header("location").unwrap_or("somewhere it does not say");
                return Err(Refused(format!("the server answered {s}: it is at {to}, so name that address")));
            }
            s @ 400..=499 => return Err(Refused(format!("the server answered {s}{}", r.excerpt()))),
            s => return Err(Lost(format!("the server answered {s}{}", r.excerpt()))),
        }
        if let (Link::Http { session, .. }, Some(s)) = (&mut self.link, r.header("mcp-session-id")) {
            *session = Some(s.to_string());
        }
        let stream = r
            .header("content-type")
            .is_some_and(|t| t.to_ascii_lowercase().contains("text/event-stream"));
        if !stream {
            let mut text = Vec::new();
            r.body.by_ref().take(MESSAGE_CAP + 1).read_to_end(&mut text).map_err(lost)?;
            if text.len() as u64 > MESSAGE_CAP {
                return Err(Lost("the server's reply is over 1 MiB".into()));
            }
            let m = std::str::from_utf8(&text).ok().and_then(|t| json::parse(t).ok());
            return m
                .and_then(|m| self.heard(m, id))
                .ok_or(Lost("the server's reply is not an answer to the call".into()));
        }
        while let Some(data) = next_event(&mut r.body).map_err(lost)? {
            if let Some(m) = json::parse(&data).ok().and_then(|m| self.heard(m, id)) {
                return Ok(m);
            }
        }
        Err(Lost("the server's stream ended before its answer".into()))
    }

    /// `m` if it is the reply to `id`. A request of the server's own is
    /// answered (a ping) or declined; anything else is passed over.
    fn heard(&mut self, m: Value, id: i64) -> Option<Value> {
        let Some(method) = m.get("method").and_then(Value::as_str) else {
            return (m.get("id").and_then(Value::as_i64) == Some(id)).then_some(m);
        };
        let theirs = m.get("id")?.clone();
        let reply = Obj::new().str("jsonrpc", "2.0").set("id", theirs);
        let reply = if method == "ping" {
            reply.set("result", Obj::new().build())
        } else {
            reply.set(
                "error",
                Obj::new().int("code", -32601).str("message", "not offered by this client").build(),
            )
        };
        let _ = self.tell(json::write(&reply.build()), Some(COURTESY));
        None
    }

    /// A message that has no reply.
    fn tell(&mut self, message: String, limit: Option<Duration>) -> Result<(), String> {
        if let Link::Stdio { stdin, .. } = &mut self.link {
            let stdin = stdin.as_mut().ok_or("the server's input is closed")?;
            return stdin
                .write_all(format!("{message}\n").as_bytes())
                .and_then(|_| stdin.flush())
                .map_err(|e| format!("the server does not read: {e}"));
        }
        let r = self.post(&message, &Call::default(), limit).map_err(|e| match e {
            Refused(w) | Lost(w) => w,
            Cancelled => "cancelled".into(),
        })?;
        match r.status {
            200..=299 => Ok(()),
            s => Err(format!("the server answered {s}")),
        }
    }

    /// One POST on a connection of its own, read up to its body.
    fn post(&self, message: &str, call: &Call, limit: Option<Duration>) -> Result<Response, Fail> {
        self.send("POST", message, call, limit)
    }

    fn send(&self, verb: &str, message: &str, call: &Call, limit: Option<Duration>) -> Result<Response, Fail> {
        let Link::Http { url, bearer, session } = &self.link else {
            unreachable!()
        };
        let key = bearer.as_ref().map(|b| format!("Bearer {b}"));
        let mut headers = vec![
            ("Content-Type", "application/json"),
            ("Accept", "application/json, text/event-stream"),
        ];
        headers.extend(key.as_deref().map(|k| ("Authorization", k)));
        headers.extend(session.as_deref().map(|id| ("Mcp-Session-Id", id)));
        if self.open {
            headers.push(("MCP-Protocol-Version", PROTOCOL));
        }
        let Some((host, port, path)) = parse_url(url) else {
            let mut c = Curl::start(limit, false).map_err(Refused)?;
            if !call.holds(Some(Way::Curl(c.stopper()))) {
                return Err(Cancelled);
            }
            c.send(&curl::Request {
                url,
                verb,
                headers: &headers,
                body: message,
            });
            return Response::read(Box::new(c));
        };
        let mut s = connect(&host, port, limit).map_err(Refused)?;
        if !call.holds(s.try_clone().ok().map(Way::Sock)) {
            return Err(Cancelled);
        }
        let _ = s.set_nodelay(true);
        let _ = s.set_read_timeout(limit);
        let _ = s.set_write_timeout(limit);
        let mut head = format!(
            "{verb} {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nContent-Length: {}\r\n",
            host_with_port(&host, port),
            message.len()
        );
        for (k, v) in headers {
            head += &format!("{k}: {v}\r\n");
        }
        s.write_all(format!("{head}\r\n{message}").as_bytes()).map_err(lost)?;
        Response::read(Box::new(s))
    }

    /// The end: the server is told, and one on stdio is not left behind.
    fn close(&mut self) {
        let ended = self.open && matches!(&self.link, Link::Http { session: Some(_), .. });
        if ended {
            let _ = self.send("DELETE", "", &Call::default(), Some(COURTESY));
        }
        if let Link::Stdio { child, stdin, .. } = &mut self.link {
            drop(stdin.take());
            let since = Instant::now();
            while since.elapsed() < COURTESY {
                if !matches!(child.try_wait(), Ok(None)) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn lost(e: std::io::Error) -> Fail {
    if curl::never_sent(&e) {
        return Refused(format!("cannot reach the server: {e}"));
    }
    Lost(format!("the connection to the server broke: {e}"))
}

fn note(method: &str, params: Option<Value>) -> String {
    json::write(
        &Obj::new()
            .str("jsonrpc", "2.0")
            .str("method", method)
            .set_if("params", params)
            .build(),
    )
}

fn connect(host: &str, port: u16, limit: Option<Duration>) -> Result<TcpStream, String> {
    let addrs = (host, port)
        .to_socket_addrs()
        .map_err(|e| format!("cannot resolve '{host}': {e}"))?;
    let mut why = "no addresses".to_string();
    for a in addrs {
        match TcpStream::connect_timeout(&a, limit.unwrap_or(Duration::from_secs(30))) {
            Ok(s) => return Ok(s),
            Err(e) => why = e.to_string(),
        }
    }
    Err(format!("cannot connect to {host}:{port}: {why}"))
}

/// A server's stdout, a JSON value a line. What is not JSON is passed over, as MCP clients do.
fn read_lines(out: impl Read, tx: Sender<Line>) {
    let mut out = BufReader::new(out);
    loop {
        let mut line = Vec::new();
        let more = out.by_ref().take(MESSAGE_CAP + 1).read_until(b'\n', &mut line);
        if !matches!(more, Ok(n) if n > 0) || line.len() as u64 > MESSAGE_CAP {
            let _ = tx.send(Line::Ended);
            return;
        }
        let said = std::str::from_utf8(&line).ok().and_then(|t| json::parse(t.trim()).ok());
        if said.is_some_and(|m| tx.send(Line::Said(m)).is_err()) {
            return;
        }
    }
}

struct Response {
    status: u16,
    headers: Vec<(String, String)>,
    body: Box<dyn BufRead>,
}

impl Response {
    fn read(s: Box<dyn Read>) -> Result<Response, Fail> {
        let mut r = BufReader::new(s);
        let mut left = HEAD_CAP;
        let mut line = |r: &mut BufReader<Box<dyn Read>>| -> Result<String, Fail> {
            let mut b = Vec::new();
            let n = r.by_ref().take(left).read_until(b'\n', &mut b).map_err(lost)?;
            left -= n as u64;
            if b.last() != Some(&b'\n') {
                return Err(Lost("the server closed before its response".into()));
            }
            Ok(String::from_utf8_lossy(&b).trim_end().to_string())
        };
        let first = line(&mut r)?;
        let status = first
            .strip_prefix("HTTP/")
            .and_then(|l| l.split_whitespace().nth(1)?.parse().ok())
            .ok_or(Lost("the server's response is not HTTP".into()))?;
        let mut headers = Vec::new();
        loop {
            let l = line(&mut r)?;
            if l.is_empty() {
                break;
            }
            if let Some((k, v)) = l.split_once(':') {
                headers.push((k.trim().to_ascii_lowercase(), v.trim().to_string()));
            }
        }
        let get = |k: &str| headers.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        let chunked = get("transfer-encoding").is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));
        let length = get("content-length").and_then(|v| v.parse().ok());
        let body: Box<dyn BufRead> = match (chunked, length) {
            (true, _) => Box::new(BufReader::new(Chunked { r, left: 0, over: false })),
            (false, Some(n)) => Box::new(r.take(n)),
            (false, None) => Box::new(r),
        };
        Ok(Response { status, headers, body })
    }

    fn header(&self, k: &str) -> Option<&str> {
        self.headers.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str())
    }

    /// The start of an error's body, for the message.
    fn excerpt(&mut self) -> String {
        let mut b = Vec::new();
        let _ = self.body.by_ref().take(300).read_to_end(&mut b);
        let t = String::from_utf8_lossy(&b).split_whitespace().collect::<Vec<_>>().join(" ");
        if t.is_empty() {
            t
        } else {
            format!(": {t}")
        }
    }
}

/// A chunked body, as the bytes it carries.
struct Chunked<R> {
    r: R,
    left: u64,
    over: bool,
}

impl<R: BufRead> Read for Chunked<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let bad = || std::io::Error::new(std::io::ErrorKind::InvalidData, "a broken chunk");
        if self.over || buf.is_empty() {
            return Ok(0);
        }
        if self.left == 0 {
            let mut line = Vec::new();
            self.r.by_ref().take(256).read_until(b'\n', &mut line)?;
            let text = String::from_utf8_lossy(&line);
            let size = text.split(';').next().unwrap_or("").trim();
            self.left = u64::from_str_radix(size, 16).map_err(|_| bad())?;
            if self.left == 0 {
                self.over = true;
                return Ok(0);
            }
        }
        let most = buf.len().min(usize::try_from(self.left).unwrap_or(usize::MAX));
        let n = self.r.read(&mut buf[..most])?;
        if n == 0 {
            return Err(bad());
        }
        self.left -= n as u64;
        if self.left == 0 {
            let mut end = [0u8; 2];
            self.r.read_exact(&mut end)?;
            if &end != b"\r\n" {
                return Err(bad());
            }
        }
        Ok(n)
    }
}

/// The data of the next server-sent event that has any; `None` at the end.
fn next_event(r: &mut dyn BufRead) -> std::io::Result<Option<String>> {
    let mut data: Vec<String> = Vec::new();
    let mut size = 0;
    loop {
        let mut b = Vec::new();
        if r.take(MESSAGE_CAP + 1).read_until(b'\n', &mut b)? == 0 {
            return Ok(None);
        }
        size += b.len() as u64;
        if size > MESSAGE_CAP {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "an event over 1 MiB"));
        }
        let line = String::from_utf8_lossy(&b);
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            if !data.is_empty() {
                return Ok(Some(data.join("\n")));
            }
            size = 0;
        } else if let Some(d) = line.strip_prefix("data:") {
            data.push(d.strip_prefix(' ').unwrap_or(d).to_string());
        }
    }
}

/// What a tool answered, as one value: its structured content; else its text,
/// read as SPEC 3.1 reads a program's output (JSON if it is JSON); else its
/// content as it came.
fn result_of(r: &Value) -> Result<Value, Fail> {
    let content = r.get("content").and_then(Value::as_arr).unwrap_or(&[]);
    let texts: Vec<&str> = content.iter().filter_map(|c| c.get("text")?.as_str()).collect();
    if r.get("isError").and_then(Value::as_bool) == Some(true) {
        let why = texts.join("\n");
        return Err(Refused(if why.is_empty() { "the tool failed".into() } else { why }));
    }
    match r.get("structuredContent") {
        Some(v) if *v != Value::Null => return Ok(v.clone()),
        _ => {}
    }
    if texts.len() < content.len() {
        return Ok(Value::Arr(content.to_vec()));
    }
    let text = texts.join("\n");
    Ok(json::parse(text.trim()).unwrap_or(Value::Str(text)))
}

/// One input to its answer.
fn answer(client: &mut Client, allowed: &[String], input: &Value, call: &Call) -> Result<Value, Fail> {
    let tool = input
        .get("tool")
        .and_then(Value::as_str)
        .ok_or(Refused("the input is not {\"tool\", \"arguments\"}".into()))?;
    if !allowed.iter().any(|t| t == tool) {
        return Err(Refused(format!("this neuron may not call '{tool}'")));
    }
    let arguments = match input.get("arguments") {
        None => Obj::new().build(),
        Some(a) if a.is_obj() => a.clone(),
        Some(_) => return Err(Refused("`arguments` is not an object".into())),
    };
    let params = Obj::new().str("name", tool).set("arguments", arguments).build();
    let result = result_of(&client.request("tools/call", params, call)?)?;
    Ok(Obj::new()
        .str("tool", tool)
        .set("result", result)
        .set_if("carry", input.get("carry").cloned())
        .build())
}

fn say(m: Obj) {
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(format!("{}\n", json::write(&m.build())).as_bytes());
    let _ = out.flush();
}

fn die(why: &str) -> ! {
    eprintln!("mcp-neuron: {why}");
    std::process::exit(1);
}

/// What the engine says as it first starts `command`, if that is this neuron
/// and its key would cross a network in the clear (decision 0044). The engine
/// says it because nobody reads a neuron's stderr. `env` gives what the neuron
/// will find in its environment, which is not the engine's own.
pub fn caution(command: &[String], env: impl Fn(&str) -> Option<String>) -> Option<String> {
    let [program, sub, args @ ..] = command else { return None };
    if sub != "mcp-neuron" || !program.ends_with("neuron-engine") {
        return None;
    }
    let Server::Http { url, bearer: Some(_) } = options(args, env).ok()?.server else {
        return None;
    };
    let (host, ..) = parse_url(&url).filter(|(host, ..)| !this_machine(host))?;
    Some(format!("its key goes to {host} over plain http, where the network can read it"))
}

fn this_machine(host: &str) -> bool {
    let ip = host.trim_matches(['[', ']']).parse::<std::net::IpAddr>();
    host.eq_ignore_ascii_case("localhost") || ip.is_ok_and(|ip| ip.is_loopback())
}

/// The end before `ready`, with the reason where the engine will quote it.
fn not_ready(why: &str) -> ! {
    say(Obj::new().str("type", "error").str("message", why));
    die(why)
}

pub fn main(args: &[String]) {
    let opts = options(args, |n| std::env::var(n).ok()).unwrap_or_else(|why| not_ready(&why));
    let mut client = Client::new(opts.server).unwrap_or_else(|why| not_ready(&why));
    let has = client.tools(&Call::default()).unwrap_or_else(|e| match e {
        Refused(why) | Lost(why) => not_ready(&why),
        Cancelled => not_ready("cancelled"),
    });
    if let Some(t) = opts.tools.iter().find(|t| !has.contains(t)) {
        client.close();
        not_ready(&format!("the server has no tool '{t}'"));
    }

    let client = Arc::new(Mutex::new(client));
    let (tx, work) = channel::<(i64, Value, Arc<Call>)>();
    let (c, allowed) = (client.clone(), opts.tools);
    std::thread::spawn(move || {
        for (re, payload, call) in work {
            let mut client = c.lock().unwrap_or_else(|e| e.into_inner());
            let m = Obj::new().int("re", re);
            match answer(&mut client, &allowed, &payload, &call) {
                Ok(p) => say(m.str("type", "answer").set("payload", p)),
                Err(Refused(why)) => say(m.str("type", "error").str("message", why)),
                Err(Cancelled) => say(m.str("type", "quiet")),
                Err(Lost(why)) => die(&format!("{why}, so what came of the call is not known")),
            }
        }
    });

    say(Obj::new().str("type", "ready").int("v", 1));
    let mut now: Option<(i64, Arc<Call>)> = None;
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let Ok(m) = json::parse(&line) else { continue };
        let re = m.get("re").and_then(Value::as_i64);
        match (m.get("type").and_then(Value::as_str), re) {
            (Some("ping"), _) => say(Obj::new().str("type", "pong").set_if("n", m.get("n").cloned())),
            (Some("cancel"), Some(re)) => {
                if let Some((_, call)) = now.as_ref().filter(|(r, _)| *r == re) {
                    call.cancel();
                }
            }
            (Some("signal"), Some(re)) => {
                let call = Arc::new(Call::default());
                now = Some((re, call.clone()));
                let _ = tx.send((re, m.get("payload").cloned().unwrap_or(Value::Null), call));
            }
            _ => {}
        }
    }
    // The engine has closed the door: nobody waits for a call still running.
    if let Some((_, call)) = &now {
        call.cancel();
    }
    client.lock().unwrap_or_else(|e| e.into_inner()).close();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts(args: &[&str]) -> Result<Opts, String> {
        options(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>(), |n| {
            (n == "SET").then(|| "http://h/mcp".to_string())
        })
    }

    #[test]
    fn a_neuron_names_its_tools_and_one_server() {
        assert!(opts(&["--tool", "a", "--url", "http://h/mcp"]).is_ok());
        assert!(opts(&["--tool", "a", "--url-env", "SET", "--bearer-env", "SET"]).is_ok());
        assert!(opts(&["--tool", "a", "--", "server", "--url", "x"]).is_ok());
        for (args, why) in [
            (vec!["--url", "http://h/mcp"], "no --tool"),
            (vec!["--tool", "a"], "usage"),
            (vec!["--tool", "a", "--"], "usage"),
            (vec!["--tool", "a", "--url", "http://h", "--", "server"], "usage"),
            (vec!["--tool", "a", "--url", "https://me@h/mcp"], "not an http"),
            (vec!["--tool", "a", "--url", "ftp://h"], "not an http"),
            (vec!["--tool", "a", "--url-env", "UNSET"], "UNSET is not set"),
            (
                vec!["--tool", "a", "--url", "http://h", "--bearer-env", "UNSET"],
                "UNSET is not set",
            ),
            (vec!["--tool", "a", "--url"], "usage"),
        ] {
            let e = opts(&args).err().unwrap_or_else(|| panic!("{args:?} passed"));
            assert!(e.contains(why), "{args:?}: {e}");
        }
    }

    #[test]
    fn only_this_machine_gets_a_key_over_plain_http_unremarked() {
        for h in ["localhost", "127.0.0.1", "127.1.2.3", "[::1]"] {
            assert!(this_machine(h), "{h}");
        }
        for h in ["10.0.0.1", "localhost.example", "tortoise", "0.0.0.0"] {
            assert!(!this_machine(h), "{h}");
        }
    }

    #[test]
    fn a_chunked_stream_gives_its_events_and_a_cut_one_an_error() {
        let read = |raw: &'static str| {
            let mut r = BufReader::new(Chunked {
                r: raw.as_bytes(),
                left: 0,
                over: false,
            });
            let mut all = Vec::new();
            loop {
                match next_event(&mut r) {
                    Ok(Some(e)) => all.push(e),
                    Ok(None) => return Ok(all),
                    Err(e) => return Err(e.to_string()),
                }
            }
        };
        // `data: one\n\n` over two chunks, then a comment and an event of two lines.
        let whole = "6\r\ndata: \r\n5\r\none\n\n\r\n17\r\n: hi\n\ndata: a\ndata: b\n\n\r\n0\r\n\r\n";
        assert_eq!(read(whole), Ok(vec!["one".to_string(), "a\nb".to_string()]));
        assert!(read("6\r\ndata: \r\n5\r\non").is_err());
    }

    #[test]
    fn a_result_is_its_structure_or_its_text_or_its_content() {
        let of = |t: &str| result_of(&json::parse(t).unwrap()).map(|v| json::write(&v));
        assert_eq!(
            of(r#"{"content":[{"type":"text","text":"x"}],"structuredContent":{"a":1}}"#),
            Ok(r#"{"a":1}"#.into())
        );
        assert_eq!(of(r#"{"content":[{"type":"text","text":"{\"a\": 1}"}]}"#), Ok(r#"{"a":1}"#.into()));
        assert_eq!(of(r#"{"content":[{"type":"text","text":"plain"}]}"#), Ok(r#""plain""#.into()));
        assert_eq!(
            of(r#"{"content":[{"type":"image","data":"zz"}]}"#),
            Ok(r#"[{"type":"image","data":"zz"}]"#.into())
        );
        assert_eq!(
            of(r#"{"content":[{"type":"text","text":"no such note"}],"isError":true}"#),
            Err(Refused("no such note".into()))
        );
    }
}
