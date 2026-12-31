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
        self.run_with(&[])
    }
    /// A run that can be started again.
    fn run_again(&self) -> Run<'_> {
        self.run_with(&["--run-file", "release.run"])
    }
    fn run_with(&self, more: &[&str]) -> Run<'_> {
        let file = |n: &str| std::fs::File::create(self.dir.join(n)).expect("a stream's file");
        let child = self
            .command(&["--grants", "grants.json", "--asks", "asks"])
            .args(more)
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
        request(line, "POST /answer", body)
    }
}

/// One request to the desk whose address is in `line`.
fn request(line: &str, what: &str, body: &str) -> String {
    {
        let rest = line.split("http://127.0.0.1:").nth(1).expect("the address");
        let (port, rest) = rest.split_once("/?token=").expect("the token");
        let token = rest.trim_end_matches(['"', '}']);
        let mut s = TcpStream::connect(("127.0.0.1", port.parse::<u16>().expect("a port"))).expect("the desk");
        write!(
            s,
            "{what} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\nX-Desk-Token: {token}\r\nContent-Length: {}\r\n\r\n{body}",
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

#[test]
fn a_person_on_a_team_signs_too_but_not_with_a_run_file() {
    let t = Table::new();
    t.write("legal.neuron.json", r#"{"version":"1.1","human":true}"#);
    t.write(
        "helpers.json",
        r#"{"version":"1.1","helpers":{"legal":{"neuron":"legal.neuron.json"}}}"#,
    );
    t.write(
        "n.json",
        r#"{"version":"1.1","neurons":[{"id":"s","source":true},{"id":"team","network":{"helpers":"helpers.json","most":1}}],
"links":[{"from":"s","to":"team"}]}"#,
    );
    let plan = r#"{"neurons":[{"id":"x","helper":"legal"}],"links":[],"entry":"x","exit":"x"}"#;
    let input = r#"{"proposal":"sign it"}"#;
    t.write(
        "in.jsonl",
        &format!(r#"{{"at":0,"source":"s","payload":{{"network":{plan},"input":{input}}}}}"#),
    );
    t.write("grants.json", &t.read("grants.json").replace("\"lead\"", "\"team/legal\""));
    let both = ["--grants", "grants.json", "--asks", "asks"];
    t.refused(
        &[&both[..], &["--run-file", "f"]].concat(),
        "'team/legal' takes signed answers only and is inside",
    );
    assert!(!t.dir.join("f").exists(), "a refused run leaves no run file");
    let mut run = t.run();
    let ask = run.ask(1);
    assert_eq!(text(&run.said("desk ask: ", 1)[0], "neuron"), "team/legal");
    assert!(run.post("desk: ", r#"{"item":"i-1","kind":"approve"}"#).starts_with("HTTP/1.1 403"));
    t.answer(&ask, "bob", APPROVE);
    assert_eq!(run.ends().trim(), "sign it");
}

#[test]
fn a_signed_yes_to_a_plan_starts_that_plan_once() {
    let t = Table::new();
    t.write("up.sh", "cat >> did; echo '\"done\"'");
    t.write("up.neuron.json", r#"{"version":"1.1","run":["/bin/sh","up.sh"],"effect":true}"#);
    t.write("helpers.json", r#"{"version":"1.1","helpers":{"up":{"neuron":"up.neuron.json"}}}"#);
    let net = r#"{"version":"1.1","neurons":[{"id":"s","source":true},{"id":"lead","human":true},
{"id":"team","network":{"helpers":"helpers.json","most":1},"effect":true}],
"links":[{"from":"s","to":"lead"},{"from":"lead","to":"team"}]}"#;
    t.write("n.json", net);
    let plan = r#"{"neurons":[{"id":"x","helper":"up"}],"links":[],"entry":"x","exit":"x"}"#;
    t.write(
        "in.jsonl",
        &format!(r#"{{"at":0,"source":"s","payload":{{"network":{plan},"input":"ship"}}}}"#),
    );
    let mut run = t.run_again();
    let ask = run.ask(1);
    t.answer(&ask, "ann", APPROVE);
    assert_eq!(run.ends().trim(), "done");
    assert_eq!(t.read("did").trim(), "\"ship\"");
    // Its yes is used up: the run started again asks anew.
    let mut run = t.run_again();
    assert_ne!(run.ask(1), ask);
    run.waits();
    assert_eq!(t.read("did").trim(), "\"ship\"");
    run.dies();
}

// -- A restart (step 3) -------------------------------------------------------

impl Run<'_> {
    /// The engine dies, with no chance to say anything.
    fn dies(mut self) {
        self.child.kill().expect("kill");
        self.child.wait().expect("it is gone");
    }
}

#[test]
fn a_restarted_run_takes_the_answer_that_came_while_it_was_down() {
    let t = Table::new();
    let mut run = t.run_again();
    let ask = run.ask(1);
    run.dies();
    t.answer(&ask, "ann", APPROVE);
    let mut run = t.run_again();
    assert_eq!(run.ask(1), ask, "the same question, not a new one");
    assert_eq!(run.ends().trim(), "merge it");
}

/// `s → review → lead → publish`, where the review words its reply differently each time, as a model would.
fn reviewed(t: &Table, kept: bool) {
    let keep = concat!(env!("CARGO_MANIFEST_DIR"), "/../examples/approval/keep.mjs");
    let front = if kept {
        format!(r#""node", "{keep}", "kept", "--", "#)
    } else {
        String::new()
    };
    t.write(
        "n.json",
        &format!(
            r#"{{"version": 0, "name": "t", "neurons": [{{"id": "s", "source": true}}, {{"id": "review", "run": [{front}"sh", "-c", "echo x >> reviews; echo '{{\"proposal\":\"merge it, says '$$'\"}}'"]}}, {{"id": "lead", "human": true}}, {{"id": "publish", "run": ["sh", "-c", "cat >> published; echo 1"], "effect": true}}], "links": [{{"from": "s", "to": "review"}}, {{"from": "review", "to": "lead"}}, {{"from": "lead", "to": "publish"}}]}}"#
        ),
    );
}

#[test]
fn an_answer_fits_after_a_restart_when_the_reply_before_it_was_kept() {
    let t = Table::new();
    reviewed(&t, true);
    let mut run = t.run_again();
    let ask = run.ask(1);
    run.dies();
    t.answer(&ask, "ann", APPROVE);
    let mut run = t.run_again();
    assert_eq!(run.ask(1), ask, "the same question");
    run.ends();
    assert_eq!(t.read("reviews").lines().count(), 1, "reviewed once");
    assert!(t.read("published").contains("merge it, says"));
}

#[test]
fn without_it_another_wording_is_another_question() {
    let t = Table::new();
    reviewed(&t, false);
    let mut run = t.run_again();
    let ask = run.ask(1);
    run.dies();
    t.answer(&ask, "ann", APPROVE);
    let mut run = t.run_again();
    assert_ne!(run.ask(1), ask);
    std::thread::sleep(Duration::from_millis(700));
    run.waits();
    assert_eq!((t.read("reviews").lines().count(), t.read("published").as_str()), (2, ""));
}

#[test]
fn only_a_reply_that_ended_well_is_kept_and_only_for_its_own_input() {
    let t = Table::new();
    let keep = |input: &str, script: &str| {
        let mut c = Command::new("node")
            .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/../examples/approval/keep.mjs"))
            .args(["kept", "--", "sh", "-c", script])
            .current_dir(&t.dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("node runs");
        c.stdin.take().expect("stdin").write_all(input.as_bytes()).expect("the input");
        let o = c.wait_with_output().expect("it ends");
        (o.status.code(), String::from_utf8_lossy(&o.stdout).to_string())
    };
    let fails = "echo x >> ran; echo half; exit 3";
    for n in 1..=2 {
        assert_eq!(keep("a", fails), (Some(3), "half\n".into()));
        assert_eq!(t.read("ran").lines().count(), n, "a failure is tried again");
    }
    let counts = "echo x >> calls; cat; wc -l < calls | tr -d ' '";
    assert_eq!(keep("a", counts), (Some(0), "a1\n".into()));
    assert_eq!(keep("a", counts), (Some(0), "a1\n".into()), "kept");
    assert_eq!(keep("b", counts), (Some(0), "b2\n".into()), "another input");
}

#[test]
fn an_answer_used_before_the_crash_is_not_used_again() {
    let t = Table::new();
    // What follows the approval takes a while, and the engine dies in it.
    t.write(
        "n.json",
        r#"{"version": 0, "name": "t", "neurons": [{"id": "s", "source": true}, {"id": "lead", "human": true}, {"id": "pay", "run": ["sh", "-c", "echo x >> paid; sleep 2; echo 1"], "effect": true}], "links": [{"from": "s", "to": "lead"}, {"from": "lead", "to": "pay"}]}"#,
    );
    let mut run = t.run_again();
    let ask = run.ask(1);
    t.answer(&ask, "ann", APPROVE);
    let end = Instant::now() + Duration::from_secs(20);
    while t.read("paid").is_empty() {
        assert!(Instant::now() < end, "never paid");
        std::thread::sleep(Duration::from_millis(20));
    }
    run.dies();
    // The folder is as it was before the crash, as whoever can write to it could make it.
    let _ = std::fs::remove_file(t.dir.join("asks").join(ask.replace(".ask.", ".status.")));
    let mut run = t.run_again();
    let again = run.ask(1);
    assert_ne!(again, ask);
    std::thread::sleep(Duration::from_millis(700));
    run.waits();
    assert_eq!(t.read("paid").lines().count(), 1, "paid once on one approval");
    // The approver is told why it is asked again, and a new answer does it.
    let page = Page::open(&t, "ann", "ann");
    let items = page.items("the question again", |i| {
        i.iter()
            .any(|i| text(i, "status") == "waiting" && text(i, "news").contains("before the run was started again"))
    });
    let item = items.iter().find(|i| text(i, "news").contains("started again")).expect("it");
    page.answer(&format!(
        r#"{{"item":"{}","kind":"approve"}}"#,
        text(item, "item").replace("(none)", &text(item, "id"))
    ));
    run.ends();
    assert_eq!(t.read("paid").lines().count(), 2);
}

/// `s → lead → owner → publish`: ann is the lead and bob the owner.
fn chain(t: &Table, publish: &str) {
    t.write(
        "n.json",
        &format!(
            r#"{{"version": 0, "name": "t", "neurons": [{{"id": "s", "source": true}}, {{"id": "lead", "human": true}}, {{"id": "owner", "human": true}}, {{"id": "publish", "run": ["sh", "-c", "{publish}"], "effect": true}}], "links": [{{"from": "s", "to": "lead"}}, {{"from": "lead", "to": "owner"}}, {{"from": "owner", "to": "publish"}}]}}"#
        ),
    );
    chain_grants(t, "ann");
}

fn chain_grants(t: &Table, leads_key: &str) {
    t.write(
        "grants.json",
        &format!(
            r#"{{"version": 0, "people": [{{"id": "ann", "answers": ["lead"], "keys": ["{}"]}}, {{"id": "bob", "answers": ["owner"], "keys": ["{}"]}}]}}"#,
            t.key(leads_key),
            t.key("bob")
        ),
    );
}

#[test]
fn an_approval_that_led_only_to_the_next_question_is_taken_again() {
    let t = Table::new();
    chain(&t, "echo x >> published; echo 1");
    let mut run = t.run_again();
    let lead = run.ask(1);
    t.answer(&lead, "ann", r#""kind":"edit","text":"merge on Monday""#);
    let owner = run.ask(2);
    run.dies();
    // The run has the answer itself: the folder may lose it.
    std::fs::remove_file(t.dir.join("asks").join(lead.replace(".ask.", ".ann.answer."))).expect("the answer");
    t.answer(&owner, "bob", APPROVE);
    let mut run = t.run_again();
    assert_eq!((run.ask(1), run.ask(2)), (lead, owner), "the same two questions");
    run.ends();
    assert_eq!(t.read("published").lines().count(), 1);
}

#[test]
fn an_effect_uses_up_every_approval_that_led_to_it() {
    let t = Table::new();
    chain(&t, "echo x >> published; sleep 2; echo 1");
    let mut run = t.run_again();
    let (lead, owner) = {
        let lead = run.ask(1);
        t.answer(&lead, "ann", APPROVE);
        let owner = run.ask(2);
        t.answer(&owner, "bob", APPROVE);
        (lead, owner)
    };
    let end = Instant::now() + Duration::from_secs(20);
    while t.read("published").is_empty() {
        assert!(Instant::now() < end, "never published");
        std::thread::sleep(Duration::from_millis(20));
    }
    run.dies();
    let mut run = t.run_again();
    let again = run.ask(1);
    assert!(again != lead && again != owner, "the lead is asked anew");
    std::thread::sleep(Duration::from_millis(700));
    run.waits();
    t.answer(&again, "ann", APPROVE);
    assert_ne!(run.ask(2), owner, "and so is the owner");
    std::thread::sleep(Duration::from_millis(700));
    run.waits();
    assert_eq!(t.read("published").lines().count(), 1, "published once on two approvals");
}

#[test]
fn a_kept_answer_stays_in_time_but_not_when_its_key_is_gone() {
    for key_gone in [false, true] {
        let t = Table::new();
        chain(&t, "echo x >> published; echo 1");
        let n = t.read("n.json").replace(r#""id": "lead""#, r#""id": "lead", "timeout": 2500"#);
        t.write("n.json", &n);
        let mut run = t.run_again();
        let lead = run.ask(1);
        // `answer` signs with the clock of 2020, long before it expires.
        t.answer(&lead, "ann", APPROVE);
        let owner = run.ask(2);
        run.dies();
        if key_gone {
            t.keygen(&["-q", "-t", "ed25519", "-N", "", "-C", "", "-f", "new"]);
            chain_grants(&t, "new");
        }
        std::thread::sleep(Duration::from_millis(2600));
        let mut run = t.run_again();
        if key_gone {
            assert_ne!(run.ask(1), lead, "asked anew");
        } else {
            assert_eq!((run.ask(1), run.ask(2)), (lead, owner));
        }
        run.waits();
        assert!(t.read("published").is_empty());
    }
}

#[test]
fn a_final_answer_leaves_the_run_once() {
    let t = Table::new();
    let mut run = t.run_again();
    let ask = run.ask(1);
    t.answer(&ask, "ann", APPROVE);
    assert_eq!(run.ends().trim(), "merge it");
    drop(run);
    let mut run = t.run_again();
    assert_ne!(run.ask(1), ask, "whatever reads the output has had it");
    std::thread::sleep(Duration::from_millis(700));
    run.waits();
}

#[test]
fn a_run_file_written_before_answers_were_kept_is_read() {
    let t = Table::new();
    chain(&t, "echo x >> published; echo 1");
    let mut run = t.run_again();
    let lead = run.ask(1);
    t.answer(&lead, "ann", APPROVE);
    run.ask(2);
    run.dies();
    let rows = t.read("release.run");
    let old: String = rows
        .lines()
        .map(|l| match l.contains(r#""k":"taken""#) {
            true => format!("{{\"k\":\"used\",\"id\":\"{}\"}}\n", lead.trim_end_matches(".ask.json")),
            false => format!("{l}\n"),
        })
        .collect();
    assert_ne!(old, rows);
    t.write("release.run", &old);
    let mut run = t.run_again();
    assert_ne!(run.ask(1), lead, "used is used, as it was");
    run.waits();
}

#[test]
fn a_run_file_needs_what_follows_an_approval_to_be_an_effect() {
    let t = Table::new();
    chain(&t, "echo 1");
    let unmarked = t.read("n.json").replace(r#", "effect": true"#, "");
    t.write("n.json", &unmarked);
    let signed = ["--grants", "grants.json", "--asks", "asks"];
    let kept = [&signed[..], &["--run-file", "release.run"]].concat();
    t.refused(&kept, "can lead to 'publish', which is not marked as an effect");
    assert!(!t.dir.join("release.run").exists(), "nothing was begun");
    // Without a run file nothing is ever taken again, and it runs as before.
    let mut run = t.run();
    run.ask(1);
    run.waits();
    drop(run);
    // What only follows an effect is fine.
    let after = unmarked
        .replace(r#"["sh", "-c", "echo 1"]"#, r#"["sh", "-c", "echo 1"], "effect": true"#)
        .replace(
            r#"], "links": ["#,
            r#", {"id": "tell", "run": ["cat"]}], "links": [{"from": "publish", "to": "tell"}, "#,
        );
    t.write("n.json", &after);
    let mut run = t.run_again();
    run.ask(1);
    run.waits();
}

#[test]
fn a_restart_does_not_give_a_question_more_time() {
    let t = Table::new();
    t.write("n.json", &network(&[r#""lead", "timeout": 3000"#]));
    let mut run = t.run_again();
    let ask = run.ask(1);
    run.dies();
    std::thread::sleep(Duration::from_millis(1500));
    let mut run = t.run_again();
    assert_eq!(run.ask(1), ask);
    let left = run.said("desk item: ", 1)[0]
        .get("timeout")
        .and_then(|n| n.as_i64())
        .expect("its timeout");
    assert!((1..1600).contains(&left), "{left} ms of 3000 are left");
    run.dies();
    // Down until it expired: an answer then is too late, and it is asked anew.
    t.answer(&ask, "ann", APPROVE);
    std::thread::sleep(Duration::from_millis(1700));
    let mut run = t.run_again();
    assert_ne!(run.ask(1), ask);
    run.waits();
}

#[test]
fn a_replaced_question_stays_closed_after_a_restart() {
    let t = Table::new();
    t.write(
        "in.jsonl",
        "{\"at\":0,\"source\":\"s\",\"replaces\":\"k\",\"payload\":\"old\"}\n{\"at\":800,\"source\":\"s\",\"replaces\":\"k\",\"payload\":\"new\"}\n",
    );
    let mut run = t.run_again();
    let (old, _) = (run.ask(1), run.ask(2));
    let end = Instant::now() + Duration::from_secs(20);
    while !t.read("release.run").contains(r#""closed""#) {
        assert!(Instant::now() < end, "never closed");
        std::thread::sleep(Duration::from_millis(20));
    }
    run.dies();
    t.answer(&old, "ann", APPROVE);
    let mut run = t.run_again();
    assert_ne!(run.ask(1), old, "asked anew, for as long as it is not replaced");
    run.ask(2);
    run.waits();
    assert!(!t.read("err").contains("desk answer"));
}

#[test]
fn a_run_file_that_is_not_safe_to_use_is_refused() {
    let t = Table::new();
    let with = |f| ["--grants", "grants.json", "--asks", "asks", "--run-file", f];
    t.refused(&with("asks/release.run"), "keep it elsewhere");
    t.refused(&["--run-file", "release.run"], "there is no --asks folder");
    let mut run = t.run_again();
    let ask = run.ask(1);
    t.refused(&with("release.run"), "another engine is running it");
    run.dies();
    // A line the engine died in is dropped; a damaged one before it is not.
    let good = t.read("release.run");
    t.write("release.run", &format!("{good}{{\"k\":\"used\",\"id"));
    let mut run = t.run_again();
    assert_eq!(run.ask(1), ask);
    run.dies();
    t.write("release.run", &good.replace(r#""k":"ask""#, r#""k":"task""#));
    t.refused(&with("release.run"), "line 2: a line this engine does not know");
}

// -- The approver's page (step 4) ---------------------------------------------

/// `neuron-engine desk` for one person, on the run's folder.
struct Page {
    child: Child,
    line: String,
}

impl Page {
    fn open(t: &Table, who: &str, key: &str) -> Page {
        Page::open_with(t, who, key, &[])
    }
    fn open_with(t: &Table, who: &str, key: &str, more: &[&str]) -> Page {
        let log = format!("{who}-{}.log", COUNTER.fetch_add(1, Ordering::SeqCst));
        let child = Command::new(env!("CARGO_BIN_EXE_neuron-engine"))
            .args(["desk", "--asks", "asks", "--as", who, "--key", key])
            .args(more)
            .current_dir(&t.dir)
            .stdin(Stdio::null())
            .stderr(std::fs::File::create(t.dir.join(&log)).expect("its log"))
            .spawn()
            .expect("the desk runs");
        let mut page = Page {
            child,
            line: String::new(),
        };
        let end = Instant::now() + Duration::from_secs(20);
        while page.line.is_empty() {
            assert!(Instant::now() < end, "the desk never said its address");
            let text = t.read(&log);
            page.line = text
                .lines()
                .find(|l| l.starts_with("desk: http") && text.ends_with('\n'))
                .unwrap_or("")
                .to_string();
            std::thread::sleep(Duration::from_millis(20));
        }
        page
    }
    fn state(&self) -> Value {
        let r = request(&self.line, "GET /state", "");
        json::parse(r.split_once("\r\n\r\n").expect("a body").1).expect("the state")
    }
    /// The items, once `ready` holds for them.
    fn items(&self, what: &str, ready: impl Fn(&[Value]) -> bool) -> Vec<Value> {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            let items = self.state().get("items").and_then(|i| i.as_arr()).expect("items").to_vec();
            if ready(&items) {
                return items;
            }
            let now: Vec<String> = items.iter().map(json::write).collect();
            assert!(Instant::now() < end, "never {what}: {now:?}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    /// The one item, once its news holds `line`.
    fn hears(&self, line: &str) -> Value {
        self.items(line, |i| i.len() == 1 && text(&i[0], "news").contains(line)).remove(0)
    }
    fn answer(&self, body: &str) {
        let r = request(&self.line, "POST /answer", body);
        assert!(r.starts_with("HTTP/1.1 200"), "{r}");
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

const YES: &str = r#"{"item":"i-1","kind":"approve","why":"looked at it"}"#;

#[test]
fn an_answer_given_on_the_approvers_page_releases_the_run() {
    let t = Table::new();
    let mut run = t.run();
    run.ask(1);
    let page = Page::open(&t, "ann", "ann");
    let item = page.items("the question", |i| i.len() == 1).remove(0);
    assert_eq!(
        (text(&item, "status").as_str(), text(&item, "neuron").as_str()),
        ("waiting", "lead")
    );
    assert_eq!(item.get("yours").and_then(|y| y.as_bool()), Some(true));
    // What is signed is on the page, whole.
    assert_eq!(text(&item, "signing"), t.read(&format!("asks/{}", run.ask(1))));
    page.answer(YES);
    assert_eq!(run.ends().trim(), "merge it");
    let taken = &run.said("desk answer: ", 1)[0];
    assert_eq!((text(taken, "by").as_str(), text(taken, "why").as_str()), ("ann", "looked at it"));
    let item = page.hears("the run took ann's answer");
    assert_eq!(text(&item, "status"), "answered");
}

#[test]
fn each_kind_of_answer_from_the_page_is_one_the_run_takes() {
    for (body, out) in [
        (r#"{"item":"i-1","kind":"edit","text":"merge on Monday"}"#, "merge on Monday"),
        (r#"{"item":"i-1","kind":"choose","option":"b"}"#, "later"),
        (r#"{"item":"i-1","kind":"no"}"#, ""),
    ] {
        let t = Table::new();
        t.write(
            "in.jsonl",
            "{\"at\":0,\"source\":\"s\",\"payload\":{\"options\":[{\"id\":\"b\",\"text\":\"later\"}]}}\n",
        );
        let mut run = t.run();
        let page = Page::open(&t, "ann", "ann");
        page.items("the question", |i| i.len() == 1);
        page.answer(body);
        assert_eq!(run.ends().trim(), out);
    }
}

#[test]
fn a_refused_answer_comes_back_to_its_approver_to_be_given_again() {
    let t = Table::new();
    let mut run = t.run();
    // ann's page with a key the grants do not list for her.
    let wrong = Page::open(&t, "ann", "bob");
    wrong.items("the question", |i| i.len() == 1);
    wrong.answer(YES);
    let item = wrong.hears("the run refused your answer: the signature is not 'ann's");
    assert_eq!(text(&item, "status"), "waiting");
    drop(wrong);
    run.waits();
    // Her own key, over the refused answer: its old refusal is not this one's.
    let page = Page::open(&t, "ann", "ann");
    page.items("the question again", |i| i.len() == 1 && text(&i[0], "status") == "waiting");
    page.answer(YES);
    assert_eq!(run.ends().trim(), "merge it");
    page.hears("the run took ann's answer");
}

#[test]
fn a_page_shows_only_its_persons_questions_and_says_when_they_close() {
    let t = Table::new();
    t.write("n.json", &network(&[r#""lead""#, r#""clerk""#]));
    let grants = t.read("grants.json");
    // bob answers the clerk's questions, and not the lead's.
    let (ann, bob) = grants.split_once(r#"{"id": "bob""#).expect("bob");
    t.write("grants.json", &format!(r#"{ann}{{"id": "bob"{}"#, bob.replace("lead", "clerk")));
    t.write(
        "in.jsonl",
        "{\"at\":0,\"source\":\"s\",\"replaces\":\"k\",\"payload\":\"old\"}\n{\"at\":4000,\"source\":\"s\",\"replaces\":\"k\",\"payload\":\"new\"}\n",
    );
    let mut run = t.run();
    let page = Page::open(&t, "bob", "bob");
    let first = page.items("bob's question", |i| !i.is_empty());
    assert!(first.iter().all(|i| text(i, "neuron") == "clerk"), "only bob's");
    let items = page.items("the new question", |i| i.len() == 2);
    assert!(items.iter().all(|i| text(i, "neuron") == "clerk"));
    page.items("the old one withdrawn", |i| {
        text(&i[0], "status") == "withdrawn" && text(&i[0], "news").contains("no longer asks") && text(&i[1], "status") == "waiting"
    });
    run.waits();
}

#[test]
fn a_question_expired_by_this_clock_is_shown_and_says_so() {
    let t = Table::new();
    let mut run = t.run_again();
    let ask = run.ask(1);
    run.dies(); // so that nothing closes it
    let file = format!("asks/{ask}");
    let open = json::parse(&t.read(&file)).expect("the ask");
    let expires = text(&open, "expires").to_string();
    t.write(&file, &t.read(&file).replace(&expires, "2026-01-02T03:04:05Z"));
    let page = Page::open(&t, "ann", "ann");
    let item = page.hears("This computer's clock says 20");
    assert_eq!(text(&item, "status"), "timed-out");
    assert!(text(&item, "news").contains("expired at 2026-01-02T03:04:05Z"));
    let r = request(&page.line, "POST /answer", YES);
    assert!(!r.starts_with("HTTP/1.1 200"), "{r}");
    // Once the run itself has closed it, that is what the page says.
    t.write(
        &format!("asks/{}", ask.replace(".ask.", ".status.")),
        r#"{"v":1,"status":"withdrawn","refused":[]}"#,
    );
    page.hears("the run no longer asks this");
}

#[test]
fn a_page_that_could_not_answer_does_not_open() {
    let t = Table::new();
    let whole = ["--asks", "asks", "--as", "ann", "--key", "ann"];
    for (args, says) in [
        (vec!["--asks", "nowhere", "--as", "ann", "--key", "ann"], "is not there"),
        (vec!["--asks", "asks", "--as", "Ann B", "--key", "ann"], "is not a person's id"),
        (vec!["--asks", "asks", "--as", "ann", "--key", "none"], "the key none is not there"),
        (vec!["--asks", "asks", "--as", "ann", "--as", "bob"], "usage"),
        ([&whole[..], &["--notify-text"]].concat(), "usage"),
        ([&whole[..], &["--notify"]].concat(), "usage"),
        ([&whole[..], &["--notify", "none.json"]].concat(), "the notifier none.json"),
    ] {
        let o = Command::new(env!("CARGO_BIN_EXE_neuron-engine"))
            .arg("desk")
            .args(args)
            .current_dir(&t.dir)
            .output()
            .expect("the engine runs");
        let err = String::from_utf8_lossy(&o.stderr);
        assert!(o.status.code() == Some(2) && err.contains(says), "wanted '{says}', got: {err}");
    }
}

// -- Notices on the approver's machine (decision 0051, step 4) ----------------

impl Table {
    /// A notifier that keeps each notice, a line each.
    fn tells(&self) {
        self.write("tell.sh", "cat >> told; echo >> told");
        self.write("tell.neuron.json", r#"{"version":"1.1","run":["/bin/sh","tell.sh"]}"#);
    }
    /// The notices, once there are `n`; and no more than that.
    fn told(&self, n: usize) -> Vec<Value> {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            let told: Vec<Value> = self.read("told").lines().filter_map(|l| json::parse(l).ok()).collect();
            if told.len() >= n {
                assert_eq!(told.len(), n, "{}", self.read("told"));
                return told;
            }
            assert!(Instant::now() < end, "never {n} notices: {}", self.read("told"));
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

const NOTIFY: [&str; 2] = ["--notify", "tell.neuron.json"];

#[test]
fn an_approver_is_told_on_their_own_machine() {
    let t = Table::new();
    t.tells();
    let mut run = t.run();
    let ask = run.ask(1);
    let page = Page::open_with(&t, "ann", "ann", &NOTIFY);
    let open = json::parse(&t.read(&format!("asks/{ask}"))).expect("the ask");
    let first = t.told(1).remove(0);
    for (key, is) in [
        ("what", "asked"),
        ("item", ask.trim_end_matches(".ask.json")),
        ("neuron", "lead"),
        ("run", &text(&open, "run")),
        ("until", &text(&open, "expires")),
    ] {
        assert_eq!(text(&first, key), is, "{key}");
    }
    assert_eq!(first.get("to").map(json::write).as_deref(), Some(r#"["ann","bob"]"#));
    let said = t.read("told");
    assert!(
        !said.contains("merge it") && !said.contains("token") && !said.contains("network"),
        "{said}"
    );
    page.answer(YES);
    run.ends();
    page.hears("the run took ann's answer");
    let last = t.told(2).remove(1);
    assert_eq!(
        (text(&last, "what"), text(&last, "status"), text(&last, "by")),
        ("closed".into(), "answered".into(), "ann".into())
    );
    drop(page);
    // Opened again, the page tells nothing of what is over.
    let _page = Page::open_with(&t, "ann", "ann", &NOTIFY);
    std::thread::sleep(Duration::from_millis(1200));
    t.told(2);
}

#[test]
fn an_approver_is_told_again_when_the_run_refuses_and_when_another_answers() {
    let t = Table::new();
    t.tells();
    let mut run = t.run();
    let ask = run.ask(1);
    // ann's page with a key the grants do not list for her.
    let page = Page::open_with(&t, "ann", "bob", &["--notify", "tell.neuron.json", "--notify-text"]);
    assert_eq!(text(&t.told(1)[0], "text"), "merge it");
    page.answer(YES);
    page.hears("the run refused your answer");
    let whats = |told: &[Value]| told.iter().map(|n| text(n, "what")).collect::<Vec<_>>();
    assert_eq!(whats(&t.told(3)), ["asked", "closed", "asked"]);
    t.answer(&ask, "bob", r#""kind":"approve""#);
    run.ends();
    let last = t.told(4).remove(3);
    assert_eq!((text(&last, "what"), text(&last, "by")), ("closed".into(), "bob".into()));
}
