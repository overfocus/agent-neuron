// Notices (decision 0051): `run --notify <neuron file>`, with real programs, a
// web address, and notifiers that fail and hang.
#![cfg(unix)]
use rust_engine::json::{self, Value};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

struct Temp(PathBuf);

impl Temp {
    /// A network of a source, a person who is asked, and what follows them.
    fn new() -> Temp {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("neuron-notify-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let t = Temp(std::fs::canonicalize(dir).expect("the temp dir"));
        t.write(
            "net.json",
            r#"{"version":"1.1","name":"release","neurons":[{"id":"s","source":true},
{"id":"lead","description":"May this go out?","human":true,"timeout":20000}],"links":[{"from":"s","to":"lead"}]}"#,
        );
        t.write(
            "in.jsonl",
            r#"{"at":0,"source":"s","payload":{"title":"Notes","proposal":"the secret words"}}"#,
        );
        t.tells("cat >> told; echo >> told; echo thanks", "");
        t
    }
    fn write(&self, name: &str, text: &str) {
        std::fs::write(self.0.join(name), text).expect("write");
    }
    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.0.join(name)).unwrap_or_default()
    }
    /// The notifier is this shell script.
    fn tells(&self, script: &str, more: &str) {
        self.write("tell.sh", script);
        self.write(
            "tell.neuron.json",
            &format!(r#"{{"version":"1.1","run":["/bin/sh","tell.sh"]{more}}}"#),
        );
    }
    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_neuron-engine"));
        c.args(["run", "net.json", "--inputs", "in.jsonl"]).args(args).current_dir(&self.0);
        c
    }
    fn start(&self, args: &[&str]) -> Run<'_> {
        let file = |n: &str| std::fs::File::create(self.0.join(n)).expect("a stream's file");
        let child = self
            .command(args)
            .stdout(file("out"))
            .stderr(file("err"))
            .spawn()
            .expect("the engine runs");
        Run { t: self, child }
    }
    /// The run is refused before it starts, saying `says`.
    fn refused(&self, args: &[&str], says: &str) {
        let o = self.command(args).stdin(Stdio::null()).output().expect("the engine runs");
        let err = String::from_utf8_lossy(&o.stderr);
        assert!(!o.status.success() && err.contains(says), "wanted '{says}', got: {err}");
        assert!(!err.contains("desk: "), "{err}");
    }
    /// The notices the script kept, by line.
    fn told(&self) -> Vec<Value> {
        let text = self.read("told");
        text.lines().filter_map(|l| json::parse(l).ok()).collect()
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Run<'a> {
    t: &'a Temp,
    child: Child,
}

impl Drop for Run<'_> {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn until<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(Instant::now() < end, "never: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

impl Run<'_> {
    /// Approves the first question, at the address that follows `tag`.
    fn approve(&self, tag: &str) {
        let line = until("the address", || {
            let err = self.t.read("err");
            let whole = &err[..err.rfind('\n')?];
            whole.contains("desk item: ").then_some(())?;
            whole.lines().find(|l| l.starts_with(tag)).map(str::to_string)
        });
        let at = line.split("http://").nth(1).expect("a url");
        let (host, token) = at.split_once("/?token=").expect("a token");
        let token = token.split('"').next().unwrap();
        let body = r#"{"item":"i-1","kind":"approve"}"#;
        let mut c = TcpStream::connect(host).expect("the desk");
        write!(
            c,
            "POST /answer HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\nX-Desk-Token: {token}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .expect("the answer");
        let mut said = String::new();
        let _ = c.read_to_string(&mut said);
        assert!(said.starts_with("HTTP/1.1 200"), "{said}");
    }
    fn ends(&mut self) -> i32 {
        until("the end", || self.child.try_wait().expect("a status")).code().unwrap_or(-1)
    }
}

fn text<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or_default()
}

fn whats(told: &[Value]) -> Vec<&str> {
    told.iter().map(|n| text(n, "what")).collect()
}

const NOTIFY: [&str; 2] = ["--notify", "tell.neuron.json"];

#[test]
fn a_program_is_told_what_waits_and_not_what_it_says() {
    let t = Temp::new();
    t.write(
        "grants.json",
        r#"{"version":0,"people":[{"id":"ann","answers":["lead"]},{"id":"bob","roles":["x"],"answers":["lead"]}]}"#,
    );
    let mut run = t.start(&[&NOTIFY[..], &["--grants", "grants.json", "--trace", "with.json"]].concat());
    until("the notice", || (t.told().len() == 1).then_some(()));
    run.approve("desk person: ");
    assert_eq!(run.ends(), 0, "{}", t.read("err"));
    let told = t.told();
    assert_eq!(whats(&told), ["asked", "closed", "ended"], "{}", t.read("err"));
    let asked = &told[0];
    assert_eq!((text(asked, "network"), text(asked, "neuron")), ("release", "lead"));
    assert_eq!((text(asked, "item"), text(asked, "description")), ("i-1", "May this go out?"));
    assert_eq!(json::write(asked.get("to").unwrap()), r#"["ann","bob"]"#);
    assert!(text(asked, "until").ends_with('Z'));
    assert_eq!((text(&told[1], "status"), text(&told[1], "by")), ("answered", "ann"));
    assert_eq!(told[2].get("ok"), Some(&Value::Bool(true)));
    assert!(told
        .iter()
        .all(|n| text(n, "run") == text(asked, "run") && !text(n, "run").is_empty()));
    // Neither the question nor an address that answers it.
    let all = t.read("told");
    for never in ["secret", "Notes", "token", "127.0.0.1"] {
        assert!(!all.contains(never), "{never}: {all}");
    }
    // It replied with a bare word, which is nobody's, and is not in the trace.
    assert!(!t.read("err").contains("notify failed"), "{}", t.read("err"));
    let trace = t.read("with.json");
    assert!(!trace.contains("notify") && !trace.contains("thanks"), "{trace}");
    assert_eq!(t.read("out").trim(), "the secret words");
}

#[test]
fn a_notice_carries_the_question_when_the_run_says_so() {
    let t = Temp::new();
    let mut run = t.start(&["--notify-text", "--notify", "tell.neuron.json"]);
    run.approve("desk: ");
    assert_eq!(run.ends(), 0);
    let told = t.told();
    assert_eq!((text(&told[0], "title"), text(&told[0], "text")), ("Notes", "the secret words"));
    // No grants: nobody is named.
    assert!(!told[0].has("to") && !told[1].has("by"));
}

#[test]
fn a_question_nobody_answers_closes_as_timed_out_and_the_end_is_not_ok() {
    let t = Temp::new();
    t.write("net.json", &t.read("net.json").replace("20000", "300"));
    let mut run = t.start(&NOTIFY);
    run.ends();
    let told = t.told();
    assert_eq!(whats(&told), ["asked", "closed", "ended"]);
    assert_eq!(text(&told[1], "status"), "timed-out");
    assert_eq!(told[2].get("ok"), Some(&Value::Bool(false)));
}

/// A server that keeps the bodies it gets and answers each with `reply`.
fn server(reply: &'static str) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/hook", listener.local_addr().unwrap());
    let got = Arc::new(Mutex::new(Vec::new()));
    let keep = got.clone();
    std::thread::spawn(move || {
        for c in listener.incoming().flatten() {
            let mut c = c;
            let _ = c.set_read_timeout(Some(Duration::from_secs(5)));
            let (mut seen, mut buf) = (Vec::new(), [0u8; 4096]);
            loop {
                let text = String::from_utf8_lossy(&seen).to_string();
                if let Some((head, body)) = text.split_once("\r\n\r\n") {
                    let size = head.to_lowercase();
                    let size = size.split("content-length:").nth(1).and_then(|s| s.lines().next());
                    if body.len() >= size.and_then(|s| s.trim().parse().ok()).unwrap_or(0) {
                        keep.lock().unwrap().push(body.to_string());
                        break;
                    }
                }
                match c.read(&mut buf) {
                    Ok(n) if n > 0 => seen.extend(&buf[..n]),
                    _ => break,
                }
            }
            let _ = c.write_all(reply.as_bytes());
        }
    });
    (url, got)
}

#[test]
fn a_web_address_is_told_and_may_answer_in_words() {
    let t = Temp::new();
    let (url, got) = server("HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
    t.write("tell.neuron.json", &format!(r#"{{"version":"1.1","http":"{url}"}}"#));
    let mut run = t.start(&NOTIFY);
    run.approve("desk: ");
    assert_eq!(run.ends(), 0);
    let told: Vec<Value> = got.lock().unwrap().iter().map(|b| json::parse(b).expect("a notice")).collect();
    assert_eq!(whats(&told), ["asked", "closed", "ended"]);
    assert!(!t.read("err").contains("notify failed"), "{}", t.read("err"));
}

#[test]
fn a_notifier_that_fails_is_tried_again_and_the_run_goes_on() {
    let t = Temp::new();
    t.tells("echo x >> tries; echo no network >&2; exit 7", r#","retry":{"times":2,"wait":10}"#);
    let mut run = t.start(&NOTIFY);
    run.approve("desk: ");
    assert_eq!(run.ends(), 0, "{}", t.read("err"));
    assert_eq!(t.read("out").trim(), "the secret words");
    let err = t.read("err");
    let failed: Vec<&str> = err.lines().filter_map(|l| l.strip_prefix("notify failed: ")).collect();
    assert_eq!(failed.len(), 3, "{err}");
    assert!(
        failed[0].starts_with(r#"{"what":"asked","item":"i-1","why":"#) && failed[0].contains("no network"),
        "{err}"
    );
    assert_eq!(t.read("tries").lines().count(), 9);
    // One that is taken at the second try is no failure, and is told before what came after it.
    t.tells(
        "cat > now; echo x >> $(grep -o 'asked\\|closed\\|ended' now); cat now >> told; echo >> told; [ $(cat asked | wc -l) -ge 2 ]",
        r#","retry":{"times":2,"wait":300}"#,
    );
    let mut run = t.start(&NOTIFY);
    run.approve("desk: ");
    assert_eq!(run.ends(), 0);
    assert_eq!(whats(&t.told()), ["asked", "asked", "closed", "ended"], "{}", t.read("err"));
    assert!(!t.read("err").contains("notify failed"), "{}", t.read("err"));
    // And a server that says no.
    let (url, _) = server("HTTP/1.1 500 No\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    t.write("tell.neuron.json", &format!(r#"{{"version":"1.1","http":"{url}"}}"#));
    let mut run = t.start(&NOTIFY);
    run.approve("desk: ");
    assert_eq!(run.ends(), 0);
    assert_eq!(t.read("err").matches("notify failed: ").count(), 3, "{}", t.read("err"));
}

#[test]
fn a_notifier_that_hangs_holds_up_neither_the_answer_nor_the_machine() {
    let t = Temp::new();
    t.tells("echo $$ > pid; exec sleep 300", "");
    let mut run = t.start(&NOTIFY);
    until("the notifier", || (!t.read("pid").is_empty()).then_some(()));
    let begun = Instant::now();
    run.approve("desk: ");
    until("the answer", || (t.read("out").trim() == "the secret words").then_some(()));
    assert!(begun.elapsed() < Duration::from_secs(5), "{:?}", begun.elapsed());
    assert_eq!(run.ends(), 0);
    assert!(begun.elapsed() < Duration::from_secs(16), "{:?}", begun.elapsed());
    assert!(t.read("err").contains("still busy 10 s later"), "{}", t.read("err"));
    let pid = t.read("pid").trim().to_string();
    until("the sleep is gone", || {
        let alive = Command::new("/bin/kill").args(["-0", &pid]).output().expect("kill");
        (!alive.status.success()).then_some(())
    });
}

#[test]
fn a_file_that_cannot_tell_refuses_the_run() {
    let t = Temp::new();
    let file = |text: &str| t.write("tell.neuron.json", text);
    t.refused(&["--notify", "nowhere.json"], "nowhere.json");
    file(r#"{"version":"1.1","human":true}"#);
    t.refused(&NOTIFY, "a notifier is a run or an http neuron");
    file(r#"{"version":"1.1","serve":["cat"]}"#);
    t.refused(&NOTIFY, "a notifier is a run or an http neuron");
    file(r#"{"version":"1.1","run":["cat"],"each":true}"#);
    t.refused(&NOTIFY, "no `each`");
    file(r#"{"version":"1.1","run":["cat"],"cost":{"cents":1}}"#);
    t.refused(&NOTIFY, "cost");
    t.refused(&["--notify-text"], "usage:");
}

#[test]
fn a_confined_run_holds_its_notifier_too() {
    if Command::new("/bin/sh")
        .args(["-c", "[ $(uname) = Darwin ]"])
        .status()
        .is_ok_and(|s| !s.success())
    {
        return; // Linux needs a kernel that CI may not have: tests/confine.rs covers the hold itself
    }
    let t = Temp::new();
    t.write("confine.json", r#"{"version":0}"#);
    t.write("told", "");
    let args = [&NOTIFY[..], &["--confine", "confine.json"]].concat();
    for (may, count) in [
        (r#","may":{"read":["tell.sh"]}"#, 0),
        (r#","may":{"read":["tell.sh"],"write":["told"]}"#, 3),
    ] {
        t.tells("cat >> told && echo >> told", may);
        let mut run = t.start(&args);
        run.approve("desk: ");
        assert_eq!(run.ends(), 0, "{}", t.read("err"));
        assert_eq!(t.told().len(), count, "{}", t.read("err"));
        assert_eq!(t.read("err").matches("notify failed: ").count(), 3 - count, "{}", t.read("err"));
    }
}
