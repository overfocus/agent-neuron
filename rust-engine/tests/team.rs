// A team made during a run (SPEC 2.12, decision 0049), with real programs: the
// plan comes from a lead that is a neuron of its own. The fixtures under
// `team/` pin the rules; these pin what only a real host shows.
#![cfg(unix)]
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

struct Temp(PathBuf);

impl Temp {
    fn new() -> Temp {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("neuron-team-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        Temp(dir)
    }
    fn write(&self, name: &str, text: &str) {
        std::fs::write(self.0.join(name), text).expect("write");
    }
    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.0.join(name)).unwrap_or_default()
    }
    /// A helper that is a shell script in a file beside its neuron file.
    fn helper(&self, name: &str, script: &str, more: &str) {
        self.write(&format!("{name}.sh"), script);
        self.write(
            &format!("{name}.neuron.json"),
            &format!(r#"{{"version":"1.1","run":["/bin/sh","{name}.sh"]{more}}}"#),
        );
    }
    /// The list, and a network of a source, a lead that prints `plan.json`
    /// after `first`, and the team.
    fn network(&self, helpers: &[&str], first: &str, opts: &str) {
        let list: Vec<String> = helpers.iter().map(|h| format!(r#""{h}":{{"neuron":"{h}.neuron.json"}}"#)).collect();
        self.write("helpers.json", &format!(r#"{{"version":"1.1","helpers":{{{}}}}}"#, list.join(",")));
        self.write("lead.sh", &format!("{first}\ncat plan.json"));
        self.write(
            "net.json",
            &format!(
                r#"{{"version":"1.1","neurons":[{{"id":"ask","source":true}},
{{"id":"lead","run":["/bin/sh","lead.sh"],"may":{{"read":["lead.sh","plan.json"]}}}},
{{"id":"team","network":{{"helpers":"helpers.json","most":3}}{opts}}}],
"links":[{{"from":"ask","to":"lead"}},{{"from":"lead","to":"team"}}]}}"#
            ),
        );
        self.write("inputs.jsonl", "{\"at\":0,\"source\":\"ask\",\"payload\":\"go\"}\n");
    }
    fn plan(&self, neurons: &str, links: &str, entry: &str, exit: &str) {
        self.write(
            "plan.json",
            &format!(r#"{{"network":{{"neurons":[{neurons}],"links":[{links}],"entry":"{entry}","exit":"{exit}"}},"input":"start"}}"#),
        );
    }
    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_neuron-engine"))
            .args(["run", "net.json", "--inputs", "inputs.jsonl", "--trace", "trace.json"])
            .args(args)
            .current_dir(&self.0)
            .output()
            .expect("the engine runs")
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}
fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).to_string()
}

const ADD: &str = "read x; x=${x#\\\"}; x=${x%\\\"}; echo \"\\\"$x $NAME\\\"\"";

#[test]
fn a_lead_makes_a_team_and_the_list_is_read_once() {
    let t = Temp::new();
    t.helper("one", &ADD.replace("$NAME", "one"), "");
    t.helper("two", &ADD.replace("$NAME", "two"), "");
    // The lead takes the list and the neuron files away, and puts a worse one
    // in their place, before it answers.
    let first = r#"rm one.neuron.json two.neuron.json; echo '{"version":"1.1","helpers":{}}' > helpers.json"#;
    t.network(&["one", "two"], first, "");
    t.plan(
        r#"{"id":"a","helper":"one"},{"id":"b","helper":"two"},{"id":"c","helper":"one"}"#,
        r#"{"from":"a","to":"b"},{"from":"b","to":"c"}"#,
        "a",
        "c",
    );
    let o = t.run(&[]);
    assert_eq!(out(&o), "start one two one", "{}", err(&o));
}

#[test]
fn an_inspected_team_shows_who_was_on_it() {
    let t = Temp::new();
    t.helper("one", &ADD.replace("$NAME", "one"), "");
    t.network(&["one"], "", "");
    t.plan(r#"{"id":"first","helper":"one"}"#, "", "first", "first");
    let o = t.run(&["--inspect", "team", "--inspect-stream", "inside.jsonl"]);
    assert_eq!(out(&o), "start one", "{}", err(&o));
    let inside = t.read("inside.jsonl");
    assert!(inside.contains(r#""to":["first"]"#), "{inside}");
    assert!(inside.lines().all(|l| l.contains(r#""instance":"team""#)), "{inside}");
    // Sealed: the outer trace has the plan the lead made, and no event inside.
    assert!(!t.read("trace.json").contains(r#""to":["first"]"#));
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn a_helper_is_held_to_its_own_may() {
    let t = Temp::new();
    t.write("secret.txt", "s");
    let pry = "/bin/cat secret.txt >/dev/null 2>&1 && echo '\"read\"' || echo '\"held\"'";
    t.helper("open", pry, r#","may":{"read":["open.sh","secret.txt"]}"#);
    t.helper("shut", pry, r#","may":{"read":["shut.sh"]}"#);
    t.write("confine.json", r#"{"version":0,"tools":[]}"#);
    t.network(&["open", "shut"], "", r#","may":{"read":["open.sh","shut.sh","secret.txt"]}"#);
    for (helper, flags, want) in [
        ("open", vec!["--confine", "confine.json"], "read"),
        ("shut", vec!["--confine", "confine.json"], "held"),
        ("shut", vec![], "read"),
    ] {
        t.plan(&format!(r#"{{"id":"a","helper":"{helper}"}}"#), "", "a", "a");
        let o = t.run(&flags);
        assert_eq!(out(&o), want, "{helper} {flags:?}: {}", err(&o));
    }
}

#[test]
fn a_person_on_a_team_is_asked_by_the_name_on_the_list() {
    let t = Temp::new();
    t.write("legal.neuron.json", r#"{"version":"1.1","human":true,"timeout":300}"#);
    t.network(&["legal"], "", "");
    t.plan(r#"{"id":"lunch","helper":"legal"}"#, "", "lunch", "lunch");
    let o = t.run(&[]);
    let said = err(&o);
    assert!(said.contains("desk: http://127.0.0.1:"), "{said}");
    assert!(said.contains(r#""neuron":"team/legal""#), "{said}");
    assert!(!said.contains("lunch"), "{said}");
}

#[test]
fn a_teams_timeout_ends_its_helpers() {
    let t = Temp::new();
    t.helper("slow", "echo $$ > pid; exec sleep 30", "");
    t.network(&["slow"], "", r#","timeout":1500"#);
    t.plan(r#"{"id":"a","helper":"slow"}"#, "", "a", "a");
    let begun = std::time::Instant::now();
    let o = t.run(&[]);
    assert!(begun.elapsed().as_secs() < 20, "{}", err(&o));
    assert!(t.read("trace.json").contains("timed out after 1500 ms"), "{}", err(&o));
    let pid = t.read("pid").trim().to_string();
    assert!(!pid.is_empty(), "the helper started");
    let alive = Command::new("/bin/kill")
        .args(["-0", &pid])
        .output()
        .expect("kill")
        .status
        .success();
    assert!(!alive, "the helper outlived its team");
}

#[test]
fn a_helper_cannot_be_placed_on_a_peer() {
    let t = Temp::new();
    t.helper("one", "echo 1", "");
    t.network(&["one"], "", "");
    t.plan(r#"{"id":"a","helper":"one"}"#, "", "a", "a");
    for (place, want) in [
        ("team/one", "a team's helpers run where the team does"),
        ("team", "carries only `run` and `serve` neurons"),
    ] {
        t.write(
            "peers.json",
            &format!(
                r#"{{"version":0,"self":"here","peers":[{{"name":"far","address":"127.0.0.1:9","token":"{}"}}],"placement":{{"{place}":"far"}}}}"#,
                "ab".repeat(32)
            ),
        );
        let o = t.run(&["--peers", "peers.json"]);
        assert!(!o.status.success());
        assert!(err(&o).contains(want), "{place}: {}", err(&o));
    }
}

/// What `check` says of a team, each on its own rule.
#[test]
fn check_says_what_is_wrong_with_a_list() {
    let one = r#"{"neuron":"one.neuron.json"}"#;
    let list = |h: &str| format!(r#"{{"version":"1.1","helpers":{{{h}}}}}"#);
    let good = list(&format!(r#""one":{one}"#));
    for (helpers, opts, want) in [
        (good.clone(), "", ""),
        ("[]".into(), "", "the helpers file 'helpers.json' is not a JSON object"),
        (list(""), "", "helpers is an object that names one helper at least"),
        (list(&format!(r#""1x":{one}"#)), "", "the helper '1x' has a name that is not an id"),
        (list(r#""one":{}"#), "", "the helper 'one' names no neuron file"),
        (
            list(r#""one":{"neuron":"gone.json"}"#),
            "",
            "the neuron file 'gone.json' is missing",
        ),
        (
            list(r#""one":{"neuron":"one.neuron.json","args":["x"]}"#),
            "",
            "the helper 'one' may not say 'args'",
        ),
        (
            list(r#""one":{"neuron":"one.neuron.json","claims":true}"#),
            "",
            "claims needs a cost",
        ),
        (list(r#""one":{"neuron":"stay.neuron.json"}"#), "", "is a serve neuron"),
        (
            format!(r#"{{"version":"1.0","helpers":{{"one":{one}}}}}"#),
            "",
            r#"needs version "1.1" or later"#,
        ),
        (format!(r#"{{"helpers":{{"one":{one}}}}}"#), "", "version is required"),
        (
            format!(r#"{{"version":"1.1","more":1,"helpers":{{"one":{one}}}}}"#),
            "",
            "unknown field 'more'",
        ),
        (
            format!(r#"{{"version":"1.1","description":5,"helpers":{{"one":{one}}}}}"#),
            "",
            "description must be a string",
        ),
        (good.clone(), r#","cost":{"cents":5}"#, "'one' has none"),
        (good.clone(), r#","effect":true"#, "'team' states effect"),
        (good.clone(), r#","threshold":2"#, "option 'threshold' is not allowed here"),
    ] {
        let t = Temp::new();
        t.helper("one", "echo 1", "");
        t.write("stay.neuron.json", r#"{"version":"1.1","serve":["/bin/sh","one.sh"]}"#);
        t.network(&["one"], "", opts);
        t.write("helpers.json", &helpers);
        let o = Command::new(env!("CARGO_BIN_EXE_neuron-engine"))
            .args(["check", "net.json"])
            .current_dir(&t.0)
            .output()
            .expect("the engine runs");
        let said = out(&o) + &err(&o);
        assert_eq!(o.status.success(), want.is_empty(), "{helpers} {opts}: {said}");
        assert!(said.contains(want), "{helpers} {opts}: {said}");
    }
}

/// Whoever writes a plan is not trusted with the engine's time: it judges on
/// its only thread, before the team's timeout is armed.
#[test]
fn a_large_bad_plan_is_refused_at_once_and_in_a_few_words() {
    let many = |one: &str, n: usize| vec![one; n].join(",");
    let one = r#"{"id":"a","helper":"one"}"#;
    let loops = r#"{"from":"a","to":"a"}"#;
    let long = format!(r#"{{"id":"a","helper":"one","x\n\u001b{}":1}}"#, "y".repeat(400_000));
    for (neurons, links, want) in [
        (one, many("1", 200_000), "links[0] of the plan does not join"),
        (one, many(loops, 40_000), "links[1] of the plan is there twice"),
        (
            one,
            format!("{loops},{}", many(r#"{"from":"a","to":"nobody"}"#, 30_000)),
            "links[1] of the plan does not join",
        ),
        (long.as_str(), String::new(), "'a' of a plan may not say 'x"),
    ] {
        let t = Temp::new();
        t.helper("one", "echo 1", "");
        t.network(&["one"], "", "");
        t.plan(neurons, &links, "a", "a");
        let begun = std::time::Instant::now();
        let o = t.run(&[]);
        let took = begun.elapsed();
        let trace = t.read("trace.json");
        assert!(trace.contains(want), "{want}: {}", err(&o));
        assert!(trace.len() < 20_000, "{want}: the trace has {} bytes", trace.len());
        let message = trace
            .split(r#""message":""#)
            .nth(1)
            .and_then(|m| m.split("\",\"").next())
            .expect("a message");
        assert!(message.len() <= 300 && !message.contains('\\'), "{message}");
        assert!(took.as_secs() < 10, "{want}: {took:?}");
    }
}

#[test]
fn check_warns_of_a_teams_helpers_as_of_any_neuron() {
    let t = Temp::new();
    t.network(&["one"], "", r#","cost":{"cents":5}"#);
    t.write("gone.neuron.json", r#"{"version":"1.1","run":["no-such-program-here"]}"#);
    t.write("web.neuron.json", r#"{"version":"1.1","http":"http://example.invalid/"}"#);
    t.write(
        "helpers.json",
        r#"{"version":"1.1","helpers":{"gone":{"neuron":"gone.neuron.json","cost":{"cents":50}},"web":{"neuron":"web.neuron.json","cost":{"cents":1}}}}"#,
    );
    let diags = rust_engine::check::tree(t.0.join("net.json").to_string_lossy().as_ref());
    let said: Vec<&str> = diags.iter().map(|d| d.message.as_str()).collect();
    for want in ["is not findable on PATH", "needs the network", "(it can never run)"] {
        let n = said
            .iter()
            .filter(|m| m.contains("the helpers of 'team'") && m.contains(want))
            .count();
        assert_eq!(n, 1, "{want}: {said:?}");
    }
    assert!(diags.iter().all(|d| !d.error), "{said:?}");
}

/// A signed answer vouches for the network's files (Appendix F), and what
/// bounds a team is one of them.
#[test]
fn a_teams_list_and_its_neuron_files_are_the_networks_files() {
    let t = Temp::new();
    t.helper("one", "echo 1", "");
    t.network(&["one"], "", "");
    let net = t.0.join("net.json");
    let digest = || {
        let n = rust_engine::net::load(&net.to_string_lossy(), false).expect("valid");
        rust_engine::asks::network(&net, n.team_files()).expect("read")
    };
    let first = digest();
    t.write("one.neuron.json", r#"{"version":"1.1","run":["/bin/sh","one.sh","more"]}"#);
    let second = digest();
    let list = t.read("helpers.json");
    t.write("helpers.json", &(list + "\n"));
    assert!(first != second && second != digest());
}
