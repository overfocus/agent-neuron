// `https` through the system's `curl` (decision 0044): the engine is std-only
// and has no TLS, so one `curl` process carries one request, and hands back the
// server's bytes as they came (`-i --raw --http1.1`): the readers of the plain
// clients (`http.rs`, `mcp_neuron.rs`) read them as they read a socket.
//
// What is said to `curl` about the request (the address, the headers with their
// key, the body) goes in on its standard input, never on its command line,
// which every user of the machine can read. `-q` comes first: the user's
// ~/.curlrc has no say here.
use crate::host;
use std::io::{Error, ErrorKind, Read, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Exit codes of a request that never went out: a bad option or address, a
/// name not found, no connection, no TLS, a certificate not trusted. A code
/// that is not here counts as "it may have been sent".
const NEVER_SENT: [i32; 9] = [1, 2, 3, 5, 6, 7, 35, 60, 77];
/// How long a connection may take to open, TLS included.
const CONNECT: Duration = Duration::from_secs(30);

/// Did the request of this read's error never go out? The error's kind says it.
pub fn never_sent(e: &Error) -> bool {
    e.kind() == ErrorKind::NotConnected
}

pub struct Request<'a> {
    pub url: &'a str,
    /// `POST`, or a verb without a body.
    pub verb: &'a str,
    pub headers: &'a [(&'a str, &'a str)],
    pub body: &'a str,
}

impl Request<'_> {
    fn config(&self) -> String {
        let mut c = format!("url = {}\n", quoted(self.url));
        for (k, v) in self.headers {
            c += &format!("header = {}\n", quoted(&format!("{k}: {v}")));
        }
        // No waiting for a `100 Continue`, which the readers do not know.
        c += "header = \"Expect:\"\n";
        c + &match self.verb {
            "POST" => format!("data-raw = {}\n", quoted(self.body)),
            verb => format!("request = {}\n", quoted(verb)),
        }
    }
}

/// A value as `curl`'s configuration reads it.
fn quoted(s: &str) -> String {
    let mut q = String::with_capacity(s.len() + 2);
    q.push('"');
    for c in s.chars() {
        match c {
            '"' | '\\' => q.extend(['\\', c]),
            '\n' => q.push_str("\\n"),
            '\r' => q.push_str("\\r"),
            c => q.push(c),
        }
    }
    q.push('"');
    q
}

/// Ends a request from another thread. Harmless after its end.
pub struct Stop(Arc<Mutex<Child>>);

impl Stop {
    pub fn stop(&self) {
        let _ = self.0.lock().unwrap_or_else(|e| e.into_inner()).kill();
    }
}

/// One request; reading it gives the raw response. A `curl` that fails gives
/// its reason as the error of the read that found the end.
pub struct Curl {
    child: Arc<Mutex<Child>>,
    stdin: Option<ChildStdin>,
    out: ChildStdout,
    own_group: bool,
    ended: Option<Result<(), (ErrorKind, String)>>,
}

impl Curl {
    /// Start `curl`; nothing goes out before `send`. `own_group`: as a program
    /// of the engine's, which the end of the engine ends. A neuron starts it in
    /// its own group instead, so that what ends the neuron ends it.
    pub fn start(limit: Option<Duration>, own_group: bool) -> Result<Curl, String> {
        let mut c = Command::new("curl");
        c.args(["-q", "-sS", "-N", "-i", "--raw", "--http1.1", "--suppress-connect-headers"])
            .args(["--globoff", "--path-as-is", "--proto", "=https", "-K", "-"])
            .args(["--connect-timeout", &CONNECT.as_secs().to_string()]);
        if let Some(l) = limit {
            c.args(["--max-time", &(l.as_secs() + 1).to_string()]);
        }
        c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let started = if own_group { host::spawn_group(&mut c) } else { c.spawn() };
        let mut child = started.map_err(|e| missing(&e))?;
        let (stdin, out) = (child.stdin.take(), child.stdout.take());
        Ok(Curl {
            child: Arc::new(Mutex::new(child)),
            stdin,
            out: out.ok_or("curl has no stdout")?,
            own_group,
            ended: None,
        })
    }

    pub fn stopper(&self) -> Stop {
        Stop(self.child.clone())
    }

    /// Hand the request over. A `curl` that is gone already says why when it is read.
    pub fn send(&mut self, r: &Request) {
        if let Some(mut stdin) = self.stdin.take() {
            let _ = stdin.write_all(r.config().as_bytes());
        }
    }

    /// Its output is over: how it ended, asked once.
    fn end(&mut self) -> Result<(), (ErrorKind, String)> {
        if self.ended.is_none() {
            let mut child = self.child.lock().unwrap_or_else(|e| e.into_inner());
            let mut why = Vec::new();
            if let Some(e) = child.stderr.take() {
                let _ = e.take(2000).read_to_end(&mut why);
            }
            let status = child.wait();
            if self.own_group {
                host::leader_reaped(child.id() as i32);
            }
            let code = status.ok().and_then(|s| s.code());
            self.ended = Some(match code {
                Some(0) => Ok(()),
                _ => Err(reason(code, &String::from_utf8_lossy(&why))),
            });
        }
        self.ended.clone().unwrap_or(Ok(()))
    }
}

impl Read for Curl {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.out.read(buf)?;
        if n == 0 && !buf.is_empty() {
            self.end().map_err(|(kind, why)| Error::new(kind, why))?;
        }
        Ok(n)
    }
}

impl Drop for Curl {
    fn drop(&mut self) {
        if self.ended.is_none() {
            self.stopper().stop();
            let _ = self.end();
        }
    }
}

/// The first line of what `curl` said, without its own prefix, and whether the
/// request can have gone out.
fn reason(code: Option<i32>, said: &str) -> (ErrorKind, String) {
    let Some(code) = code else {
        return (ErrorKind::ConnectionAborted, "curl was ended".into());
    };
    let line = said.lines().find(|l| !l.trim().is_empty()).unwrap_or("it gave no reason").trim();
    let line = line.strip_prefix(&format!("curl: ({code}) ")).unwrap_or(line);
    let kind = if NEVER_SENT.contains(&code) {
        ErrorKind::NotConnected
    } else {
        ErrorKind::ConnectionAborted
    };
    (kind, format!("{line} (curl exit {code})"))
}

fn missing(e: &Error) -> String {
    format!("https needs the system's `curl`, which does not start: {e}")
}

/// Is there a `curl` that speaks `https`? Asked before a run that needs one.
pub fn ready() -> Result<(), String> {
    let mut c = Command::new("curl");
    c.args(["-q", "-V"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let child = host::spawn_group(&mut c).map_err(|e| missing(&e))?;
    let id = child.id() as i32;
    let out = child.wait_with_output();
    host::leader_reaped(id);
    let said = out.map(|o| String::from_utf8_lossy(&o.stdout).to_string()).unwrap_or_default();
    let speaks = |l: &str| {
        l.strip_prefix("Protocols:")
            .is_some_and(|p| p.split_whitespace().any(|p| p == "https"))
    };
    if said.lines().any(speaks) {
        Ok(())
    } else {
        Err("https needs the system's `curl`, and the one on the PATH does not speak it".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_cannot_end_its_quotes_or_its_line() {
        assert_eq!(quoted("a\"b\\c\r\nurl = x"), r#""a\"b\\c\r\nurl = x""#);
        let r = Request {
            url: "https://h/",
            verb: "DELETE",
            headers: &[("A", "b")],
            body: "",
        };
        assert_eq!(
            r.config(),
            "url = \"https://h/\"\nheader = \"A: b\"\nheader = \"Expect:\"\nrequest = \"DELETE\"\n"
        );
    }

    #[test]
    fn only_a_known_code_says_that_nothing_was_sent() {
        let (kind, why) = reason(Some(60), "curl: (60) not trusted\nMore details here\n");
        assert_eq!((kind, why.as_str()), (ErrorKind::NotConnected, "not trusted (curl exit 60)"));
        for code in [Some(52), Some(28), Some(56), Some(200), None] {
            assert_eq!(reason(code, "").0, ErrorKind::ConnectionAborted, "{code:?}");
        }
    }
}
