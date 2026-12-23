// `run --asks` (decision 0040, SPEC Appendix F): a run's question as a file, and
// the signed answer that releases it. Real runs, real keys, and answers written
// the way a person on another machine would: from the ask file alone.
use rust_engine::contract::sha256;
use rust_engine::json::{self, Value};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

/// A folder with keys for ann and bob, a network and its grants, and `asks/`.
struct Table {
    dir: PathBuf,
}

/// `humans` neurons fed by one source, each `{"id": …, "human": true, …}`.
fn network(humans: &[&str]) -> String {
    let nodes: String = humans.iter().map(|h| format!(r#", {{"id": {h}, "human": true}}"#)).collect();
    let links: Vec<String> = humans
        .iter()
        .map(|h| format!(r#"{{"from": "s", "to": {}}}"#, h.split(',').next().unwrap()))
        .collect();
    format!(
        r#"{{"version": 0, "name": "t", "neurons": [{{"id": "s", "source": true}}{nodes}], "links": [{}]}}"#,
        links.join(", ")
    )
}

impl Table {
    fn new() -> Table {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("neuron-rs-asks-{}-{}", std::process::id(), n));
        std::fs::create_dir_all(dir.join("asks")).expect("temp dir");
        let t = Table { dir };
        for who in ["ann", "bob"] {
            t.keygen(&["-q", "-t", "ed25519", "-N", "", "-C", "", "-f", who]);
        }
        t.write("n.json", &network(&[r#""lead""#]));
        t.write("in.jsonl", "{\"at\":0,\"source\":\"s\",\"payload\":{\"proposal\":\"merge it\"}}\n");
        t.write(
            "grants.json",
            &format!(
                r#"{{"version": 0, "people": [{{"id": "ann", "answers": ["lead"], "keys": ["{}"]}}, {{"id": "bob", "answers": ["lead"], "keys": ["{}"]}}]}}"#,
                t.key("ann"),
                t.key("bob")
            ),
        );
        t
    }
    fn keygen(&self, args: &[&str]) {
        let o = Command::new("ssh-keygen")
            .args(args)
            .current_dir(&self.dir)
            .stdin(Stdio::null())
            .output()
            .expect("ssh-keygen runs");
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    }
    fn key(&self, who: &str) -> String {
        self.read(&format!("{who}.pub")).trim().to_string()
    }
    fn write(&self, name: &str, text: &str) {
        std::fs::write(self.dir.join(name), text).expect("write");
    }
    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.dir.join(name)).unwrap_or_default()
    }
    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_neuron-engine"));
        c.args(["run", "n.json", "--inputs", "in.jsonl"]).args(args).current_dir(&self.dir);
        c
    }
    fn run(&self) -> Run<'_> {
        let file = |n: &str| std::fs::File::create(self.dir.join(n)).expect("a stream's file");
        let child = self
            .command(&["--grants", "grants.json", "--asks", "asks"])
            .stdout(file("out"))
            .stderr(file("err"))
            .spawn()
            .expect("the engine runs");
        Run { t: self, child }
    }
    /// The run is refused before it starts, saying `says`.
    fn refused(&self, args: &[&str], says: &str) {
        let o = self.command(args).output().expect("the engine runs");
        let err = String::from_utf8_lossy(&o.stderr);
        assert!(!o.status.success() && err.contains(says), "wanted '{says}', got: {err}");
        assert!(!err.contains("desk: "), "refused before the desk opens: {err}");
    }
    /// `who`'s answer to an ask file, signed with `key`, as `<id>.<name>.answer.json`.
    fn answer_as(&self, ask: &str, who: &str, key: &str, name: &str, members: &str) {
        let bytes = std::fs::read(self.dir.join("asks").join(ask)).expect("the ask");
        let digest: String = sha256(&bytes).iter().map(|b| format!("{b:02x}")).collect();
        self.write(
            "a.json",
            &format!(r#"{{"v":1,"ask":"sha256:{digest}","by":"{who}",{members},"at":"2020-01-01T00:00:00Z"}}"#),
        );
        let _ = std::fs::remove_file(self.dir.join("a.json.sig"));
        self.keygen(&["-q", "-Y", "sign", "-f", key, "-n", "agent-neuron-approval", "a.json"]);
        let to = format!("{}.{name}.answer.json", ask.trim_end_matches(".ask.json"));
        for (from, to) in [("a.json", to.clone()), ("a.json.sig", format!("{to}.sig"))] {
            std::fs::copy(self.dir.join(from), self.dir.join("asks").join(to)).expect("copy");
        }
    }
    fn answer(&self, ask: &str, who: &str, members: &str) {
        self.answer_as(ask, who, who, who, members);
    }
}

impl Drop for Table {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

struct Run<'a> {
    t: &'a Table,
    child: Child,
}

impl Run<'_> {
    /// The JSON after each stderr line's `tag`, once there are `n` of them.
    fn said(&mut self, tag: &str, n: usize) -> Vec<Value> {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            let err = self.t.read("err");
            let whole = err.rfind('\n').map_or("", |i| &err[..i]);
            let found: Vec<Value> = whole
                .lines()
                .filter_map(|l| l.strip_prefix(tag))
                .map(|j| json::parse(j).expect("JSON after the tag"))
                .collect();
            if found.len() >= n {
                return found;
            }
            assert!(Instant::now() < end, "never {n} of '{tag}': {err}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    /// The file name of the run's `n`th question.
    fn ask(&mut self, n: usize) -> String {
        text(&self.said("desk ask: ", n)[n - 1], "file")
    }
    fn waits(&mut self) {
        assert!(
            matches!(self.child.try_wait(), Ok(None)),
            "the run still waits: {}",
            self.t.read("err")
        );
    }
    /// What the run printed, once it ended well.
    fn ends(&mut self) -> String {
        let end = Instant::now() + Duration::from_secs(20);
        while Instant::now() < end {
            if let Some(status) = self.child.try_wait().expect("the run's status") {
                assert!(status.success(), "{}", self.t.read("err"));
                return self.t.read("out");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("the run never ended: {}", self.t.read("err"));
    }
    /// POST `body` with the token of the address that follows `tag`.
    fn post(&self, tag: &str, body: &str) -> String {
        let err = self.t.read("err");
        let line = err.lines().find(|l| l.starts_with(tag)).expect("the address");
        let rest = line.split("http://127.0.0.1:").nth(1).expect("the address");
        let (port, rest) = rest.split_once("/?token=").expect("the token");
        let token = rest.trim_end_matches(['"', '}']);
        let mut s = TcpStream::connect(("127.0.0.1", port.parse::<u16>().expect("a port"))).expect("the desk");
        write!(
            s,
            "POST /answer HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\nX-Desk-Token: {token}\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .expect("the request");
        let mut out = String::new();
        let _ = s.read_to_string(&mut out);
        out
    }
}

impl Drop for Run<'_> {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn text(v: &Value, key: &str) -> String {
    v.get(key).and_then(|x| x.as_str()).unwrap_or("(none)").to_string()
}

const APPROVE: &str = r#""kind":"approve","why":"checked""#;

#[test]
fn a_signed_answer_releases_the_neuron_and_the_pair_can_be_verified_later() {
    let t = Table::new();
    let mut run = t.run();
    let ask = run.ask(1);
    run.waits();
    t.answer(&ask, "ann", APPROVE);
    assert_eq!(run.ends().trim(), "merge it");
    let taken = &run.said("desk answer: ", 1)[0];
    assert_eq!((text(taken, "by").as_str(), text(taken, "why").as_str()), ("ann", "checked"));
    // The same files, with no run: what an auditor or another network does.
    let id = ask.trim_end_matches(".ask.json");
    let o = Command::new(env!("CARGO_BIN_EXE_neuron-engine"))
        .args(["approval", "verify", &format!("asks/{ask}"), &format!("asks/{id}.ann.answer.json")])
        .args(["--grants", "grants.json"])
        .current_dir(&t.dir)
        .output()
        .expect("the engine runs");
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let v = json::parse(&String::from_utf8_lossy(&o.stdout)).expect("the verdict");
    assert_eq!(text(&v, "ask"), text(taken, "ask"));
}

#[test]
fn an_edit_a_choice_and_a_no_do_what_the_page_does() {
    for (members, out) in [
        (r#""kind":"edit","text":"merge on Monday""#, "merge on Monday"),
        (r#""kind":"choose","option":"b""#, "later"),
        (r#""kind":"no""#, ""),
    ] {
        let t = Table::new();
        t.write(
            "in.jsonl",
            "{\"at\":0,\"source\":\"s\",\"payload\":{\"options\":[{\"id\":\"b\",\"text\":\"later\"}]}}\n",
        );
        let mut run = t.run();
        let ask = run.ask(1);
        t.answer(&ask, "ann", members);
        assert_eq!(run.ends().trim(), out);
    }
}

#[test]
fn no_link_answers_a_question_that_needs_a_signature() {
    let t = Table::new();
    let mut run = t.run();
    let ask = run.ask(1);
    // The owner's address, then ann's own.
    for tag in ["desk: ", "desk person: "] {
        let r = run.post(tag, r#"{"item":"i-1","kind":"approve"}"#);
        assert!(r.starts_with("HTTP/1.1 403") && r.contains("signed answer only"), "{r}");
    }
    let refused = run.said("desk refused: ", 2);
    assert_eq!(text(&refused[0], "why"), "needs a signed answer");
    run.waits();
    t.answer(&ask, "ann", APPROVE);
    assert_eq!(run.ends().trim(), "merge it");
}

#[test]
fn a_bad_answer_is_refused_once_and_a_good_one_under_its_name_is_taken() {
    let t = Table::new();
    let mut run = t.run();
    let ask = run.ask(1);
    t.answer_as(&ask, "ann", "bob", "ann", APPROVE);
    assert!(text(&run.said("desk refused: ", 1)[0], "why").contains("the signature is not 'ann's"));
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(run.said("desk refused: ", 1).len(), 1, "said once, not at every look");
    run.waits();
    t.answer(&ask, "ann", APPROVE);
    assert_eq!(run.ends().trim(), "merge it");
}

#[test]
fn an_answer_waits_for_its_signature() {
    let t = Table::new();
    let mut run = t.run();
    let ask = run.ask(1);
    // Made in another folder, then carried over one file at a time.
    let away = t.dir.join("away");
    std::fs::rename(t.dir.join("asks"), &away).expect("the folder goes away");
    std::fs::create_dir(t.dir.join("asks")).expect("and comes back empty");
    std::fs::copy(away.join(&ask), t.dir.join("asks").join(&ask)).expect("copy");
    let name = format!("{}.ann.answer.json", ask.trim_end_matches(".ask.json"));
    let bytes = std::fs::read(away.join(&ask)).expect("the ask");
    let digest: String = sha256(&bytes).iter().map(|b| format!("{b:02x}")).collect();
    t.write(
        "a.json",
        &format!(r#"{{"v":1,"ask":"sha256:{digest}","by":"ann",{APPROVE},"at":"2020-01-01T00:00:00Z"}}"#),
    );
    t.keygen(&["-q", "-Y", "sign", "-f", "ann", "-n", "agent-neuron-approval", "a.json"]);
    let to = t.dir.join("asks");
    std::fs::copy(t.dir.join("a.json"), to.join(&name)).expect("the answer");
    std::thread::sleep(Duration::from_millis(600));
    run.waits();
    assert!(!t.read("err").contains("desk refused"), "half an answer is not a bad one");
    std::fs::copy(t.dir.join("a.json.sig"), to.join(format!("{name}.sig"))).expect("the signature");
    assert_eq!(run.ends().trim(), "merge it");
}

#[test]
fn an_answer_to_a_replaced_question_is_refused() {
    let t = Table::new();
    t.write(
        "in.jsonl",
        "{\"at\":0,\"source\":\"s\",\"replaces\":\"k\",\"payload\":\"old\"}\n{\"at\":1500,\"source\":\"s\",\"replaces\":\"k\",\"payload\":\"new\"}\n",
    );
    let mut run = t.run();
    let (old, new) = (run.ask(1), run.ask(2));
    t.answer(&old, "ann", APPROVE);
    assert_eq!(text(&run.said("desk refused: ", 1)[0], "why"), "the question is no longer waiting");
    run.waits();
    t.answer(&new, "ann", APPROVE);
    assert_eq!(run.ends().trim(), "new");
}

#[test]
fn two_equal_questions_need_two_answers() {
    let t = Table::new();
    let line = "{\"at\":0,\"source\":\"s\",\"payload\":\"pay 100\"}\n";
    t.write("in.jsonl", &format!("{line}{line}"));
    let mut run = t.run();
    let (first, second) = (run.ask(1), run.ask(2));
    assert_ne!(first, second);
    t.answer(&first, "ann", APPROVE);
    run.said("desk answer: ", 1);
    // The first answer under the second question's name.
    let of = |ask: &str, end: &str| {
        t.dir
            .join("asks")
            .join(format!("{}.ann.answer.json{end}", ask.trim_end_matches(".ask.json")))
    };
    for end in ["", ".sig"] {
        std::fs::copy(of(&first, end), of(&second, end)).expect("copy");
    }
    assert!(text(&run.said("desk refused: ", 1)[0], "why").contains("about another question"));
    run.waits();
    // One question takes one answer: bob's to the first is late.
    t.answer(&first, "bob", APPROVE);
    assert!(text(&run.said("desk refused: ", 2)[1], "why").contains("no longer waiting"));
    t.answer(&second, "ann", APPROVE);
    assert_eq!(run.ends().lines().count(), 2);
}

#[test]
fn an_answer_to_another_runs_equal_question_does_not_fit() {
    let t = Table::new();
    let mut run = t.run();
    let old = run.ask(1);
    t.answer(&old, "ann", APPROVE);
    run.ends();
    let mut run = t.run();
    let new = run.ask(1);
    assert_ne!(old, new, "the same question of another run is another file");
    t.answer_as(&old, "ann", "ann", "ann", APPROVE);
    let of = |ask: &str, end: &str| {
        t.dir
            .join("asks")
            .join(format!("{}.ann.answer.json{end}", ask.trim_end_matches(".ask.json")))
    };
    for end in ["", ".sig"] {
        std::fs::copy(of(&old, end), of(&new, end)).expect("copy");
    }
    assert!(text(&run.said("desk refused: ", 1)[0], "why").contains("about another question"));
    run.waits();
}

/// The folder is not trusted: an ask rewritten there, and answered as rewritten,
/// is not the question the run asked.
#[test]
fn a_question_rewritten_in_the_folder_does_not_pass() {
    let t = Table::new();
    let mut run = t.run();
    let ask = run.ask(1);
    let path = t.dir.join("asks").join(&ask);
    let asked = std::fs::read_to_string(&path).expect("the ask");
    std::fs::write(&path, asked.replace("merge it", "fix a typo")).expect("rewrite");
    t.answer(&ask, "ann", APPROVE);
    assert!(text(&run.said("desk refused: ", 1)[0], "why").contains("about another question"));
    run.waits();
}

#[test]
fn a_question_nobody_signs_stays_on_the_page() {
    let t = Table::new();
    t.write("n.json", &network(&[r#""lead""#, r#""clerk""#]));
    let mut run = t.run();
    let ask = run.ask(1);
    let clerk = run
        .said("desk item: ", 2)
        .into_iter()
        .find(|i| text(i, "neuron") == "clerk")
        .expect("the clerk's item");
    let body = format!(r#"{{"item":"{}","kind":"no"}}"#, text(&clerk, "item"));
    assert!(run.post("desk: ", &body).starts_with("HTTP/1.1 200"));
    t.answer(&ask, "ann", APPROVE);
    assert_eq!(run.ends().trim(), "merge it");
    assert_eq!(run.said("desk ask: ", 1).len(), 1, "only the lead's question is a file");
}

#[test]
fn a_run_that_could_never_take_the_answers_does_not_start() {
    let t = Table::new();
    let both = ["--grants", "grants.json", "--asks", "asks"];
    t.refused(&["--grants", "grants.json"], "there is no --asks folder");
    t.refused(&["--asks", "asks"], "--asks needs --grants");
    t.refused(&["--grants", "grants.json", "--asks", "nowhere"], "is not there");
    let o = t.command(&both).env("PATH", "/nonexistent").output().expect("the engine runs");
    assert!(!o.status.success() && String::from_utf8_lossy(&o.stderr).contains("ssh-keygen does not start"));
    let keyed = t.read("grants.json");
    t.write("grants.json", &keyed.replace(&format!(r#", "keys": ["{}"]"#, t.key("bob")), ""));
    t.refused(&both, "list no key for them");
    t.write("grants.json", r#"{"version": 0, "people": [{"id": "ann", "answers": ["lead"]}]}"#);
    t.refused(&both, "list no key to sign");
}
