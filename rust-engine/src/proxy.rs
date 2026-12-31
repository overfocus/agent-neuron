// The engine's proxy for a confined neuron's named hosts (decision 0018, S2b).
//
// The sandbox holds a connection by port, never by host, so a neuron whose
// `may.connect` names a host is given one loopback port to reach — this
// proxy's — and the proxy opens a way out only to a `host:port` the neuron
// listed. One listener per neuron: the list a port enforces is that neuron's
// and nobody else's, and its fresh credential stops a direct loopback grant
// from borrowing another neuron's proxy.
//
// It speaks the two forms a proxy-aware program uses: `CONNECT host:port`
// (a tunnel, which is how TLS passes through untouched — the engine reads
// none of it) and a request with an absolute `http://` target, which is sent
// on as an ordinary request for the path, one request per connection. Anything
// else, and anything not listed, is refused. Standard library only.
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const HEAD_CAP: usize = 16 * 1024;
const PATIENCE: Duration = Duration::from_secs(10);

/// Ends its proxy when dropped: the listener, and the connections it made. A
/// worker holds each call it runs to the call's own `may`, so a proxy lives as
/// long as the call and no longer.
#[derive(Debug)]
pub struct Open {
    port: u16,
    ways: Arc<Ways>,
}

/// The connections out that a proxy has open, by a number of their own.
#[derive(Debug, Default)]
struct Ways {
    over: AtomicBool,
    out: Mutex<(u64, HashMap<u64, TcpStream>)>,
}

/// One of them, taken off the list when it is done.
struct Way<'a>(&'a Ways, u64);

impl Drop for Way<'_> {
    fn drop(&mut self) {
        self.0.out.lock().unwrap_or_else(|p| p.into_inner()).1.remove(&self.1);
    }
}

impl Ways {
    /// `None` when the proxy is over, or the connection cannot be kept.
    fn add(&self, upstream: &TcpStream) -> Option<Way<'_>> {
        let kept = upstream.try_clone().ok()?;
        let mut out = self.out.lock().unwrap_or_else(|p| p.into_inner());
        if self.over.load(Ordering::SeqCst) {
            return None;
        }
        out.0 += 1;
        let n = out.0;
        out.1.insert(n, kept);
        Some(Way(self, n))
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        self.ways.over.store(true, Ordering::SeqCst);
        // An upstream that never closes would keep its connection for good.
        for upstream in self.ways.out.lock().unwrap_or_else(|p| p.into_inner()).1.values() {
            let _ = upstream.shutdown(Shutdown::Both);
        }
        // Wakes the listener, which waits in `accept`. Tried again on a machine
        // that has no descriptor to spare just now.
        for _ in 0..10 {
            if TcpStream::connect_timeout(&([127, 0, 0, 1], self.port).into(), Duration::from_secs(1)).is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// Start the proxy of one neuron: a loopback listener that lives as long as
/// the `Open` it returns, enforcing `allow` (entries `host:port`, as the `may`
/// wrote them). Returns its port and a fresh credential too.
pub fn start(neuron: &str, allow: Vec<String>) -> Result<(u16, String, Open), String> {
    let credential = fresh_credential()?;
    let authorization = base64(format!("neuron:{credential}").as_bytes());
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| format!("the proxy of '{}' cannot listen ({})", neuron, e))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("the proxy of '{}' has no address ({})", neuron, e))?
        .port();
    let neuron = neuron.to_string();
    let ways = Arc::new(Ways::default());
    let theirs = ways.clone();
    std::thread::Builder::new()
        .name(format!("proxy-{}", neuron))
        .spawn(move || {
            for client in listener.incoming() {
                if theirs.over.load(Ordering::SeqCst) {
                    return;
                }
                let Ok(client) = client else {
                    std::thread::sleep(Duration::from_millis(10));
                    continue;
                };
                let ways = theirs.clone();
                let (neuron, allow, authorization) = (neuron.clone(), allow.clone(), authorization.clone());
                // Refused, the closure and its client go: the connection closes
                // at once, and the program's request fails, never waits.
                let _ = crate::host::spawn_thread("proxy-conn", move || serve(client, &neuron, &allow, &authorization, &ways));
            }
        })
        .map_err(|e| format!("a proxy cannot start ({})", e))?;
    Ok((port, credential, Open { port, ways }))
}

/// One connection from the confined program.
fn serve(mut client: TcpStream, neuron: &str, allow: &[String], authorization: &str, ways: &Ways) {
    let _ = client.set_read_timeout(Some(PATIENCE));
    let Some(head) = read_head(&mut client) else {
        return refuse(&mut client, "400 Bad Request");
    };
    if !authorized(&head, authorization) {
        let _ = writeln!(std::io::stderr(), "confine: '{neuron}' refused a proxy request: bad credentials");
        return refuse(&mut client, "407 Proxy Authentication Required");
    }
    let line = String::from_utf8_lossy(&head).lines().next().unwrap_or("").to_string();
    let mut parts = line.split(' ');
    let (method, target) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    let tunnel = method == "CONNECT";
    let Some(wanted) = (if tunnel {
        authority(target, None)
    } else {
        target
            .strip_prefix("http://")
            .and_then(|rest| authority(rest.split('/').next().unwrap_or(""), Some(80)))
    }) else {
        return refuse(&mut client, "400 Bad Request");
    };
    if !allow.contains(&wanted) {
        // The run's own stderr, never the trace: a refusal here is the
        // program's failure to report (0018 point 7), and this line is for
        // whoever is working out why.
        let _ = writeln!(
            std::io::stderr(),
            "confine: '{}' was refused a connection to {}: its may does not list it",
            neuron,
            wanted
        );
        return refuse(&mut client, "403 Forbidden");
    }
    let Some(mut upstream) = dial(&wanted) else {
        return refuse(&mut client, "502 Bad Gateway");
    };
    let Some(_way) = ways.add(&upstream) else { return };
    let started = if tunnel {
        client.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
    } else {
        upstream.write_all(&origin_form(&head))
    };
    if started.is_err() {
        return;
    }
    let _ = client.set_read_timeout(None);
    let (Ok(mut client_in), Ok(mut upstream_in)) = (client.try_clone(), upstream.try_clone()) else {
        return;
    };
    // Bytes both ways until either side is done; then both ends are closed.
    // A refused thread ends the connection (both ends close as they drop).
    let spawned = crate::host::spawn_thread("proxy-up", move || {
        let _ = std::io::copy(&mut client_in, &mut upstream);
        let _ = upstream.shutdown(Shutdown::Write);
    });
    if spawned.is_err() {
        return;
    }
    let _ = std::io::copy(&mut upstream_in, &mut client);
    // Both ends closed: the other direction's thread ends and drops its own.
    let _ = client.shutdown(Shutdown::Both);
}

/// The request's head, through its blank line (and whatever came with it).
fn read_head(client: &mut TcpStream) -> Option<Vec<u8>> {
    let mut head = Vec::new();
    let mut buf = [0u8; 1024];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        if head.len() > HEAD_CAP {
            return None;
        }
        match client.read(&mut buf) {
            Ok(n) if n > 0 => head.extend_from_slice(&buf[..n]),
            _ => return None,
        }
    }
    Some(head)
}

/// `host:port` in the form a `may` writes it: lower case, the port present
/// (`default` when the target left it out), nothing but a host before it.
fn authority(target: &str, default: Option<u16>) -> Option<String> {
    let (host, port) = match target.rsplit_once(':') {
        Some((h, p)) => (h, p.parse::<u16>().ok()?),
        None => (target, default?),
    };
    let ok = !host.is_empty() && host.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-');
    (ok && port != 0).then(|| format!("{}:{}", host.to_ascii_lowercase(), port))
}

/// A request that named an absolute `http://host/path` target, as the server
/// itself expects it: the path alone on the request line (not every server
/// takes the absolute form), and `Connection: close`, so the program opens a
/// new connection — and is checked again — for its next request.
fn origin_form(head: &[u8]) -> Vec<u8> {
    let end = head.windows(4).position(|w| w == b"\r\n\r\n").map(|i| i + 4).unwrap_or(head.len());
    let text = String::from_utf8_lossy(&head[..end]).to_string();
    let mut lines = text.split("\r\n");
    let first = lines.next().unwrap_or("");
    let mut parts = first.splitn(3, ' ');
    let (method, target, version) = (
        parts.next().unwrap_or(""),
        parts.next().unwrap_or(""),
        parts.next().unwrap_or("HTTP/1.1"),
    );
    let after = target.strip_prefix("http://").unwrap_or(target);
    let path = after.find('/').map(|i| &after[i..]).unwrap_or("/");
    let mut out = format!("{} {} {}\r\n", method, path, version);
    for line in lines.filter(|l| !l.is_empty()) {
        let name = line.split(':').next().unwrap_or("").to_ascii_lowercase();
        if name != "connection" && name != "proxy-connection" && name != "proxy-authorization" {
            out.push_str(line);
            out.push_str("\r\n");
        }
    }
    out.push_str("Connection: close\r\n\r\n");
    let mut bytes = out.into_bytes();
    bytes.extend_from_slice(&head[end..]);
    bytes
}

fn dial(wanted: &str) -> Option<TcpStream> {
    wanted
        .to_socket_addrs()
        .ok()?
        .find_map(|addr| TcpStream::connect_timeout(&addr, PATIENCE).ok())
}

fn refuse(client: &mut TcpStream, status: &str) {
    let challenge = if status == "407 Proxy Authentication Required" {
        "Proxy-Authenticate: Basic realm=\"agent-neuron\"\r\n"
    } else {
        ""
    };
    let _ = client.write_all(format!("HTTP/1.1 {status}\r\n{challenge}Content-Length: 0\r\nConnection: close\r\n\r\n").as_bytes());
    let _ = client.shutdown(Shutdown::Both);
}

/// A standard Basic proxy credential, compared without revealing where a
/// wrong value differs. No credential is ever included in a refusal.
fn authorized(head: &[u8], expected: &str) -> bool {
    let end = head.windows(4).position(|w| w == b"\r\n\r\n").unwrap_or(head.len());
    String::from_utf8_lossy(&head[..end]).split("\r\n").skip(1).any(|line| {
        let Some((name, value)) = line.split_once(':') else {
            return false;
        };
        if !name.eq_ignore_ascii_case("proxy-authorization") {
            return false;
        }
        let Some((scheme, credential)) = value.trim().split_once(' ') else {
            return false;
        };
        scheme.eq_ignore_ascii_case("basic") && ct_eq(credential.trim_start_matches(' ').as_bytes(), expected.as_bytes())
    })
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff = (a.len() ^ b.len()) as u32;
    for i in 0..a.len().max(b.len()) {
        diff |= (a.get(i).copied().unwrap_or(0) ^ b.get(i).copied().unwrap_or(0)) as u32;
    }
    diff == 0
}

/// Proxy credentials require fresh OS entropy: failure refuses the plant.
fn fresh_credential() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut file| file.read_exact(&mut bytes))
        .map_err(|e| format!("a proxy credential cannot be made ({e})"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = (chunk[0] as u32) << 16 | (chunk.get(1).copied().unwrap_or(0) as u32) << 8 | chunk.get(2).copied().unwrap_or(0) as u32;
        out.push(ALPHABET[((n >> 18) & 63) as usize] as char);
        out.push(ALPHABET[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            ALPHABET[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            ALPHABET[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basic_credentials_use_standard_base64_and_must_match() {
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        let head = b"GET http://example.local/ HTTP/1.1\r\npRoXy-AuThOrIzAtIoN: basic Zm9v\r\n\r\n";
        assert!(authorized(head, "Zm9v"));
        let spaced = b"GET http://example.local/ HTTP/1.1\r\nProxy-Authorization: Basic   Zm9v\r\n\r\n";
        assert!(authorized(spaced, "Zm9v"));
        assert!(!authorized(head, "Zm9v="));
        assert!(!authorized(b"GET http://example.local/ HTTP/1.1\r\n\r\n", "Zm9v"));
    }

    #[test]
    fn authorization_in_a_plain_request_body_is_not_a_header() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        let upstream = TcpListener::bind("127.0.0.1:0").expect("upstream listener");
        let upstream_port = upstream.local_addr().expect("upstream address").port();
        let hits = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&hits);
        std::thread::spawn(move || {
            for stream in upstream.incoming().flatten() {
                counted.fetch_add(1, Ordering::SeqCst);
                let mut stream = stream;
                let mut buf = [0u8; 2048];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            }
        });
        let (proxy_port, credential, _open) = start("a", vec![format!("127.0.0.1:{upstream_port}")]).expect("proxy");
        let body = format!(
            "Proxy-Authorization: Basic {}\r\n",
            base64(format!("neuron:{credential}").as_bytes())
        );
        let request = format!(
            "POST http://127.0.0.1:{upstream_port}/ HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let mut client = TcpStream::connect(("127.0.0.1", proxy_port)).expect("proxy connection");
        client.write_all(request.as_bytes()).expect("request");
        client.shutdown(Shutdown::Write).expect("request finished");
        let mut response = String::new();
        client.read_to_string(&mut response).expect("proxy response");
        assert!(response.starts_with("HTTP/1.1 407 "), "{response}");
        assert_eq!(hits.load(Ordering::SeqCst), 0, "a body credential never reached upstream");
    }

    #[test]
    fn origin_requests_do_not_forward_proxy_credentials() {
        let head = b"POST http://example.local/path HTTP/1.1\r\nHost: example.local\r\nProxy-Authorization: Basic secret\r\nContent-Length: 4\r\n\r\nbody";
        let out = String::from_utf8(origin_form(head)).expect("origin request");
        assert_eq!(
            out,
            "POST /path HTTP/1.1\r\nHost: example.local\r\nContent-Length: 4\r\nConnection: close\r\n\r\nbody"
        );
    }

    #[test]
    fn a_proxy_ends_with_what_it_was_for() {
        // An upstream that takes a connection and never closes its end.
        let upstream = TcpListener::bind("127.0.0.1:0").expect("bind");
        let to = format!("127.0.0.1:{}", upstream.local_addr().expect("addr").port());
        let (port, credential, open) = start("a", vec![to.clone()]).expect("proxy");
        let mut client = TcpStream::connect(("127.0.0.1", port)).expect("it listens");
        let secret = base64(format!("neuron:{credential}").as_bytes());
        write!(client, "CONNECT {to} HTTP/1.1\r\nProxy-Authorization: Basic {secret}\r\n\r\n").expect("asked");
        let (mut far, _) = upstream.accept().expect("the way out");
        drop(client);
        far.set_read_timeout(Some(Duration::from_secs(5))).expect("a limit");
        assert_eq!(far.read(&mut [0; 8]).expect("half closed"), 0);
        assert_eq!(open.ways.out.lock().unwrap().1.len(), 1, "the way out is open");
        let ways = open.ways.clone();
        drop(open);
        let closed = (0..100).any(|_| {
            std::thread::sleep(Duration::from_millis(20));
            ways.out.lock().unwrap().1.is_empty()
        });
        assert!(closed, "the way out outlived the proxy");
        let gone = (0..100).any(|_| {
            std::thread::sleep(Duration::from_millis(20));
            TcpStream::connect(("127.0.0.1", port)).is_err()
        });
        assert!(gone, "it still listens");
    }
}
