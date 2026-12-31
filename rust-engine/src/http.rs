// The `http` neuron's client (SPEC 3.3): a std-only HTTP/1.1 client, one
// request per call. The input value (3.1) is POSTed as `application/json` to
// the neuron's URL; the reply is read whole, under a size cap, and shaped per
// 7.2 on the engine's side. Redirects are not followed; there is no
// authentication. An `https://` call goes out through the system's `curl`, one
// process a call (`curl.rs`, decision 0044), and its response is read here as a
// socket's is.
//
// Connections are kept (decision 0030): per origin (host and port) worker
// threads, each holding one keep-alive connection. A call goes to an idle
// worker when there is one and to a new worker when there is not, so a call
// never waits for a connection (SPEC 2.4: a call held back has not started)
// and a thousand calls a second to one server reuse the connections they
// opened instead of a thousand new ones a second (which ran a machine out of
// local ports). A connection is kept only after a response whose end is known
// (a Content-Length, a 204 with no body, a chunked body read through its
// trailers) that did not say `Connection: close`; anything else closes it.
// Before a kept connection is used it is looked at: one the server closed, or
// on which it sent something unasked (a 408), is dropped and a new one opened.
// A request on a kept connection that still failed before any byte of a
// response is sent once more on a new connection only for a call with no
// effect: an effect call is never sent twice (SPEC 11.3).
//
// A call reports through the engine's host
// queue — the same channel the process layer reports through — stamped when
// the thread pushed it. A cancel (staleness or the call's timeout) shuts the
// socket down both ways. The thread's deadline is the call's `timeout` as
// well, but the thread reports nothing at it: the engine owns the timeout (a
// call times out only when strictly longer, 6.1's `timed out after N ms`, the
// outcome at the same instant winning, 6.2 rule 7). What a cancelled or
// deadlined thread read (a late reply) is discarded and frees nothing.
use crate::curl::{self, Curl};
use crate::host;
use crate::json;
use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;

/// A worker with no call for this long closes its connection and ends.
const IDLE: Duration = Duration::from_secs(30);

/// The response body's cap: the size 3.1 puts on a level 0 output and 3.2 on
/// a level 1 line. An http response body is the call's output; the engine
/// reports one over this cap as `output too large` (6.1's `output` row).
pub const BODY_CAP: usize = 1_048_576;
/// The response head's cap (status line and headers).
const HEAD_CAP: usize = 32_768;
/// A chunk size line's cap.
const CHUNK_LINE_CAP: usize = 256;

/// One request's whole outcome, as the client reports it (SPEC 3.3).
#[derive(Debug)]
pub enum HttpOut {
    /// A 2xx whose body is not one JSON value: a failure (3.3), except to a
    /// caller that drops replies.
    NotJson(String),
    /// A 2xx response whose body is one JSON value: an answer with it.
    Answer(json::Value),
    /// A 2xx response with no body (a 204, or any other 2xx with an empty
    /// body): quiet.
    Quiet,
    /// The response body over the cap: the engine reports `output too large`.
    OverCap,
    /// The request itself failed (a non-2xx, a connect failure, a non-JSON
    /// body): the message starts `http`, as 6.1's `http` row has it.
    Err(String),
}

/// A started request that a cancel can abort: the socket is shut down both
/// ways, or its `curl` is ended. A cancel that arrives while the name is resolving or the connection
/// opening cannot interrupt that step; the thread stops at its next check.
pub struct Cancel {
    sock: Arc<Mutex<Option<TcpStream>>>,
    curl: Arc<Mutex<Option<curl::Stop>>>,
    cancelled: Arc<AtomicBool>,
}

impl Cancel {
    fn new() -> Cancel {
        Cancel {
            sock: Arc::new(Mutex::new(None)),
            curl: Arc::new(Mutex::new(None)),
            cancelled: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Shut the socket down both ways, or end the `curl`, and mark the request cancelled.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        if let Ok(mut slot) = self.sock.lock() {
            if let Some(s) = slot.take() {
                let _ = s.shutdown(std::net::Shutdown::Both);
            }
        }
        if let Some(c) = self.curl.lock().unwrap_or_else(|e| e.into_inner()).take() {
            c.stop();
        }
    }
}

impl Cancel {
    fn handle(&self) -> Cancel {
        Cancel {
            sock: self.sock.clone(),
            curl: self.curl.clone(),
            cancelled: self.cancelled.clone(),
        }
    }
}

/// One call, waiting for or held by a worker of its origin.
struct Job {
    host: String,
    port: u16,
    path: String,
    body: Vec<u8>,
    budget: Budget,
    cancel: Cancel,
    post: host::Post,
    idx: usize,
    resend: bool,
}

#[derive(Default)]
struct Origin {
    queue: VecDeque<Job>,
    workers: usize,
    idle: usize,
}

type OriginRef = Arc<(Mutex<Origin>, Condvar)>;

fn origin_of(host: &str, port: u16) -> OriginRef {
    static ORIGINS: OnceLock<Mutex<HashMap<(String, u16), OriginRef>>> = OnceLock::new();
    let mut all = ORIGINS.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    all.entry((host.to_string(), port)).or_default().clone()
}

/// Begin one request. `deadline` is the call's whole time budget (the
/// neuron's `timeout`), counted from now: waiting for a connection, the
/// connect and every step after spend it. `idx` indexes the call on the
/// engine's side.
pub fn begin(post: host::Post, idx: usize, url: &str, body: &[u8], deadline: Duration, resend: bool) -> Cancel {
    let cancel = Cancel::new();
    let budget = Budget {
        started: std::time::Instant::now(),
        deadline,
    };
    if is_https(url) {
        let (u, body, c, late) = (url.to_string(), body.to_vec(), cancel.handle(), post.clone());
        let started = host::spawn_thread("https", move || {
            let out = over_curl(&u, &body, &budget, &c);
            // As a worker's: a cancelled call reports nothing.
            if let (Some(out), false) = (out, cancelled(&c)) {
                post.post(host::Ev::HttpDone { idx, out });
            }
        });
        if let Err(why) = started {
            let out = HttpOut::Err(format!("http: {why}"));
            late.post(host::Ev::HttpDone { idx, out });
        }
        return cancel;
    }
    let Some((host, port, path)) = parse_url(url) else {
        // Nothing to wait for: the answer is posted now, for the engine's
        // next pump (a fresh cancel cannot have been called yet).
        let out = HttpOut::Err(format!("http: the URL cannot be used as a plain http request: '{url}'"));
        post.post(host::Ev::HttpDone { idx, out });
        return cancel;
    };
    let origin = origin_of(&host, port);
    let job = Job {
        host,
        port,
        path,
        body: body.to_vec(),
        budget,
        cancel: cancel.handle(),
        post,
        idx,
        resend,
    };
    let (lock, cv) = &*origin;
    let mut o = lock.lock().unwrap_or_else(|e| e.into_inner());
    o.queue.push_back(job);
    // Every queued call has an idle worker or a new one (unless the system
    // refuses the thread, below).
    if o.queue.len() > o.idle {
        let w = origin.clone();
        match host::spawn_thread("http", move || worker(w)) {
            Ok(()) => o.workers += 1,
            // Refused with no worker alive, nobody would run the job: it is
            // this one (pushed last, under this lock) and it fails now. With
            // a worker alive (busy), the job waits for it, up to its own
            // timeout: that worker takes the queue before it idles.
            Err(why) if o.workers == 0 => {
                if let Some(job) = o.queue.pop_back() {
                    job.post.post(host::Ev::HttpDone {
                        idx: job.idx,
                        out: HttpOut::Err(format!("http: {why}")),
                    });
                }
            }
            Err(_) => {}
        }
    }
    cv.notify_one();
    cancel
}

/// One of an origin's workers: its calls one at a time, on one connection
/// kept between them, until it has had none for IDLE.
fn worker(origin: OriginRef) {
    let (lock, cv) = &*origin;
    let mut conn: Option<TcpStream> = None;
    loop {
        let job = {
            let mut o = lock.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if let Some(j) = o.queue.pop_front() {
                    break j;
                }
                o.idle += 1;
                let (g, waited) = cv.wait_timeout(o, IDLE).unwrap_or_else(|e| e.into_inner());
                o = g;
                o.idle -= 1;
                if waited.timed_out() && o.queue.is_empty() {
                    o.workers -= 1;
                    return;
                }
            }
        };
        if cancelled(&job.cancel) {
            continue;
        }
        let (out, keep) = call(&mut conn, &job);
        if !keep || cancelled(&job.cancel) {
            conn = None;
        }
        // A cancelled request, and one that gave up at its deadline with
        // nothing read, report nothing: the engine's timeout owns the call.
        if cancelled(&job.cancel) {
            continue;
        }
        if let Some(out) = out {
            job.post.post(host::Ev::HttpDone { idx: job.idx, out });
        }
    }
}

/// One `https` call, its response read from its own `curl`.
fn over_curl(url: &str, body: &[u8], budget: &Budget, cancel: &Cancel) -> Option<HttpOut> {
    let mut c = match Curl::start(Some(budget.left()?), true) {
        Ok(c) => c,
        Err(why) => return Some(HttpOut::Err(format!("http: {why}"))),
    };
    *cancel.curl.lock().unwrap_or_else(|e| e.into_inner()) = Some(c.stopper());
    if cancelled(cancel) {
        return None;
    }
    c.send(&curl::Request {
        url,
        verb: "POST",
        headers: &[("Content-Type", "application/json")],
        body: &String::from_utf8_lossy(body),
    });
    read_response(&mut c, budget, cancel, &mut false, &mut false)
}

fn cancelled(c: &Cancel) -> bool {
    c.cancelled.load(Ordering::SeqCst)
}

/// Did a read or a write end by the engine's word and not the server's: a
/// cancel, or the call's deadline, which every socket wait here is set to?
/// Then there is no outcome to push. (A socket calls its own timeout
/// `WouldBlock`; a `TimedOut` is the network's.)
fn gave_up(e: &std::io::Error, cancel: &Cancel) -> bool {
    e.kind() == std::io::ErrorKind::WouldBlock || cancelled(cancel)
}

/// The request's remaining time: `left()` is what is still there of the
/// call's budget; a `None` ends the effort with nothing read (the engine's
/// timeout owns the outcome).
struct Budget {
    started: std::time::Instant,
    deadline: Duration,
}

impl Budget {
    fn left(&self) -> Option<Duration> {
        let spend = self.started.elapsed();
        if spend >= self.deadline {
            None
        } else {
            Some(self.deadline - spend)
        }
    }
}

/// One request on a fresh connection, not kept: the unit tests' way in.
#[cfg(test)]
fn request(url: &str, body: &[u8], deadline: Duration, cancel: &Cancel) -> Option<HttpOut> {
    let (host, port, path) = parse_url(url)?;
    let job = Job {
        host,
        port,
        path,
        body: body.to_vec(),
        budget: Budget {
            started: std::time::Instant::now(),
            deadline,
        },
        cancel: cancel.handle(),
        post: host::Host::new().post_handle(),
        idx: 0,
        resend: true,
    };
    call(&mut None, &job).0
}

/// Run one call on `conn` (opening it if there is none): the outcome, `None`
/// for the deadline or a cancel with nothing to push, and whether the
/// connection may carry the next call.
fn call(conn: &mut Option<TcpStream>, job: &Job) -> (Option<HttpOut>, bool) {
    for attempt in 0..2 {
        if conn.as_ref().is_some_and(|s| !still_open(s)) {
            *conn = None;
        }
        let reused = conn.is_some();
        if conn.is_none() {
            match connect(&job.host, job.port, &job.budget, &job.cancel) {
                Ok(s) => *conn = Some(s),
                Err(out) => return (out, false),
            }
        }
        let s = conn.as_mut().expect("a connection");
        if let Ok(mut slot) = job.cancel.sock.lock() {
            if cancelled(&job.cancel) {
                return (None, false);
            }
            *slot = s.try_clone().ok();
        }
        let mut keep = true;
        let mut early = false;
        let out = exchange(s, job, &mut keep, &mut early);
        if let Ok(mut slot) = job.cancel.sock.lock() {
            *slot = None;
        }
        // A kept connection the server had closed: once more, on a new one.
        if job.resend && reused && early && attempt == 0 && !cancelled(&job.cancel) && job.budget.left().is_some() {
            *conn = None;
            continue;
        }
        let keep = keep && matches!(out, Some(HttpOut::Answer(_)) | Some(HttpOut::Quiet));
        return (out, keep);
    }
    (None, false)
}

/// Is a kept connection still good to send on: not closed by the server,
/// and with nothing unasked waiting on it (a 408, a late body)?
fn still_open(s: &TcpStream) -> bool {
    if s.set_nonblocking(true).is_err() {
        return false;
    }
    let good = matches!(s.peek(&mut [0u8; 1]), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock);
    s.set_nonblocking(false).is_ok() && good
}

/// Resolve and connect within the budget. `Err(None)` is the deadline or a
/// cancel; `Err(Some(out))` a failure to push.
fn connect(host: &str, port: u16, budget: &Budget, cancel: &Cancel) -> Result<TcpStream, Option<HttpOut>> {
    let Some(_) = budget.left() else { return Err(None) };
    // The name's resolution is the one step a cancel cannot interrupt: the
    // platform's resolver blocks, and std does not abort it.
    let addrs: Vec<SocketAddr> = match (host, port).to_socket_addrs() {
        Ok(it) => it.collect(),
        Err(e) => return Err(Some(HttpOut::Err(format!("http: cannot resolve '{host}': {e}")))),
    };
    if addrs.is_empty() {
        return Err(Some(HttpOut::Err(format!("http: cannot resolve '{host}' (no addresses)"))));
    }
    let mut last = "nothing answered".to_string();
    for addr in addrs {
        let Some(left) = budget.left() else { return Err(None) };
        if cancelled(cancel) {
            return Err(None);
        }
        match TcpStream::connect_timeout(&addr, left) {
            Ok(s) => {
                let _ = s.set_nodelay(true);
                return Ok(s);
            }
            // The deadline ended it, or the cancel: no outcome to push.
            Err(e) if cancelled(cancel) || (e.kind() == std::io::ErrorKind::TimedOut && budget.left().is_none()) => return Err(None),
            Err(e) => last = format!("{} ({addr}: {e})", last),
        }
    }
    Err(Some(HttpOut::Err(format!("http: cannot connect to {host}:{port}: {last}"))))
}

/// Write the POST and read its response on `s`. `keep` ends false when the
/// connection cannot carry another call; `early` is true when it failed
/// before any byte of a response (the server had closed it).
fn exchange(s: &mut TcpStream, job: &Job, keep: &mut bool, early: &mut bool) -> Option<HttpOut> {
    let (budget, cancel) = (&job.budget, &job.cancel);
    let head_budget = budget.left()?;
    let _ = s.set_read_timeout(Some(head_budget));
    let _ = s.set_write_timeout(Some(head_budget));
    let head = format!(
        "POST {} HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        job.path,
        host_with_port(&job.host, job.port),
        job.body.len()
    );
    let full = [head.as_bytes(), &job.body].concat();
    if let Err(e) = s.write_all(&full) {
        *keep = false;
        if gave_up(&e, cancel) {
            return None;
        }
        *early = true;
        return Some(HttpOut::Err(format!("http: the request's write failed: {e}")));
    }
    read_response(s, budget, cancel, keep, early)
}

pub(crate) fn host_with_port(host: &str, port: u16) -> String {
    if port == 80 {
        host.to_string()
    } else {
        format!("{host}:{port}")
    }
}

/// An `https://` URL that is otherwise one `parse_url` takes.
pub(crate) fn is_https(url: &str) -> bool {
    url.strip_prefix("https://")
        .is_some_and(|rest| parse_url(&format!("http://{rest}")).is_some())
}

/// `http://host[:port][/path]` only, and a URL that needs user info or escapes is
/// refused here as unusable (3.3 has no authentication).
pub(crate) fn parse_url(url: &str) -> Option<(String, u16, String)> {
    let rest = url.strip_prefix("http://")?;
    if rest.contains('@') || rest.contains('\\') || rest.contains(' ') {
        return None;
    }
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], rest[i..].to_string()),
        None => (rest, "/".to_string()),
    };
    if authority.is_empty() {
        return None;
    }
    let (host, port) = match authority.rfind(':') {
        Some(i) => {
            let digit = authority[i + 1..].chars().all(|c| c.is_ascii_digit());
            if !digit {
                return None;
            }
            let p: u16 = authority[i + 1..].parse().ok()?;
            (authority[..i].to_string(), p)
        }
        None => (authority.to_string(), 80),
    };
    if host.is_empty() {
        return None;
    }
    Some((host, port, path))
}

/// The response: head to its blank line, body as the head says, under the
/// cap. Whatever read past the head's blank line rides in the body: the head
/// reader's surplus is never thrown away. The deadline holds throughout; at
/// it the client stops and returns `None` (the engine's timeout owns the
/// call).
fn read_response(s: &mut dyn Wire, budget: &Budget, cancel: &Cancel, keep: &mut bool, early: &mut bool) -> Option<HttpOut> {
    let out = read_response_inner(s, budget, cancel, keep, early);
    if !matches!(out, Some(HttpOut::Answer(_)) | Some(HttpOut::Quiet)) {
        *keep = false;
    }
    out
}

fn read_response_inner(s: &mut dyn Wire, budget: &Budget, cancel: &Cancel, keep: &mut bool, early: &mut bool) -> Option<HttpOut> {
    let mut head: Vec<u8> = Vec::new();
    let mut buf = [0u8; 8192];
    let head_done = loop {
        if let Some(hit) = head.windows(4).position(|w| w == b"\r\n\r\n") {
            break hit;
        }
        if head.len() > HEAD_CAP {
            return Some(HttpOut::Err(format!("http: the response head is over {HEAD_CAP} bytes")));
        }
        s.wait_at_most(budget.left()?);
        match s.read(&mut buf) {
            Ok(0) => {
                *early = head.is_empty();
                return Some(HttpOut::Err("http: the server closed before a response head".into()));
            }
            Ok(n) => head.extend_from_slice(&buf[..n]),
            Err(e) => {
                if gave_up(&e, cancel) {
                    return None;
                }
                *early = head.is_empty();
                if curl::never_sent(&e) {
                    return Some(HttpOut::Err(format!("http: {e}")));
                }
                return Some(HttpOut::Err(format!("http: the response head could not be read: {e}")));
            }
        }
    };
    // The body starts at the head's blank line; whatever the head reader
    // already read rides with it into the body's source.
    let over = head.split_off(head_done + 4);
    let mut src = Src { sock: s, carry: over };
    let text = String::from_utf8_lossy(&head[..head_done]);
    let mut lines = text.split("\r\n").filter(|l| !l.is_empty());
    let status_line = lines.next().unwrap_or("").to_string();
    let status: u16 = match status_line
        .strip_prefix("HTTP/")
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse().ok())
    {
        Some(c) => c,
        None => return Some(HttpOut::Err(format!("http: unreadable status line '{}'", trim(&status_line, 120)))),
    };
    let rest_of_line = status_line.splitn(3, ' ').nth(2).unwrap_or("").trim().to_string();
    // Only an HTTP/1.1 response keeps its connection by default.
    if !status_line.starts_with("HTTP/1.1 ") {
        *keep = false;
    }
    if (200..300).contains(&status) && status == 204 {
        // A 204 carries no body (RFC 9110 6.4.2); one that says it has one, or
        // sent bytes past its head, leaves the connection at no known point.
        let lower = text.to_ascii_lowercase();
        let says_body = lower
            .lines()
            .any(|l| l.starts_with("transfer-encoding:") || l.strip_prefix("content-length:").is_some_and(|v| v.trim() != "0"));
        if says_body || !src.carry.is_empty() {
            *keep = false;
        }
        return Some(HttpOut::Quiet);
    }
    if !(200..300).contains(&status) {
        // No redirects (3.3): a non-2xx is the error of its status; the body
        // is not read.
        let why = if rest_of_line.is_empty() {
            format!("{status}")
        } else {
            format!("{status} {}", trim(&rest_of_line, 80))
        };
        return Some(HttpOut::Err(format!("http: the server answered {why}")));
    }
    let mut content_length: Option<usize> = None;
    let mut chunked = false;
    for h in lines {
        let Some((k, v)) = h.split_once(':') else { continue };
        let k = k.trim().to_ascii_lowercase();
        let v = v.trim().to_ascii_lowercase();
        if k == "content-length" {
            content_length = v.parse().ok();
        } else if k == "transfer-encoding" && v.contains("chunked") {
            chunked = true;
        } else if k == "connection" && v.split(',').any(|t| t.trim() == "close") {
            *keep = false;
        } else if k == "content-encoding" && !v.is_empty() && v != "identity" {
            return Some(HttpOut::Err(format!(
                "http: the server's encoding '{v}' cannot be read by a plain client"
            )));
        }
    }
    // A body without a length ends at EOF: the connection ends with it. Both
    // a length and chunked is a response not to trust past (RFC 9112 6.3).
    if (!chunked && content_length.is_none()) || (chunked && content_length.is_some()) {
        *keep = false;
    }
    let loaded = if chunked {
        read_chunked(&mut src, budget, cancel, keep)
    } else {
        read_plain(&mut src, content_length, budget, cancel)
    };
    // Bytes past the body: the connection is not at a response's start.
    if !src.carry.is_empty() {
        *keep = false;
    }
    // `None` is the deadline or a cancel ending the effort with nothing read
    // (the engine's timeout owns it); `Err` is an outcome to push.
    let loaded = loaded?;
    let body = match loaded {
        Ok(None) => return Some(HttpOut::Quiet), // an empty 2xx body
        Ok(Some(body)) => body,
        Err(out) => return Some(out),
    };
    Some(shape_body(status, &body).unwrap_or(HttpOut::Quiet))
}

/// What a response is read from: a socket, or a `curl` that carries the call.
trait Wire: Read {
    fn wait_at_most(&mut self, left: Duration);
}

impl Wire for TcpStream {
    fn wait_at_most(&mut self, left: Duration) {
        let _ = self.set_read_timeout(Some(left));
    }
}

/// Its reads end when it does: at a cancel, which the engine sends at the
/// call's timeout too, and a second after that by its own clock.
impl Wire for Curl {
    fn wait_at_most(&mut self, _: Duration) {}
}

/// The response body's source: the socket, plus whatever the head reader
/// already read past the head. `fill` never blocks while bytes are buffered.
struct Src<'a> {
    sock: &'a mut dyn Wire,
    carry: Vec<u8>,
}

impl<'a> Src<'a> {
    /// One read into `buf`: the buffered bytes first, else the socket (whose
    /// read timeout was set by the caller).
    fn fill(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if !self.carry.is_empty() {
            let n = buf.len().min(self.carry.len());
            buf[..n].copy_from_slice(&self.carry[..n]);
            self.carry.drain(..n);
            return Ok(n);
        }
        self.sock.read(buf)
    }
}

/// A done body: `None` when empty (quiet); otherwise `Some(2xx: the answer)`.
fn shape_body(status: u16, body: &[u8]) -> Option<HttpOut> {
    let _ = status;
    if body.is_empty() {
        return None;
    }
    let text = match std::str::from_utf8(body) {
        Ok(t) => t,
        Err(_) => return Some(HttpOut::NotJson("http: the body is not UTF-8".into())),
    };
    match json::parse(text) {
        Ok(v) => Some(HttpOut::Answer(v)),
        Err(_) => Some(HttpOut::NotJson(format!(
            "http: the server's 2xx body is not one JSON value: {}",
            trim(text, 200)
        ))),
    }
}

/// The body under a `Content-Length`, or to EOF without one; `Err` is an
/// outcome to push, `Ok(None)` an empty body.
fn read_plain(src: &mut Src, content_length: Option<usize>, budget: &Budget, cancel: &Cancel) -> Option<Result<Option<Vec<u8>>, HttpOut>> {
    if let Some(w) = content_length {
        if w > BODY_CAP {
            return Some(Err(HttpOut::OverCap));
        }
    }
    let mut body: Vec<u8> = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        if content_length.map(|w| body.len() >= w).unwrap_or(false) {
            break;
        }
        src.sock.wait_at_most(budget.left()?);
        let n = match src.fill(&mut buf) {
            Ok(n) => n,
            Err(e) => {
                if gave_up(&e, cancel) {
                    return None;
                }
                return Some(Err(HttpOut::Err(format!("http: the body could not be read: {e}"))));
            }
        };
        if n == 0 {
            // EOF: without a length, that is the whole body; a body
            // that ends before its length never completes.
            break;
        }
        if body.len() + n > BODY_CAP {
            return Some(Err(HttpOut::OverCap));
        }
        body.extend_from_slice(&buf[..n]);
    }
    if content_length.map(|w| body.len() < w).unwrap_or(false) {
        return Some(Err(HttpOut::Err("http: the body ended before its length".into())));
    }
    // The body is its length; bytes read past it go back to the source, where
    // they mark the connection as not at a response's start.
    if let Some(w) = content_length {
        if body.len() > w {
            let mut over = body.split_off(w);
            over.extend_from_slice(&src.carry);
            src.carry = over;
        }
    }
    Some(Ok((!body.is_empty()).then_some(body)))
}

/// A `Transfer-Encoding: chunked` body, de-chunked under the cap.
fn read_chunked(src: &mut Src, budget: &Budget, cancel: &Cancel, keep: &mut bool) -> Option<Result<Option<Vec<u8>>, HttpOut>> {
    let mut body: Vec<u8> = Vec::new();
    let mut buf = [0u8; 8192];
    let mut carry: Vec<u8> = Vec::new();
    let mut read_bytes = |src: &mut Src, carry: &mut Vec<u8>| -> Option<Result<(), HttpOut>> {
        src.sock.wait_at_most(budget.left()?);
        match src.fill(&mut buf) {
            Ok(0) => Some(Err(HttpOut::Err("http: the chunked body ended mid-chunk".into()))),
            Ok(n) => {
                carry.extend_from_slice(&buf[..n]);
                Some(Ok(()))
            }
            Err(e) => {
                if gave_up(&e, cancel) {
                    None
                } else {
                    Some(Err(HttpOut::Err(format!("http: the chunked body could not be read: {e}"))))
                }
            }
        }
    };
    loop {
        // One chunk line at a time: a size line, the chunk, its \r\n.
        let line = loop {
            if let Some(hit) = carry.windows(2).position(|w| w == b"\r\n") {
                break carry.drain(..hit + 2).collect::<Vec<u8>>();
            }
            if carry.len() > CHUNK_LINE_CAP {
                return Some(Err(HttpOut::Err("http: a chunk's size line is over its cap".into())));
            }
            match read_bytes(src, &mut carry)? {
                Ok(()) => {}
                Err(e) => return Some(Err(e)),
            }
        };
        let line_text = String::from_utf8_lossy(&line);
        let size_part = line_text.trim().split(';').next().unwrap_or("").trim();
        let size = match usize::from_str_radix(size_part, 16) {
            Ok(n) => n,
            Err(_) => return Some(Err(HttpOut::Err(format!("http: unreadable chunk size '{}'", trim(size_part, 60))))),
        };
        if size == 0 {
            // The last chunk. Its trailers (read and dropped) end at an empty
            // line; then the connection is at the next response's start.
            loop {
                if carry.starts_with(b"\r\n") {
                    carry.drain(..2);
                    break;
                }
                if let Some(hit) = carry.windows(4).position(|w| w == b"\r\n\r\n") {
                    carry.drain(..hit + 4);
                    break;
                }
                if carry.len() > HEAD_CAP {
                    *keep = false;
                    break;
                }
                match read_bytes(src, &mut carry) {
                    Some(Ok(())) => {}
                    // The body is whole; only the connection is lost.
                    _ => {
                        *keep = false;
                        break;
                    }
                }
            }
            if !carry.is_empty() {
                *keep = false;
            }
            break;
        }
        let Some(chunk_end) = size.checked_add(2) else {
            return Some(Err(HttpOut::OverCap));
        };
        let Some(body_end) = body.len().checked_add(size) else {
            return Some(Err(HttpOut::OverCap));
        };
        // Reject the declaration before reading or buffering any of its bytes.
        if body_end > BODY_CAP {
            return Some(Err(HttpOut::OverCap));
        }
        while carry.len() < chunk_end {
            match read_bytes(src, &mut carry)? {
                Ok(()) => {}
                Err(e) => return Some(Err(e)),
            }
        }
        if &carry[size..chunk_end] != b"\r\n" {
            return Some(Err(HttpOut::Err("http: a chunk did not end with CRLF".into())));
        }
        body.extend_from_slice(&carry[..size]);
        carry.drain(..chunk_end);
    }
    Some(Ok((!body.is_empty()).then_some(body)))
}

fn trim(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.trim().to_string()
    } else {
        let head: String = s.chars().take(n).collect();
        let _ = head;
        format!("{}…", s.chars().take(n).collect::<String>().trim_end())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The client's deadline is the call's `timeout`, which the engine
    /// reports: the client says nothing at it, wherever the server stopped.
    #[test]
    fn a_request_that_reaches_its_deadline_reports_nothing() {
        for sent in [
            "",
            "HTTP/1.1 200 OK\r\nContent-",
            "HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\n{\"a\"",
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n9\r\n{\"a\"",
        ] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
            let addr = listener.local_addr().expect("the address");
            let url = format!("http://{addr}/");
            let server = std::thread::spawn(move || {
                let (mut s, _) = listener.accept().expect("the request");
                s.write_all(sent.as_bytes()).expect("the part of a response");
                // Held open until the client goes.
                let _ = s.read_to_end(&mut Vec::new());
            });
            let out = request(&url, b"1", Duration::from_millis(150), &Cancel::new());
            // A request too late to connect leaves the server waiting for one.
            let _ = TcpStream::connect(addr);
            assert!(out.is_none(), "after {sent:?}: {out:?}");
            server.join().expect("the server ends");
        }
    }

    /// A server that fails before the deadline is the call's outcome.
    #[test]
    fn a_request_that_fails_in_time_reports_why() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
        let url = format!("http://{}/", listener.local_addr().expect("the address"));
        drop(listener);
        let out = request(&url, b"1", Duration::from_secs(5), &Cancel::new());
        assert!(matches!(out, Some(HttpOut::Err(_))), "{out:?}");
    }
}
