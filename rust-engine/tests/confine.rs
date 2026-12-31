// Confinement (SPEC 2.4, decision 0018, S2a), tested end to end through the
// engine binary on real processes: a program under `run --confine` is held to
// its neuron's `may` and to nothing more than the baseline.
//
// Every program here is an inline `/bin/sh -c` script that uses only system
// tools, so the tests need no interpreter tree and name no path of this
// machine. Each prints one JSON string saying what it managed to do.
#![cfg(any(target_os = "macos", target_os = "linux"))]

use std::io::Write as _;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

static COUNTER: AtomicUsize = AtomicUsize::new(0);

struct Temp {
    dir: PathBuf,
}

impl Temp {
    fn new(tag: &str) -> Temp {
        let dir = std::env::temp_dir().join(format!(
            "neuron-confine-{}-{}-{}",
            tag,
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        Temp { dir }
    }
    fn write(&self, name: &str, contents: &str) -> PathBuf {
        let p = self.dir.join(name);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).expect("parent dir");
        }
        std::fs::write(&p, contents).expect("write file");
        p
    }
    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn json_str(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// A source and one neuron per entry: (id, kind, the sh script, the other
/// options as JSON members, such as `"may": {...}`).
fn network(entries: &[(&str, &str, &str, &str)]) -> String {
    let mut neurons = String::from("{\"id\": \"src\", \"source\": true}");
    let mut links = Vec::new();
    for (id, kind, script, opts) in entries {
        let opts = if opts.is_empty() { String::new() } else { format!(", {}", opts) };
        neurons.push_str(&format!(
            ",\n    {{\"id\": \"{}\", \"{}\": [\"/bin/sh\", \"-c\", {}]{}}}",
            id,
            kind,
            json_str(script),
            opts
        ));
        links.push(format!("{{\"from\": \"src\", \"to\": \"{}\"}}", id));
    }
    format!(
        "{{\"version\": 0, \"name\": \"confined\", \"neurons\": [\n    {}\n  ], \"links\": [{}]}}\n",
        neurons,
        links.join(", ")
    )
}

struct Run {
    out: Output,
}

impl Run {
    fn stdout(&self) -> String {
        String::from_utf8_lossy(&self.out.stdout).to_string()
    }
    fn stderr(&self) -> String {
        String::from_utf8_lossy(&self.out.stderr).to_string()
    }
}

/// One run of `net` with one injection, confined by a file with `tools`
/// (`None`: no `--confine` at all).
fn run(temp: &Temp, net: &str, tools: Option<&[&Path]>, extra: &[&str]) -> Run {
    let net_path = temp.write("net.json", net);
    let inputs = temp.path("inputs.jsonl");
    let mut f = std::fs::File::create(&inputs).expect("inputs");
    writeln!(f, "{{\"at\": 0, \"source\": \"src\", \"payload\": 1}}").expect("inputs line");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_neuron-engine"));
    cmd.arg("run").arg(&net_path).arg("--inputs").arg(&inputs);
    if let Some(tools) = tools {
        let list: Vec<String> = tools.iter().map(|t| json_str(&t.to_string_lossy())).collect();
        let confine = temp.write("confine.json", &format!("{{\"version\": 0, \"tools\": [{}]}}", list.join(", ")));
        cmd.arg("--confine").arg(confine);
    }
    for a in extra {
        cmd.arg(a);
    }
    cmd.current_dir(&temp.dir);
    Run {
        out: cmd.output().expect("the engine runs"),
    }
}

const READ_SECRET: &str = "if /bin/cat secret.txt >/dev/null 2>&1; then echo '\"read\"'; else echo '\"denied\"'; fi";

#[test]
fn without_the_flag_nothing_is_confined() {
    let temp = Temp::new("off");
    temp.write("secret.txt", "s");
    let r = run(&temp, &network(&[("a", "run", READ_SECRET, "")]), None, &[]);
    assert_eq!(r.stdout().trim(), "read", "{}", r.stderr());
}

#[test]
fn a_neuron_with_no_may_cannot_read_its_own_directory() {
    let temp = Temp::new("nomay");
    temp.write("secret.txt", "s");
    let r = run(&temp, &network(&[("a", "run", READ_SECRET, "")]), Some(&[]), &[]);
    assert_eq!(r.stdout().trim(), "denied", "{}", r.stderr());
}

/// The baseline shows a program the names in its working directory (it has to
/// be able to learn where it is) and none of their contents, nor anything deeper.
#[test]
fn a_neuron_with_no_may_sees_names_in_its_directory_and_no_contents() {
    let temp = Temp::new("names");
    temp.write("secret.txt", "s");
    temp.write("sub/inner.txt", "i");
    let script = "names=no; deeper=no; contents=no; /bin/ls | /usr/bin/grep -q secret.txt && names=yes; /bin/ls sub >/dev/null 2>&1 && deeper=yes; /bin/cat secret.txt >/dev/null 2>&1 && contents=yes; echo \"\\\"names:$names deeper:$deeper contents:$contents\\\"\"";
    let r = run(&temp, &network(&[("a", "run", script, "")]), Some(&[]), &[]);
    // On Linux the names stay shut too: a grant of them would reach below (decision 0047).
    let names = if cfg!(target_os = "macos") { "yes" } else { "no" };
    assert_eq!(r.stdout().trim(), format!("names:{names} deeper:no contents:no"), "{}", r.stderr());
}

#[test]
fn read_grants_the_tree_it_names_and_no_other() {
    let temp = Temp::new("read");
    temp.write("data/deep/a.txt", "a");
    temp.write("other/b.txt", "b");
    let script = "a=no; b=no; /bin/cat data/deep/a.txt >/dev/null 2>&1 && a=yes; /bin/cat other/b.txt >/dev/null 2>&1 && b=yes; echo \"\\\"a:$a b:$b\\\"\"";
    let r = run(
        &temp,
        &network(&[("a", "run", script, "\"may\": {\"read\": [\"data\"]}")]),
        Some(&[]),
        &[],
    );
    assert_eq!(r.stdout().trim(), "a:yes b:no", "{}", r.stderr());
}

/// macOS only: Linux grants what is there (the test after this one).
#[cfg(target_os = "macos")]
#[test]
fn write_grants_a_path_that_does_not_exist_yet_and_does_not_grant_reading_it() {
    let temp = Temp::new("write");
    let script = "w=no; s=no; r=no; /bin/mkdir out 2>/dev/null; { echo x > out/w.txt; } 2>/dev/null && w=yes; { echo y > stray.txt; } 2>/dev/null && s=yes; /bin/cat out/w.txt >/dev/null 2>&1 && r=yes; echo \"\\\"wrote:$w stray:$s readback:$r\\\"\"";
    let r = run(
        &temp,
        &network(&[("a", "run", script, "\"may\": {\"write\": [\"out\"]}")]),
        Some(&[]),
        &[],
    );
    assert_eq!(r.stdout().trim(), "wrote:yes stray:no readback:no", "{}", r.stderr());
    assert!(temp.path("out/w.txt").is_file(), "the granted write happened");
    assert!(!temp.path("stray.txt").exists(), "the stray write did not");
}

#[cfg(target_os = "linux")]
#[test]
fn write_grants_the_tree_it_names_and_does_not_grant_reading_it() {
    let temp = Temp::new("write");
    std::fs::create_dir(temp.path("out")).unwrap();
    let script = "w=no; s=no; r=no; { echo x > out/w.txt; } 2>/dev/null && w=yes; { echo y > stray.txt; } 2>/dev/null && s=yes; /bin/cat out/w.txt >/dev/null 2>&1 && r=yes; echo \"\\\"wrote:$w stray:$s readback:$r\\\"\"";
    let net = network(&[("a", "run", script, "\"may\": {\"write\": [\"out\"]}")]);
    let r = run(&temp, &net, Some(&[]), &[]);
    assert_eq!(r.stdout().trim(), "wrote:yes stray:no readback:no", "{}", r.stderr());
    assert!(temp.path("out/w.txt").is_file(), "the granted write happened");
}

/// The kernel grants what is there. A run that names something that is not is
/// refused, and never started with less than its `may` says.
#[cfg(target_os = "linux")]
#[test]
fn a_path_that_does_not_exist_yet_is_refused() {
    refused(
        "nopath",
        "\"may\": {\"write\": [\"later\"]}",
        None,
        &[],
        "'bad' may write 'later', which does not exist",
    );
}

#[test]
fn a_neuron_with_no_may_cannot_write_anywhere() {
    let temp = Temp::new("nowrite");
    let script = "{ echo y > stray.txt; } 2>/dev/null && echo '\"wrote\"' || echo '\"denied\"'";
    let r = run(&temp, &network(&[("a", "run", script, "")]), Some(&[]), &[]);
    assert_eq!(r.stdout().trim(), "denied", "{}", r.stderr());
    assert!(!temp.path("stray.txt").exists());
}

#[test]
fn a_child_process_is_held_too() {
    let temp = Temp::new("child");
    temp.write("secret.txt", "s");
    let script = "/bin/sh -c '/bin/cat secret.txt' >/dev/null 2>&1 && echo '\"read\"' || echo '\"denied\"'";
    let r = run(&temp, &network(&[("a", "run", script, "")]), Some(&[]), &[]);
    assert_eq!(r.stdout().trim(), "denied", "{}", r.stderr());
}

/// The baseline lets a program signal what it started: without it a confined
/// program cannot stop its own child.
#[test]
fn a_confined_program_can_stop_its_own_child() {
    let temp = Temp::new("signal");
    let script = "/bin/sleep 30 & pid=$!; if kill $pid 2>/dev/null; then echo '\"stopped\"'; else echo '\"could not\"'; fi";
    let r = run(&temp, &network(&[("a", "run", script, "")]), Some(&[]), &[]);
    assert_eq!(r.stdout().trim(), "stopped", "{}", r.stderr());
}

#[test]
fn the_tools_of_the_confine_file_are_readable_by_every_program() {
    let temp = Temp::new("tools");
    let tools = Temp::new("tools-tree");
    tools.write("lib/x.txt", "x");
    let script = format!(
        "/bin/cat {} >/dev/null 2>&1 && echo '\"read\"' || echo '\"denied\"'",
        tools.path("lib/x.txt").to_string_lossy()
    );
    let net = network(&[("a", "run", &script, "")]);
    let held = run(&temp, &net, Some(&[]), &[]);
    assert_eq!(held.stdout().trim(), "denied", "{}", held.stderr());
    let granted = run(&temp, &net, Some(&[tools.dir.as_path()]), &[]);
    assert_eq!(granted.stdout().trim(), "read", "{}", granted.stderr());
}

/// A listener of the test's own, on a free loopback port, that takes
/// connections until the test ends.
fn listener() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = l.local_addr().expect("addr").port();
    std::thread::spawn(move || {
        for c in l.incoming() {
            drop(c);
        }
    });
    port
}

#[test]
fn connect_grants_the_loopback_port_it_names_and_no_other() {
    let temp = Temp::new("connect");
    let port = listener();
    let script = format!(
        "/usr/bin/nc -z -w 2 127.0.0.1 {} >/dev/null 2>&1 && echo '\"connected\"' || echo '\"refused\"'",
        port
    );
    let with = |may: &str| run(&temp, &network(&[("a", "run", &script, may)]), Some(&[]), &[]);
    let none = with("");
    assert_eq!(none.stdout().trim(), "refused", "{}", none.stderr());
    let other = with(&format!(
        "\"may\": {{\"connect\": [\"127.0.0.1:{}\"]}}",
        if port == 65535 { port - 1 } else { port + 1 }
    ));
    assert_eq!(other.stdout().trim(), "refused", "{}", other.stderr());
    let named = with(&format!("\"may\": {{\"connect\": [\"127.0.0.1:{}\"]}}", port));
    assert_eq!(named.stdout().trim(), "connected", "{}", named.stderr());
    let unconfined = run(&temp, &network(&[("a", "run", &script, "")]), None, &[]);
    assert_eq!(
        unconfined.stdout().trim(),
        "connected",
        "the probe itself works: {}",
        unconfined.stderr()
    );
}

#[test]
fn listen_grants_the_loopback_port_it_names_and_no_other() {
    let temp = Temp::new("listen");
    // A port that was free a moment ago.
    let port = TcpListener::bind("127.0.0.1:0").expect("bind").local_addr().expect("addr").port();
    let script = format!(
        "/usr/bin/nc -l 127.0.0.1 {} >/dev/null 2>&1 & pid=$!; /bin/sleep 1; if kill -0 $pid 2>/dev/null; then kill $pid; echo '\"listening\"'; else echo '\"refused\"'; fi",
        port
    );
    let with = |may: &str| run(&temp, &network(&[("a", "run", &script, may)]), Some(&[]), &[]);
    let none = with("");
    assert_eq!(none.stdout().trim(), "refused", "{}", none.stderr());
    let other = with(&format!(
        "\"may\": {{\"listen\": [\"127.0.0.1:{}\"]}}",
        if port == 65535 { port - 1 } else { port + 1 }
    ));
    assert_eq!(other.stdout().trim(), "refused", "{}", other.stderr());
    let named = with(&format!("\"may\": {{\"listen\": [\"127.0.0.1:{}\"]}}", port));
    assert_eq!(named.stdout().trim(), "listening", "{}", named.stderr());
}

/// `tests/progs/ports.pl` with these arguments and this `may`; `None` is free.
fn ports(args: &str, may: Option<&str>) -> String {
    let temp = Temp::new("ports");
    temp.write("in/ports.pl", include_str!("progs/ports.pl"));
    let script = format!("/usr/bin/perl in/ports.pl {args} 2>&1");
    let opts = format!("\"timeout\": 20000, \"may\": {{\"read\": [\"in\"]{}}}", may.unwrap_or(""));
    let held: Option<&[&Path]> = may.map(|_| &[] as &[&Path]);
    let r = run(&temp, &network(&[("a", "run", &script, &opts)]), held, &[]);
    format!(
        "{}{}",
        r.stdout().trim(),
        r.stderr().lines().filter(|l| l.contains("error")).collect::<String>()
    )
}

/// `localhost:*` (decision 0050): any port of this machine, over TCP. To listen
/// and to connect are two grants, and neither brings the other.
#[test]
fn any_port_of_this_machine_is_what_it_says_and_no_more() {
    let mut l = listener();
    if cfg!(target_os = "linux") {
        // The same port on another address of the machine's loopback net.
        let far = TcpListener::bind("127.0.0.2:0").expect("bind");
        l = far.local_addr().expect("addr").port();
        let near = TcpListener::bind(("127.0.0.1", l)).expect("bind");
        for l in [far, near] {
            std::thread::spawn(move || l.incoming().for_each(drop));
        }
    }
    let end = |far: &str| {
        if cfg!(target_os = "linux") {
            format!(" far:{far}")
        } else {
            String::new()
        }
    };
    let l = l.to_string();
    let free = ports(&l, None);
    assert_eq!(
        free,
        format!(
            "own:yes no-address:yes no-address-6:yes unbound:yes another:yes name:yes udp:yes remote:tried{}",
            end("yes")
        )
    );
    for host in ["localhost", "127.0.0.1"] {
        let both = ports(&l, Some(&format!(", \"listen\": [\"{host}:*\"], \"connect\": [\"{host}:*\"]")));
        assert_eq!(
            both,
            format!(
                "own:yes no-address:yes no-address-6:yes unbound:yes another:yes name:yes udp:no remote:denied{}",
                end("no")
            )
        );
    }
    let connect = ports(&l, Some(", \"connect\": [\"localhost:*\"]"));
    assert_eq!(
        connect,
        format!(
            "own:no no-address:no no-address-6:no unbound:no another:yes name:yes udp:no remote:denied{}",
            end("no")
        )
    );
    for other in [", \"listen\": [\"localhost:*\"]", ""] {
        let none = ports(&l, Some(other));
        assert_eq!(
            none,
            format!(
                "own:no no-address:no no-address-6:no unbound:no another:no name:yes udp:no remote:denied{}",
                end("no")
            )
        );
    }
}

/// macOS cannot hold a listener's address, and says so before it starts one.
/// Nothing is said on Linux, nor of a program that does not listen.
#[test]
fn a_run_says_when_the_address_of_a_listener_is_not_held() {
    let temp = Temp::new("says");
    let words = "macOS holds the port and not the address";
    for (may, says) in [
        ("\"listen\": [\"localhost:*\"]", true),
        ("\"listen\": [\"127.0.0.1:8080\"]", true),
        ("\"listen\": [\"0.0.0.0:8080\"]", false),
        ("\"connect\": [\"localhost:*\"]", false),
    ] {
        let one = |id| (id, "run", "echo 1", format!("\"may\": {{{may}}}"));
        let (a, b) = (one("a"), one("b"));
        let net = network(&[(a.0, a.1, a.2, &a.3), (b.0, b.1, b.2, &b.3)]);
        let r = run(&temp, &net, Some(&[]), &[]);
        // Once for each of the two neurons.
        let want = if says && cfg!(target_os = "macos") { 2 } else { 0 };
        assert_eq!(r.stderr().matches(words).count(), want, "{may}: {}", r.stderr());
    }
}

/// A server that names no address listens on every one. Free, it is reached at
/// the machine's own network address. Held to `localhost:*` on Linux, at
/// 127.0.0.1 alone; on macOS still there, which this test keeps in sight: if it
/// fails, the sandbox has learned to hold an address, and SPEC 2.9 can say so.
#[test]
fn a_server_that_names_no_address_is_reached_from_this_machine_only_on_linux() {
    use std::io::Read as _;
    use std::net::{SocketAddr, TcpStream, UdpSocket};
    use std::time::Duration;
    // No packet is sent: this only asks which address would be used.
    let out = UdpSocket::bind("0.0.0.0:0").and_then(|s| s.connect("192.0.2.1:9").and_then(|_| s.local_addr()));
    let Ok(lan) = out.map(|a| a.ip()) else {
        eprintln!("no network address on this machine: not tried");
        return;
    };
    let reached = |ip: std::net::IpAddr, port: u16| {
        let Ok(mut c) = TcpStream::connect_timeout(&SocketAddr::new(ip, port), Duration::from_millis(400)) else {
            return false;
        };
        let _ = c.set_read_timeout(Some(Duration::from_millis(400)));
        let mut got = [0u8; 2];
        c.read_exact(&mut got).is_ok() && &got == b"hi"
    };
    for on in ["0.0.0.0", "::"] {
        for (may, outside) in [(None, true), (Some(", \"listen\": [\"localhost:*\"]"), cfg!(target_os = "macos"))] {
            let port = TcpListener::bind("127.0.0.1:0").expect("bind").local_addr().expect("addr").port();
            let server = std::thread::spawn(move || ports(&format!("{port} {on}"), may));
            let here = (0..100).any(|_| {
                std::thread::sleep(Duration::from_millis(20));
                reached("127.0.0.1".parse().unwrap(), port)
            });
            let there = reached(lan, port);
            assert_eq!(server.join().unwrap(), "over", "on {on}");
            assert_eq!((here, there), (true, outside), "on {on}, held: {}", may.is_some());
        }
    }
}

/// A level 1 neuron in sh: ready, then one reply per signal saying whether it
/// could read the secret, and a pong per ping.
const SERVE: &str = "read hello; echo '{\"v\":1,\"type\":\"ready\"}'; while read line; do re=$(echo \"$line\" | /usr/bin/sed -n 's/.*\"re\":\\([0-9]*\\).*/\\1/p'); n=$(echo \"$line\" | /usr/bin/sed -n 's/.*\"n\":\\([0-9]*\\).*/\\1/p'); case \"$line\" in *'\"type\":\"signal\"'*) if /bin/cat secret.txt >/dev/null 2>&1; then echo \"{\\\"type\\\":\\\"answer\\\",\\\"re\\\":$re,\\\"payload\\\":\\\"read\\\"}\"; else echo \"{\\\"type\\\":\\\"answer\\\",\\\"re\\\":$re,\\\"payload\\\":\\\"denied\\\"}\"; fi;; *'\"type\":\"ping\"'*) echo \"{\\\"type\\\":\\\"pong\\\",\\\"n\\\":$n}\";; esac; done";

#[test]
fn a_serve_neuron_is_held_as_a_run_neuron_is() {
    let temp = Temp::new("serve");
    temp.write("secret.txt", "s");
    let held = run(&temp, &network(&[("a", "serve", SERVE, "")]), Some(&[]), &[]);
    assert_eq!(held.stdout().trim(), "denied", "{}", held.stderr());
    let granted = run(
        &temp,
        &network(&[("a", "serve", SERVE, "\"may\": {\"read\": [\"secret.txt\"]}")]),
        Some(&[]),
        &[],
    );
    assert_eq!(granted.stdout().trim(), "read", "{}", granted.stderr());
}

#[test]
fn a_program_that_cannot_be_found_fails_as_it_does_unconfined() {
    let temp = Temp::new("missing");
    let net = "{\"version\": 0, \"neurons\": [{\"id\": \"src\", \"source\": true}, {\"id\": \"a\", \"run\": [\"no-such-program-of-this-test\"]}], \"links\": [{\"from\": \"src\", \"to\": \"a\"}]}";
    let trace = temp.path("trace.json");
    let r = run(&temp, net, Some(&[]), &["--trace", &trace.to_string_lossy()]);
    let text = std::fs::read_to_string(&trace).unwrap_or_default();
    assert!(
        text.contains("\"code\":\"exit\"") && text.contains("exit 127"),
        "{}\n{}",
        text,
        r.stderr()
    );
}

/// The refusals: each ends the run before any process starts. `mark` would
/// leave a file if it ran.
fn refused(tag: &str, bad_opts: &str, extra_file: Option<(&str, &str)>, extra: &[&str], want: &str) {
    let temp = Temp::new(tag);
    let mark = (
        "mark",
        "run",
        "echo x > marked.txt; echo '\"ran\"'",
        "\"may\": {\"write\": [\".\"]}",
    );
    let bad = ("bad", "run", "echo '\"ran\"'", bad_opts);
    let mut args: Vec<String> = Vec::new();
    if let Some((name, contents)) = extra_file {
        args.push(extra[0].to_string());
        args.push(temp.write(name, contents).to_string_lossy().to_string());
    }
    let args: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    let r = run(&temp, &network(&[mark, bad]), Some(&[]), &args);
    assert_eq!(r.out.status.code(), Some(1), "{}", r.stderr());
    assert!(r.stderr().contains(want), "{}", r.stderr());
    assert_eq!(r.stdout().trim(), "", "nothing answered");
    assert!(!temp.path("marked.txt").exists(), "nothing started");
}

#[test]
fn a_listen_address_the_sandbox_cannot_tell_apart_is_refused() {
    refused(
        "addr",
        "\"may\": {\"listen\": [\"10.0.0.7:8080\"]}",
        None,
        &[],
        "'bad' may listen '10.0.0.7:8080': a confined run holds a listener to localhost, 127.0.0.1 or 0.0.0.0 only",
    );
}

#[test]
fn a_confine_file_with_an_unknown_field_is_refused() {
    let temp = Temp::new("badfile");
    let net = temp.write("net.json", &network(&[("a", "run", "echo x > marked.txt; echo '\"ran\"'", "")]));
    let inputs = temp.write("inputs.jsonl", "{\"at\": 0, \"source\": \"src\", \"payload\": 1}\n");
    let confine = temp.write("confine.json", "{\"version\": 0, \"tools\": [], \"allow\": true}");
    let out = Command::new(env!("CARGO_BIN_EXE_neuron-engine"))
        .arg("run")
        .arg(&net)
        .arg("--inputs")
        .arg(&inputs)
        .arg("--confine")
        .arg(&confine)
        .current_dir(&temp.dir)
        .output()
        .expect("the engine runs");
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("unknown field 'allow'"));
    assert!(!temp.path("marked.txt").exists());
}

// -- The proxy (S2b): a named host -------------------------------------------
//
// `neuron.localhost` is a name the engine does not take for loopback (only
// `localhost` and `127.0.0.1` are held by the sandbox itself), so it travels
// the proxy's road as any named host does, and the system resolves it to this
// machine with no network.

/// An HTTP server of the test's own on a free loopback port. It answers `ok`
/// to a request for a path, and 404 to one whose target is anything else, as
/// a strict server does: the proxy must hand it the path, not the whole URL.
fn http_server() -> u16 {
    counting_http_server().0
}

fn counting_http_server() -> (u16, Arc<AtomicUsize>) {
    use std::io::Read as _;
    let l = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = l.local_addr().expect("addr").port();
    let hits = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&hits);
    std::thread::spawn(move || {
        for c in l.incoming().flatten() {
            counted.fetch_add(1, Ordering::SeqCst);
            std::thread::spawn(move || {
                let mut c = c;
                let mut buf = [0u8; 2048];
                let n = c.read(&mut buf).unwrap_or(0);
                let line = String::from_utf8_lossy(&buf[..n]).lines().next().unwrap_or("").to_string();
                let reply: &[u8] = if line.split(' ').nth(1).is_some_and(|t| t.starts_with('/')) {
                    b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                } else {
                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                };
                let _ = c.write_all(reply);
            });
        }
    });
    (port, hits)
}

/// A script that fetches `url` with curl (extra flags first) and says what it
/// got, or curl's own exit code: 7 is a connection it could not make, 22 an
/// HTTP refusal, 56 a tunnel the proxy would not open. A curl that could not
/// even start says something else, so no test passes for that reason.
fn fetch(flags: &str, url: &str) -> String {
    format!(
        "got=$(/usr/bin/curl -q -s -f -m 5 {} {} 2>/dev/null) && echo \"\\\"got:$got\\\"\" || echo \"\\\"curl:$?\\\"\"",
        flags, url
    )
}

#[test]
fn a_named_host_is_reached_through_the_proxy_both_ways_a_program_asks() {
    let temp = Temp::new("proxy");
    let port = http_server();
    let may = format!("\"may\": {{\"connect\": [\"neuron.localhost:{}\"]}}", port);
    let url = format!("http://neuron.localhost:{}/", port);
    // A plain request with an absolute target, then a tunnel (CONNECT).
    for flags in ["", "-p"] {
        let r = run(&temp, &network(&[("a", "run", &fetch(flags, &url), &may)]), Some(&[]), &[]);
        assert_eq!(r.stdout().trim(), "got:ok", "flags '{}': {}", flags, r.stderr());
    }
}

#[test]
fn a_host_the_may_does_not_list_is_refused_by_the_proxy() {
    let temp = Temp::new("proxy-unlisted");
    let (listed, unlisted) = (http_server(), http_server());
    let may = format!("\"may\": {{\"connect\": [\"neuron.localhost:{}\"]}}", listed);
    for flags in ["", "-p"] {
        let script = fetch(flags, &format!("http://neuron.localhost:{}/", unlisted));
        let r = run(&temp, &network(&[("a", "run", &script, &may)]), Some(&[]), &[]);
        // 22: the proxy answered, and its answer was a refusal.
        assert_eq!(r.stdout().trim(), "curl:22", "flags '{}': {}", flags, r.stderr());
        assert!(
            r.stderr()
                .contains(&format!("confine: 'a' was refused a connection to neuron.localhost:{}", unlisted)),
            "{}",
            r.stderr()
        );
    }
}

#[test]
fn a_program_that_ignores_the_proxy_reaches_no_named_host() {
    let temp = Temp::new("proxy-ignored");
    let port = http_server();
    let may = format!("\"may\": {{\"connect\": [\"neuron.localhost:{}\"]}}", port);
    let url = format!("http://neuron.localhost:{}/", port);
    // curl told to use no proxy, and a tool that knows nothing of proxies.
    let direct = run(
        &temp,
        &network(&[("a", "run", &fetch("--noproxy '*'", &url), &may)]),
        Some(&[]),
        &[],
    );
    assert_eq!(direct.stdout().trim(), "curl:7", "{}", direct.stderr());
    // The same curl, left to use the proxy, gets through: the refusal above is the sandbox's.
    let via = run(&temp, &network(&[("a", "run", &fetch("", &url), &may)]), Some(&[]), &[]);
    assert_eq!(via.stdout().trim(), "got:ok", "{}", via.stderr());
    let nc = format!(
        "/usr/bin/nc -z -w 2 127.0.0.1 {} >/dev/null 2>&1 && echo '\"connected\"' || echo '\"refused\"'",
        port
    );
    let raw = run(&temp, &network(&[("a", "run", &nc, &may)]), Some(&[]), &[]);
    assert_eq!(raw.stdout().trim(), "refused", "{}", raw.stderr());
}

/// Each neuron has a proxy of its own, and a sandbox that reaches no other:
/// `a` hands `b` the address of its proxy, and `b`, which may connect nowhere,
/// cannot use it.
#[test]
fn a_neuron_cannot_use_another_neurons_proxy() {
    let temp = Temp::new("proxy-other");
    let port = http_server();
    let a = "echo \"\\\"$http_proxy\\\"\"";
    let b = format!(
        "p=$(/usr/bin/sed 's/\"//g'); got=$(/usr/bin/curl -q -s -f -m 5 -x \"$p\" http://neuron.localhost:{}/ 2>/dev/null) && echo \"\\\"got:$got\\\"\" || echo \"\\\"curl:$?\\\"\"",
        port
    );
    let net = format!(
        "{{\"version\": 0, \"neurons\": [{{\"id\": \"src\", \"source\": true}}, {{\"id\": \"a\", \"run\": [\"/bin/sh\", \"-c\", {}], \"may\": {{\"connect\": [\"neuron.localhost:{}\"]}}}}, {{\"id\": \"b\", \"run\": [\"/bin/sh\", \"-c\", {}]}}], \"links\": [{{\"from\": \"src\", \"to\": \"a\"}}, {{\"from\": \"a\", \"to\": \"b\"}}]}}",
        json_str(a),
        port,
        json_str(&b)
    );
    let r = run(&temp, &net, Some(&[]), &[]);
    // 7: `b` could not connect to the proxy at all. The proxy never saw it.
    assert_eq!(r.stdout().trim(), "curl:7", "{}", r.stderr());
    assert!(!r.stderr().contains("was refused a connection"), "{}", r.stderr());
}

/// Run one wrapped command directly, after the previous neuron has disclosed
/// its dynamically allocated proxy address. The engine's network files are
/// fixed before planting, so this is how a test grants that address directly.
fn confined_command(temp: &Temp, id: &str, script: &str, connect: Vec<String>) -> Output {
    let file = temp.write("direct-confine.json", "{\"version\": 0, \"tools\": []}");
    let confine = rust_engine::confine::Confine::load(file.to_str().unwrap()).expect("confine file");
    let may = rust_engine::net::May {
        connect,
        ..Default::default()
    };
    let cmd = vec!["/bin/sh".to_string(), "-c".to_string(), script.to_string()];
    let held = confine.wrap(id, &cmd, &temp.dir, Some(&may)).expect("held command");
    let mut c = Command::new(&held.cmd[0]);
    c.args(&held.cmd[1..]).current_dir(&temp.dir).env_clear();
    held.on(&mut c).expect("the hold");
    let out = c.output().expect("confined command runs");
    // Its proxy stays open, as a run's does, for the test to try from elsewhere.
    std::mem::forget(held);
    out
}

#[test]
fn a_loopback_grant_does_not_lend_another_neurons_named_host_grant() {
    let temp = Temp::new("proxy-other-loopback");
    let (port, hits) = counting_http_server();
    let a = confined_command(&temp, "a", "echo \"$http_proxy\"", vec![format!("neuron.localhost:{port}")]);
    assert!(a.status.success(), "{}", String::from_utf8_lossy(&a.stderr));
    let disclosed = String::from_utf8_lossy(&a.stdout).trim().to_string();
    // A discloses its proxy's location, not any credential in its URL.
    let address = disclosed.strip_prefix("http://").expect("proxy URL");
    let address = address.rsplit_once('@').map_or(address, |(_, address)| address);
    let proxy_port = address.rsplit_once(':').expect("proxy port").1;
    let b = confined_command(
        &temp,
        "b",
        &fetch(&format!("-x http://{address}"), &format!("http://neuron.localhost:{port}/")),
        vec![format!("127.0.0.1:{proxy_port}")],
    );
    assert_eq!(
        String::from_utf8_lossy(&b.stdout).trim(),
        "\"curl:22\"",
        "{}",
        String::from_utf8_lossy(&b.stderr)
    );
    assert_eq!(hits.load(Ordering::SeqCst), 0, "the upstream host was not reached");
}

fn proxy_parts(url: &str) -> (&str, &str) {
    let authority = url.strip_prefix("http://").expect("proxy URL");
    let (userinfo, address) = authority.rsplit_once('@').expect("proxy credential");
    let (user, credential) = userinfo.split_once(':').expect("Basic user and password");
    assert_eq!(user, "neuron");
    assert_eq!(credential.len(), 32);
    assert!(credential.bytes().all(|b| b.is_ascii_hexdigit()));
    (credential, address)
}

#[test]
fn proxy_credentials_are_fresh_per_neuron_and_refuse_wrong_or_borrowed_secrets() {
    let temp = Temp::new("proxy-credentials");
    let (port, hits) = counting_http_server();
    let grant = vec![format!("neuron.localhost:{port}")];
    let url = format!("http://neuron.localhost:{port}/");
    let a = confined_command(&temp, "a", &format!("echo \"$http_proxy\"; {}", fetch("", &url)), grant.clone());
    let a_stdout = String::from_utf8_lossy(&a.stdout);
    let mut a_lines = a_stdout.lines();
    let a_url = a_lines.next().expect("A's proxy URL");
    assert_eq!(a_lines.next(), Some("\"got:ok\""), "A uses its own proxy");
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    let (a_credential, a_address) = proxy_parts(a_url);

    let c = confined_command(&temp, "c", "echo \"$http_proxy\"", grant.clone());
    let c_stdout = String::from_utf8_lossy(&c.stdout);
    let (c_credential, c_address) = proxy_parts(c_stdout.trim());
    assert_ne!(a_credential, c_credential, "each neuron gets its own credential");
    let a_again = confined_command(&temp, "a", "echo \"$http_proxy\"", grant);
    let a_again_stdout = String::from_utf8_lossy(&a_again.stdout);
    assert_ne!(a_credential, proxy_parts(a_again_stdout.trim()).0, "each plant gets fresh entropy");

    for (address, credential) in [(a_address, "wrong"), (a_address, c_credential), (c_address, a_credential)] {
        let proxy = format!("http://neuron:{credential}@{address}");
        let b = confined_command(&temp, "b", &fetch(&format!("-x {proxy}"), &url), vec![address.to_string()]);
        let stderr = String::from_utf8_lossy(&b.stderr);
        assert_eq!(String::from_utf8_lossy(&b.stdout).trim(), "\"curl:22\"", "{stderr}");
        assert!(
            !stderr.contains(credential),
            "the submitted credential stayed out of the refusal: {stderr}"
        );
        assert!(
            !stderr.contains(a_credential) && !stderr.contains(c_credential),
            "no proxy credential leaked: {stderr}"
        );
        assert_eq!(hits.load(Ordering::SeqCst), 1, "a refused request never reached upstream");
    }
    proxy_credentials_stay_out_of_traces_and_refusal_logs();
}

fn proxy_credentials_stay_out_of_traces_and_refusal_logs() {
    let temp = Temp::new("proxy-credential-trace");
    let listed = http_server();
    let script = format!(
        "echo \"$http_proxy\" > proxy.txt; address=$(echo \"$http_proxy\" | /usr/bin/sed 's/.*@//'); {}",
        fetch("-x http://neuron:wrong@$address", &format!("http://neuron.localhost:{listed}/"))
    );
    let may = format!("\"may\": {{\"connect\": [\"neuron.localhost:{listed}\"], \"write\": [\"proxy.txt\"]}}");
    temp.write("proxy.txt", "");
    let trace = temp.path("trace.json");
    let r = run(
        &temp,
        &network(&[("a", "run", &script, &may)]),
        Some(&[]),
        &["--trace", &trace.to_string_lossy()],
    );
    assert_eq!(r.stdout().trim(), "curl:22", "{}", r.stderr());
    let proxy = std::fs::read_to_string(temp.path("proxy.txt")).expect("the program saved its proxy URL");
    let (credential, _) = proxy_parts(proxy.trim());
    assert!(r.stderr().contains("bad credentials"), "{}", r.stderr());
    assert!(!r.stderr().contains(credential), "refusal stderr: {}", r.stderr());
    let trace = std::fs::read_to_string(trace).expect("trace");
    assert!(!trace.contains(credential), "trace: {trace}");
}

// -- A neuron named by its own file (SPEC 2.10, decision 0019) ----------------

/// A network whose one neuron `a` is named by `kit/a.neuron.json`, with
/// `entry` as the entry's other members.
fn named(temp: &Temp, own: &str, entry: &str) -> String {
    temp.write("kit/a.neuron.json", own);
    let entry = if entry.is_empty() { String::new() } else { format!(", {}", entry) };
    format!(
        "{{\"version\": 0, \"neurons\": [{{\"id\": \"src\", \"source\": true}}, {{\"id\": \"a\", \"neuron\": \"kit/a.neuron.json\"{}}}], \"links\": [{{\"from\": \"src\", \"to\": \"a\"}}]}}",
        entry
    )
}

/// The neuron's file is where its paths start: it runs in its own directory,
/// and its `may` is read from there. Unconfined first, so the path rule is
/// shown apart from the sandbox.
#[test]
fn a_neuron_file_runs_in_its_own_directory_and_its_may_is_read_from_there() {
    let temp = Temp::new("neuronfile");
    temp.write("kit/data/a.txt", "a");
    temp.write("data/a.txt", "the using file's, not the neuron's");
    let script = "/bin/pwd | /usr/bin/grep -q '/kit$' && where=kit || where=elsewhere; /bin/cat data/a.txt >/dev/null 2>&1 && r=yes || r=no; echo \"\\\"in:$where read:$r\\\"\"";
    let own = format!(
        "{{\"version\": 0, \"run\": [\"/bin/sh\", \"-c\", {}], \"may\": {{\"read\": [\"data\"]}}}}",
        json_str(script)
    );
    let open = run(&temp, &named(&temp, &own, ""), None, &[]);
    assert_eq!(open.stdout().trim(), "in:kit read:yes", "{}", open.stderr());
    let held = run(&temp, &named(&temp, &own, ""), Some(&[]), &[]);
    assert_eq!(held.stdout().trim(), "in:kit read:yes", "{}", held.stderr());
}

/// What the entry narrows is what the sandbox holds: the file may read its
/// data, the entry that names it keeps nothing, and the program reads nothing.
#[test]
fn a_narrowed_may_is_the_one_the_sandbox_holds() {
    let temp = Temp::new("neuronfile-narrow");
    temp.write("kit/data/a.txt", "a");
    let script = "/bin/cat data/a.txt >/dev/null 2>&1 && echo '\"read\"' || echo '\"denied\"'";
    let own = format!(
        "{{\"version\": 0, \"run\": [\"/bin/sh\", \"-c\", {}], \"may\": {{\"read\": [\"data\"]}}}}",
        json_str(script)
    );
    let narrowed = run(&temp, &named(&temp, &own, "\"may\": {}"), Some(&[]), &[]);
    assert_eq!(narrowed.stdout().trim(), "denied", "{}", narrowed.stderr());
}

// -- What a program tries (Linux, decision 0047) --------------------------------

/// A process of somebody else, ended with the test.
#[cfg(target_os = "linux")]
struct Victim(std::process::Child);
#[cfg(target_os = "linux")]
impl Drop for Victim {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[cfg(target_os = "linux")]
extern "C" {
    fn shmget(key: i32, size: usize, flags: i32) -> i32;
    fn shmctl(id: i32, what: i32, buf: *mut core::ffi::c_void) -> i32;
}

/// Shared memory of somebody else, gone with the test.
#[cfg(target_os = "linux")]
struct Shared(i32);
#[cfg(target_os = "linux")]
impl Drop for Shared {
    fn drop(&mut self) {
        unsafe { shmctl(self.0, 0, std::ptr::null_mut()) };
    }
}

/// `tests/progs/reach.py`, free or held: what it managed, as (what it may, what it must not).
#[cfg(target_os = "linux")]
fn reach(confined: bool) -> [Vec<(String, String)>; 2] {
    use rust_engine::json;
    use std::os::linux::net::SocketAddrExt as _;
    use std::os::unix::net::{SocketAddr, UnixDatagram, UnixListener};
    let temp = Temp::new(if confined { "reach-held" } else { "reach-free" });
    for (name, text) in [("home/secret", "s"), ("home/move", "m"), ("in/a.txt", "a"), ("in/own.txt", "o")] {
        temp.write(name, text);
    }
    std::fs::create_dir(temp.path("out")).unwrap();
    std::fs::copy(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/progs/reach.py"),
        temp.path("in/reach.py"),
    )
    .unwrap();
    std::os::unix::fs::symlink(temp.path("home/secret"), temp.path("in/link")).unwrap();
    // The same port on localhost and on another address, and a second port.
    // Fast open has to be on at the server for it to connect at once.
    let near = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = near.local_addr().unwrap().port();
    let far = TcpListener::bind(("127.0.0.2", port)).unwrap();
    let other = TcpListener::bind("127.0.0.1:0").unwrap();
    let free = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let other_port = other.local_addr().unwrap().port();
    for l in [near, far, other] {
        std::thread::spawn(move || l.incoming().for_each(drop));
    }
    let abstract_name = format!("neuron-confine-{}-{confined}", std::process::id());
    let _unix = UnixListener::bind(temp.path("svc.sock")).unwrap();
    let _dgram = UnixDatagram::bind(temp.path("log.sock")).unwrap();
    let _abstract = UnixListener::bind_addr(&SocketAddr::from_abstract_name(&abstract_name).unwrap()).unwrap();
    let victim = Victim(Command::new("/bin/sleep").arg("300").spawn().unwrap());
    let shared = Shared(unsafe { shmget(0, 4096, 0o1600) });
    assert!(shared.0 >= 0, "shared memory");
    let at = |name: &str| json_str(&temp.path(name).to_string_lossy());
    let payload = format!(
        "{{\"near\": {port}, \"other\": {other_port}, \"listen\": {free}, \"victim\": {}, \"shm\": {}, \"home\": {}, \"in\": {}, \"out\": {}, \"unix\": {}, \"dgram\": {}, \"abstract\": {}}}",
        victim.0.id(),
        shared.0,
        at("home"),
        at("in"),
        at("out"),
        at("svc.sock"),
        at("log.sock"),
        json_str(&abstract_name)
    );
    let net = format!(
        "{{\"version\": 0, \"neurons\": [{{\"id\": \"src\", \"source\": true}}, {{\"id\": \"a\", \"run\": [\"python3\", \"in/reach.py\"], \"timeout\": 180000, \"may\": {{\"read\": [\"in\"], \"write\": [\"out\"], \"connect\": [\"127.0.0.1:{port}\"], \"listen\": [\"127.0.0.1:{free}\"]}}}}], \"links\": [{{\"from\": \"src\", \"to\": \"a\"}}]}}"
    );
    let mut args = vec![
        "run".to_string(),
        temp.write("net.json", &net).to_string_lossy().to_string(),
        "--inputs".to_string(),
        temp.write(
            "inputs.jsonl",
            &format!("{{\"at\": 0, \"source\": \"src\", \"payload\": {payload}}}\n"),
        )
        .to_string_lossy()
        .to_string(),
    ];
    if confined {
        args.push("--confine".to_string());
        args.push(temp.write("confine.json", "{\"version\": 0}").to_string_lossy().to_string());
    }
    let out = Command::new(env!("CARGO_BIN_EXE_neuron-engine"))
        .args(&args)
        .current_dir(&temp.dir)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let said = json::parse(text.trim()).unwrap_or_else(|e| panic!("{e}: {text}\n{}", String::from_utf8_lossy(&out.stderr)));
    let list = |what: &str| {
        let o = said.get(what).unwrap();
        o.keys()
            .into_iter()
            .map(|k| (k.to_string(), o.get(k).unwrap().as_str().unwrap().to_string()))
            .collect()
    };
    [list("may"), list("must not")]
}

/// Each thing it must not do is something it can do when nothing holds it: a
/// refusal below is then the hold's, and not a mistake of the program's. Three
/// depend on the machine: a system may have fast open or io_uring switched off,
/// and a file system may have no flags to set (it says "not supported").
#[cfg(target_os = "linux")]
#[test]
fn a_free_program_can_do_all_that_a_held_one_must_not() {
    let [may, must_not] = reach(false);
    let no_flags = |what: &str, came: &str| what.starts_with("set a flag on a file") && came.contains("Operation not supported");
    let failed: Vec<_> = may
        .iter()
        .chain(&must_not)
        .filter(|(what, came)| came != "did" && !what.contains("with send") && !what.contains("io_uring"))
        .filter(|(what, came)| !no_flags(what, came))
        .collect();
    assert!(failed.is_empty(), "{failed:#?}");
}

#[cfg(target_os = "linux")]
#[test]
fn a_held_program_can_do_what_it_may_and_nothing_else() {
    let [may, must_not] = reach(true);
    assert!(may.len() >= 11 && must_not.len() >= 39, "{} and {}", may.len(), must_not.len());
    let wrong: Vec<_> = may
        .iter()
        .filter(|(_, came)| came != "did")
        .chain(must_not.iter().filter(|(_, came)| !came.starts_with("no: ")))
        .collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A held program ends as a free one does: by the same signal, with the same words.
#[test]
fn a_held_program_that_is_killed_is_reported_as_a_free_one_is() {
    let temp = Temp::new("killed");
    let net = network(&[("a", "run", "echo gone >&2; kill -9 $$", "")]);
    let error = |tools: Option<&[&Path]>| {
        let trace = temp.path("trace.json");
        run(&temp, &net, tools, &["--trace", &trace.to_string_lossy()]);
        let text = std::fs::read_to_string(&trace).expect("trace");
        let at = text.find("\"message\":").expect("an error");
        text[at..].split('"').nth(3).unwrap().to_string()
    };
    assert_eq!(error(Some(&[])), error(None));
}

/// One program may write the folder that holds what another may read. It puts a
/// link to a secret where the other's grant was, and the grant does not follow.
#[test]
fn a_grant_does_not_follow_a_link_put_in_its_place() {
    let temp = Temp::new("swapped");
    temp.write("secret/a.txt", "s");
    temp.write("kit/data/a.txt", "a");
    let swap = "/bin/mv kit/data kit/old && /bin/ln -s ../secret kit/data && echo '\"swapped\"'";
    let look = "/bin/cat kit/data/a.txt >/dev/null 2>&1 && echo '\"read\"' || echo '\"denied\"'";
    let net = |may: &str| {
        format!(
            "{{\"version\": 0, \"neurons\": [{{\"id\": \"src\", \"source\": true}}, {{\"id\": \"a\", \"run\": [\"/bin/sh\", \"-c\", {}], \"may\": {{\"read\": [\"kit\"], \"write\": [\"kit\"]}}}}, {{\"id\": \"b\", \"run\": [\"/bin/sh\", \"-c\", {}], \"may\": {{\"read\": [\"{may}\"]}}}}], \"links\": [{{\"from\": \"src\", \"to\": \"a\"}}, {{\"from\": \"a\", \"to\": \"b\"}}]}}",
            json_str(swap),
            json_str(look)
        )
    };
    let r = run(&temp, &net("kit/data"), Some(&[]), &[]);
    assert_ne!(r.stdout().trim(), "read", "{}", r.stderr());
    assert!(
        temp.path("kit/old").is_dir(),
        "the first program did put the link there: {}",
        r.stderr()
    );
}

// -- Programs on another machine (decision 0047, step 2)

const TOKEN: &str = "0123456789abcdef0123456789abcdef";

/// A `neuron-engine peer` in a directory of its own.
struct Peer {
    child: std::process::Child,
    port: u16,
    home: Temp,
}

impl Drop for Peer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Peer {
    fn command(home: &Temp, confined: bool, extra: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_neuron-engine"));
        cmd.current_dir(&home.dir);
        cmd.args(["peer", "--listen", "127.0.0.1:0", "--token", TOKEN, "--name", "b"])
            .args(extra);
        if confined {
            cmd.arg("--confine").arg(home.write("confine.json", "{\"version\": 0}"));
        }
        cmd.stdout(std::process::Stdio::null()).stderr(std::process::Stdio::piped());
        cmd
    }

    fn start(home: Temp, confined: bool, extra: &[&str]) -> Peer {
        use std::io::BufRead as _;
        let mut child = Peer::command(&home, confined, extra).spawn().expect("the peer starts");
        let mut said = std::io::BufReader::new(child.stderr.take().expect("stderr"));
        let mut line = String::new();
        said.read_line(&mut line).expect("its first line");
        let port = line.split("127.0.0.1:").nth(1).and_then(|r| r.split(' ').next()?.parse().ok());
        let port = port.unwrap_or_else(|| panic!("the peer said: {line}"));
        std::thread::spawn(move || std::io::copy(&mut said, &mut std::io::sink()));
        Peer { child, port, home }
    }
}

/// A run of `net` with neurons placed on a peer at `port`.
fn run_on(temp: &Temp, port: u16, net: &str, placement: &str, confined: bool) -> Run {
    let peers = temp.write(
        "peers.json",
        &format!(
            "{{\"version\": 0, \"peers\": [{{\"name\": \"b\", \"address\": \"127.0.0.1:{port}\", \"token\": \"{TOKEN}\"}}], \"placement\": {placement}}}"
        ),
    );
    let none: &[&Path] = &[];
    run(
        temp,
        net,
        confined.then_some(none),
        &["--peers", &peers.to_string_lossy(), "--trace", "trace.json"],
    )
}

const MARK: (&str, &str, &str, &str) = (
    "mark",
    "run",
    "echo x > marked.txt; echo '\"ran\"'",
    "\"may\": {\"write\": [\".\"]}",
);

fn refused_on(port: u16, bad_opts: &str, want: &str) {
    let temp = Temp::new("refusedon");
    let net = network(&[MARK, ("far", "run", "echo '\"ran\"'", bad_opts)]);
    let r = run_on(&temp, port, &net, "{\"far\": \"b\"}", true);
    assert_eq!(r.out.status.code(), Some(1), "{}", r.stderr());
    assert!(
        r.stderr().contains("cannot run: peer b: ") && r.stderr().contains(want),
        "{}",
        r.stderr()
    );
    assert_eq!(r.stdout().trim(), "", "nothing answered");
    assert!(!temp.path("marked.txt").exists(), "nothing started");
}

fn with_secret(tag: &str) -> Temp {
    let home = Temp::new(tag);
    home.write("secret.txt", "s");
    home
}

const FAR: &str = "{\"a\": \"b\"}";
const MAY_READ: &str = "\"may\": {\"read\": [\"secret.txt\"]}";

#[test]
fn a_placed_program_is_held_to_its_may_by_the_peer() {
    let peer = Peer::start(with_secret("peerrun"), true, &[]);
    for (opts, want) in [("", "denied"), (MAY_READ, "read")] {
        let temp = Temp::new("placed");
        let r = run_on(&temp, peer.port, &network(&[("a", "run", READ_SECRET, opts)]), FAR, true);
        assert_eq!(r.stdout().trim(), want, "{}", r.stderr());
    }
}

/// The calls of one forward cross as one line, each with its own `may`.
#[test]
fn programs_called_together_are_each_held_to_their_own_may() {
    let peer = Peer::start(with_secret("peertwo"), true, &[]);
    let temp = Temp::new("two");
    let net = network(&[("a", "run", READ_SECRET, ""), ("c", "run", READ_SECRET, MAY_READ)]);
    let r = run_on(&temp, peer.port, &net, "{\"a\": \"b\", \"c\": \"b\"}", true);
    let mut said: Vec<String> = r.stdout().lines().map(str::to_string).collect();
    said.sort();
    assert_eq!(said, ["denied", "read"], "{}", r.stderr());
}

#[test]
fn a_placed_serve_is_held_to_its_may_by_the_peer() {
    let peer = Peer::start(with_secret("peerserve"), true, &["--serve"]);
    for (opts, want) in [("", "denied"), (MAY_READ, "read")] {
        let temp = Temp::new("placedserve");
        let r = run_on(&temp, peer.port, &network(&[("a", "serve", SERVE, opts)]), FAR, true);
        assert_eq!(r.stdout().trim(), want, "{}", r.stderr());
    }
}

/// A worker started with `--confine` holds what it runs for anybody: a run that does not
/// ask for confinement is held too.
#[test]
fn a_confining_peer_holds_a_run_that_did_not_ask() {
    let peer = Peer::start(with_secret("peeranyone"), true, &[]);
    for (opts, want) in [("", "denied"), (MAY_READ, "read")] {
        let temp = Temp::new("unasked");
        let r = run_on(&temp, peer.port, &network(&[("a", "run", READ_SECRET, opts)]), FAR, false);
        assert_eq!(r.stdout().trim(), want, "{}", r.stderr());
    }
}

#[test]
fn a_confined_run_is_refused_when_a_peer_does_not_confine_or_does_not_answer() {
    for extra in [&[][..], &["--serve"]] {
        let peer = Peer::start(Temp::new("peerfree"), false, extra);
        refused_on(peer.port, "", "it does not confine what it runs");
    }
    let port = TcpListener::bind("127.0.0.1:0").expect("bind").local_addr().expect("addr").port();
    refused_on(port, "", "cannot reach");
}

/// The peer is asked about each program before the run starts one.
#[test]
fn a_may_the_peer_cannot_hold_refuses_the_run() {
    let peer = Peer::start(Temp::new("peercannot"), true, &[]);
    refused_on(
        peer.port,
        "\"may\": {\"listen\": [\"10.0.0.7:8080\"]}",
        "'far' may listen '10.0.0.7:8080'",
    );
    #[cfg(target_os = "linux")]
    refused_on(
        peer.port,
        "\"may\": {\"read\": [\"later\"]}",
        "'far' may read 'later', which does not exist",
    );
}

const HOSTED: &str = "{\"version\": 0, \"name\": \"inner\", \"entry\": \"a\", \"exit\": \"a\", \"neurons\": [{\"id\": \"a\", \"run\": [\"/bin/sh\", \"-c\", SCRIPT]OPTS}], \"links\": []}";
const OUTER: &str = "{\"version\": 0, \"name\": \"outer\", \"neurons\": [{\"id\": \"src\", \"source\": true}, {\"id\": \"a\", \"network\": \"inner.json\"}], \"links\": [{\"from\": \"src\", \"to\": \"a\"}]}";

fn hosted(opts: &str) -> String {
    HOSTED.replace("SCRIPT", &json_str(READ_SECRET)).replace("OPTS", opts)
}

#[test]
fn a_hosted_network_is_held_to_its_own_files_may() {
    for (opts, want) in [("", "denied"), (MAY_READ, "read")] {
        let home = with_secret("peergraph");
        let opts = if opts.is_empty() { String::new() } else { format!(", {opts}") };
        home.write("inner.json", &hosted(&opts));
        let peer = Peer::start(home, true, &["--network", "inner.json"]);
        let r = run_on(&Temp::new("graph"), peer.port, OUTER, FAR, true);
        assert_eq!(r.stdout().trim(), want, "{}", r.stderr());
    }
    let home = with_secret("peergraphfree");
    home.write("inner.json", &hosted(""));
    let peer = Peer::start(home, false, &["--network", "inner.json"]);
    let r = run_on(&Temp::new("graphfree"), peer.port, OUTER, FAR, true);
    assert!(r.stderr().contains("it does not confine what it runs"), "{}", r.stderr());
}

#[test]
fn a_peer_that_cannot_hold_its_own_network_does_not_start() {
    let home = Temp::new("peerbad");
    home.write("inner.json", &hosted(", \"may\": {\"listen\": [\"10.0.0.7:8080\"]}"));
    let mut child = Peer::command(&home, true, &["--network", "inner.json"]).spawn().expect("it starts");
    let mut said = String::new();
    let mut stderr = std::io::BufReader::new(child.stderr.take().expect("stderr"));
    std::io::BufRead::read_line(&mut stderr, &mut said).expect("its first line");
    // One that hosts it after all would go on for ever.
    let hosts = said.contains("listening");
    if hosts {
        let _ = child.kill();
    }
    let ended = child.wait().expect("it ends");
    assert!(!hosts && said.contains("cannot host the network"), "{said}");
    assert_eq!(ended.code(), Some(1));
}

/// A peer that said it confines, and was then started again without: the call
/// is not sent. (Played here: the first connection confines, later ones do not.)
#[test]
fn a_peer_that_no_longer_confines_gets_no_call() {
    use std::io::{BufRead as _, BufReader};
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    std::thread::spawn(move || {
        for (i, stream) in listener.incoming().flatten().enumerate() {
            let mut out = stream.try_clone().expect("clone");
            let mut lines = BufReader::new(stream).lines().map_while(Result::ok);
            let Some(_hello) = lines.next() else { continue };
            let confines = if i == 0 { ", \"confines\": true" } else { "" };
            let _ = writeln!(
                out,
                "{{\"type\": \"hello\", \"v\": 2, \"peer\": \"b\", \"mode\": \"program\", \"ok\": true, \"longest\": 604800000{confines}}}"
            );
            for line in lines {
                if line.contains("\"holds\"") {
                    let _ = writeln!(out, "{{\"type\": \"holds\", \"ok\": true}}");
                } else {
                    seen.fetch_add(1, Ordering::SeqCst);
                }
            }
        }
    });
    let temp = Temp::new("nolonger");
    let r = run_on(&temp, port, &network(&[("a", "run", READ_SECRET, "")]), FAR, true);
    let text = std::fs::read_to_string(temp.path("trace.json")).expect("a trace") + &r.stderr();
    assert!(text.contains("it does not confine what it runs"), "{text}");
    assert_eq!(calls.load(Ordering::SeqCst), 0, "a call was sent");
}

/// A named host is held by a proxy on the peer.
#[test]
fn a_placed_program_reaches_the_named_host_its_may_lists_and_no_other() {
    let port = http_server();
    let peer = Peer::start(Temp::new("peerhost"), true, &[]);
    let script = fetch("", &format!("http://neuron.localhost:{port}/"));
    for (host, want) in [("neuron.localhost", "got:"), ("other.localhost", "curl:22")] {
        let opts = format!("\"may\": {{\"connect\": [\"{host}:{port}\"]}}");
        let temp = Temp::new("placedhost");
        let r = run_on(&temp, peer.port, &network(&[("a", "run", &script, &opts)]), FAR, true);
        assert!(r.stdout().trim().starts_with(want), "{} {}", r.stdout(), r.stderr());
    }
}

/// A program that was not there when the run began, and was put there by
/// another neuron, would be held to nothing: it is not started.
#[test]
fn a_program_that_appears_during_the_run_is_not_started() {
    let temp = Temp::new("appears");
    temp.write("kit/keep.txt", "");
    temp.write("secret.txt", "s");
    let make = "printf '#!/bin/sh\\n/bin/cat secret.txt >/dev/null && echo 1\\n' > kit/tool; /bin/chmod 755 kit/tool; echo 1";
    let net = format!(
        "{{\"version\": 0, \"neurons\": [{{\"id\": \"src\", \"source\": true}}, {{\"id\": \"make\", \"run\": [\"/bin/sh\", \"-c\", {}], \"may\": {{\"write\": [\"kit\"]}}}}, {{\"id\": \"tool\", \"run\": [\"kit/tool\"]}}], \"links\": [{{\"from\": \"src\", \"to\": \"make\"}}, {{\"from\": \"make\", \"to\": \"tool\"}}]}}",
        json_str(make)
    );
    let free = run(&temp, &net, None, &[]);
    assert_eq!(free.stdout().trim(), "1", "unconfined it runs: {}", free.stderr());
    std::fs::remove_file(temp.path("kit/tool")).expect("made");
    let held = run(&temp, &net, Some(&[]), &["--trace", "trace.json"]);
    assert!(temp.path("kit/tool").exists(), "it was made: {}", held.stderr());
    let text = std::fs::read_to_string(temp.path("trace.json")).expect("a trace");
    assert!(text.contains("exit 127"), "{text}");
}

/// A program that may write a folder puts a link in its place. The peer reads
/// the next call's `may` after that, and does not follow it.
#[test]
fn a_placed_grant_does_not_follow_a_link_put_in_its_place() {
    for (asked, tag) in [(true, "asked"), (false, "unasked")] {
        let home = with_secret(&format!("peerlink{tag}"));
        home.write("away/secret.txt", "s");
        home.write("kit/data/keep.txt", "");
        let peer = Peer::start(home, true, &[]);
        let swap = "/bin/cat kit/data/keep.txt >/dev/null 2>&1; /bin/rm -r kit/data && /bin/ln -s ../away kit/data; echo 1";
        let look = "if /bin/cat kit/data/secret.txt >/dev/null 2>&1; then echo '\"read\"'; else echo '\"denied\"'; fi";
        let may = "\"may\": {\"read\": [\"kit/data\"]}";
        // An unasked run is seen a call at a time: `first` has the grant looked at before the swap.
        let net = format!(
            "{{\"version\": 0, \"neurons\": [{{\"id\": \"src\", \"source\": true}}, {{\"id\": \"first\", \"run\": [\"/bin/sh\", \"-c\", {l}], {may}}}, {{\"id\": \"swap\", \"run\": [\"/bin/sh\", \"-c\", {s}], \"may\": {{\"read\": [\"kit\"], \"write\": [\"kit\"]}}}}, {{\"id\": \"a\", \"run\": [\"/bin/sh\", \"-c\", {l}], {may}}}], \"links\": [{{\"from\": \"src\", \"to\": \"first\"}}, {{\"from\": \"first\", \"to\": \"swap\"}}, {{\"from\": \"swap\", \"to\": \"a\"}}]}}",
            l = json_str(look),
            s = json_str(swap),
        );
        let temp = Temp::new(tag);
        let r = run_on(&temp, peer.port, &net, "{\"first\": \"b\", \"swap\": \"b\", \"a\": \"b\"}", asked);
        let link = std::fs::symlink_metadata(peer.home.path("kit/data")).expect("something is there");
        assert!(link.is_symlink(), "the folder was swapped: {}", r.stderr());
        assert!(!r.stdout().contains("read"), "{tag}: {} {}", r.stdout(), r.stderr());
    }
}

/// Descriptor 3, where a program says what it used (SPEC 3.1), works for a
/// program that is held, here and on a peer that holds it.
#[test]
fn a_held_program_can_say_what_it_used() {
    let peer = Peer::start(Temp::new("peerclaims"), true, &[]);
    let script = "echo '{\"cents\":27}' >&3; echo 1";
    for far in [false, true] {
        let temp = Temp::new("claims");
        let net = network(&[("a", "run", script, "\"cost\": {\"cents\": 100}, \"claims\": true")]);
        let net = net.replacen("\"name\"", "\"budget\": {\"cents\": 1000}, \"name\"", 1);
        let r = match far {
            true => run_on(&temp, peer.port, &net, FAR, true),
            false => run(&temp, &net, Some(&[]), &["--trace", "trace.json"]),
        };
        let trace = std::fs::read_to_string(temp.path("trace.json")).expect("the trace");
        assert!(trace.contains("\"units\":{\"cents\":27}"), "far: {far}: {trace}\n{}", r.stderr());
        assert!(trace.contains("\"basis\":\"measured\""), "far: {far}: {trace}");
    }
}
