// A run's MCP mounts (docs/MCP-MOUNTS.md, shape A), proved with a stand-in
// mounter: mcpfs itself is Linux-only, so what a mac (or any host) can prove
// is the lifecycle and the delivery — the mounter starts, the mount is waited
// for, its tools/ joins every program's PATH, a neuron calls a mounted tool by
// name, and the mount is torn down at the run's end.
use rust_engine::{json, mounts};
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

struct Temp {
    dir: PathBuf,
}

impl Temp {
    fn new(tag: &str) -> Temp {
        let dir = std::env::temp_dir().join(format!(
            "neuron-mounts-{}-{}-{}",
            tag,
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        Temp { dir }
    }
    fn write(&self, name: &str, contents: &str) -> String {
        let path = self.dir.join(name);
        std::fs::write(&path, contents).expect("write file");
        path.to_string_lossy().to_string()
    }
    fn path(&self, name: &str) -> String {
        self.dir.join(name).to_string_lossy().to_string()
    }
    /// A stand-in, started once before any limit runs: macOS checks a new
    /// executable as it first starts, which can take seconds on a busy machine
    /// (#87). Each stand-in ends at once when it is given no arguments.
    fn executable(&self, name: &str, contents: &str) -> String {
        let path = self.write(name, contents);
        let mut perms = std::fs::metadata(&path).expect("metadata").permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&path, perms).expect("chmod");
        let first = Command::new(&path).status().expect("the stand-in starts");
        assert!(first.success(), "{name} without arguments: {first}");
        path
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn engine() -> &'static str {
    env!("CARGO_BIN_EXE_neuron-engine")
}

/// A stand-in for mcpfs-fusefs: `mount <dir> <uri>` creates `<dir>/tools/hello`
/// and waits to be killed. Executable, because the engine starts it.
const FAKE_MOUNTER: &str = r#"#!/bin/sh
[ "$#" = 0 ] && exit 0
dir="$2"
printf '%s\n' "$$" > "$dir.mounter-pid"
if [ "$3" = "demo://record" ]; then
  printf started > "$dir.started"
fi
if [ "$3" = "demo://fail" ]; then
  exit 1
fi
if [ "$3" = "demo://never-ready" ]; then
  trap '' TERM INT
  while :; do sleep 1; done
fi
stage="$dir.stage"
mkdir -p "$stage/tools"
cat > "$stage/tools/hello" <<'SH'
#!/bin/sh
echo '{"mount":"worked"}'
SH
chmod +x "$stage/tools/hello"
# The mount appears complete, the way mcpfs exposes a catalog only once it is
# built: the engine polls for the first entry.
mv "$stage/tools" "$dir/tools"
rmdir "$stage"
trap 'exit 0' TERM INT
if [ "$3" = "demo://ignore-term" ]; then
  trap 'printf received > "$dir.term"' TERM
fi
while :; do sleep 1; done
"#;

const FAKE_UNMOUNT: &str = r#"#!/bin/sh
[ "$#" = 0 ] && exit 0
printf '%s\n' "$$" > "$3.unmount-pid"
if [ "$FAKE_UNMOUNT" = "hang" ]; then
  trap '' TERM INT
  while :; do sleep 1; done
fi
exit 0
"#;

extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}

fn signal_group(gid: u32, signal: i32) {
    unsafe {
        kill(-(gid as i32), signal);
    }
}

fn assert_group_gone(path: String) {
    let pid: u32 = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("read {path}: {e}"))
        .trim()
        .parse()
        .expect("a helper pid");
    let deadline = Instant::now() + Duration::from_secs(1);
    while unsafe { kill(-(pid as i32), 0) } == 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_ne!(unsafe { kill(-(pid as i32), 0) }, 0, "process group {pid} is still live");
}

/// Held by the test, not just by the watchdog: an early assertion failure must
/// still kill every helper group whose pid a stand-in recorded.
struct HelperCleanup {
    mount_root: String,
}

impl HelperCleanup {
    fn kill_recorded(&self) {
        for suffix in ["mounter-pid", "unmount-pid"] {
            let path = format!("{}.{suffix}", self.mount_root);
            if let Ok(pid) = std::fs::read_to_string(path) {
                if let Ok(pid) = pid.trim().parse() {
                    signal_group(pid, 9);
                }
            }
        }
    }
}

impl Drop for HelperCleanup {
    fn drop(&mut self) {
        self.kill_recorded();
    }
}

enum Pipe {
    Stdout,
    Stderr,
}

/// Reader threads prevent a child blocked on a full pipe from defeating the
/// watchdog. They are deliberately detached: a bounded recv below decides when
/// the test gives up, and HelperCleanup then makes the blocked readers finish.
fn read_pipe<R: Read + Send + 'static>(mut pipe: R, which: Pipe, tx: mpsc::Sender<(Pipe, Vec<u8>)>) {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = pipe.read_to_end(&mut bytes);
        let _ = tx.send((which, bytes));
    });
}

fn drain_pipes(rx: &mpsc::Receiver<(Pipe, Vec<u8>)>, limit: Duration) -> (Vec<u8>, Vec<u8>, bool) {
    let deadline = Instant::now() + limit;
    let mut stdout = None;
    let mut stderr = None;
    for _ in 0..2 {
        let left = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left) {
            Ok((Pipe::Stdout, bytes)) => stdout = Some(bytes),
            Ok((Pipe::Stderr, bytes)) => stderr = Some(bytes),
            Err(_) => break,
        }
    }
    let complete = stdout.is_some() && stderr.is_some();
    (stdout.unwrap_or_default(), stderr.unwrap_or_default(), complete)
}

/// A failing engine must not leave this test's own helpers behind or hold the
/// test open through an inherited output pipe. Every wait, including the
/// post-watchdog reap and output drain, has a deadline.
fn output_with_deadline(mut command: Command, mount_root: &str, limit: Duration) -> (Output, HelperCleanup) {
    command.stdout(Stdio::piped()).stderr(Stdio::piped()).process_group(0);
    let mut child: Child = command.spawn().expect("the engine starts");
    let helpers = HelperCleanup {
        mount_root: mount_root.to_string(),
    };
    let engine_gid = child.id();
    let (tx, rx) = mpsc::channel();
    read_pipe(child.stdout.take().expect("engine stdout"), Pipe::Stdout, tx.clone());
    read_pipe(child.stderr.take().expect("engine stderr"), Pipe::Stderr, tx);
    let deadline = Instant::now() + limit;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let (stdout, stderr, drained) = drain_pipes(&rx, Duration::from_secs(2));
                if !drained {
                    panic!("the engine exited but a helper held stdout or stderr open for 2s");
                }
                return (Output { status, stdout, stderr }, helpers);
            }
            Ok(None) => {}
            Err(e) => {
                signal_group(engine_gid, 9);
                let _ = child.kill();
                helpers.kill_recorded();
                panic!("poll the engine: {e}");
            }
        }
        if Instant::now() >= deadline {
            signal_group(engine_gid, 9);
            let _ = child.kill();
            helpers.kill_recorded();
            let reap_deadline = Instant::now() + Duration::from_secs(2);
            let reaped = loop {
                match child.try_wait() {
                    Ok(Some(_)) => break true,
                    Ok(None) if Instant::now() < reap_deadline => std::thread::sleep(Duration::from_millis(20)),
                    Ok(None) => break false,
                    Err(_) => break false,
                }
            };
            let (stdout, stderr, drained) = drain_pipes(&rx, Duration::from_secs(2));
            panic!(
                "the engine did not return within {}s (reaped: {reaped}, output drained: {drained})\nstdout: {}\nstderr: {}",
                limit.as_secs(),
                String::from_utf8_lossy(&stdout),
                String::from_utf8_lossy(&stderr)
            );
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn path_with_fake_unmount(temp: &Temp) -> String {
    temp.executable("fusermount3", FAKE_UNMOUNT);
    format!("{}:{}", temp.dir.display(), std::env::var("PATH").expect("PATH"))
}

fn run_with_fake_unmount(temp: &Temp, mounter: &str, mount_root: &str, uri: &str, mode: &str, limit: Duration) -> (Output, HelperCleanup) {
    let net = temp.write("net.json", &network());
    let inputs = temp.write("inputs.jsonl", &inputs());
    let mut command = Command::new(engine());
    command.args([
        "run",
        &net,
        "--inputs",
        &inputs,
        "--mcpfs",
        mounter,
        "--mount-root",
        mount_root,
        "--mount",
        uri,
    ]);
    let path = path_with_fake_unmount(temp);
    command.env("PATH", path).env("FAKE_UNMOUNT", mode);
    output_with_deadline(command, mount_root, limit)
}

fn network() -> String {
    r#"{
  "version": 0,
  "name": "mounts",
  "neurons": [
    {"id": "s", "source": true},
    {"id": "a", "run": ["hello"]}
  ],
  "links": [{"from": "s", "to": "a"}]
}
"#
    .to_string()
}

fn inputs() -> String {
    "{\"at\":0,\"source\":\"s\",\"payload\":1}\n".to_string()
}

#[test]
fn a_mounted_tool_is_a_command_on_path() {
    let temp = Temp::new("run");
    let mounter = temp.executable("fake-mcpfs.sh", FAKE_MOUNTER);
    let net = temp.write("net.json", &network());
    let inputs = temp.write("inputs.jsonl", &inputs());
    let mount_root = temp.path("mount");
    let path = path_with_fake_unmount(&temp);

    let out = std::process::Command::new(engine())
        .args([
            "run",
            &net,
            "--inputs",
            &inputs,
            "--mount",
            "demo://server",
            "--mcpfs",
            &mounter,
            "--mount-root",
            &mount_root,
            "--trace",
            &temp.path("trace.json"),
        ])
        .env("PATH", path)
        .env("FAKE_UNMOUNT", "exit")
        .output()
        .expect("the run starts");
    let stderr = String::from_utf8_lossy(&out.stderr);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let trace = std::fs::read_to_string(temp.path("trace.json")).unwrap_or_default();
    assert!(out.status.success(), "stderr: {stderr}\nstdout: {stdout}\ntrace: {trace}");

    // The neuron ran the mounted tool by name: on PATH, nothing else tells it
    // where the mount is.
    assert!(
        stdout.contains("\"mount\":\"worked\""),
        "the answer: {stdout}\nstderr: {stderr}\ntrace: {trace}"
    );

    // The mount is gone with the run: the mounter is killed and the directory
    // removed.
    assert!(
        !std::path::Path::new(&mount_root).exists(),
        "the mount root outlived the run: {mount_root}"
    );
    let trace = std::fs::read_to_string(temp.path("trace.json")).expect("the trace");
    assert!(trace.contains("\"type\":\"answer\""), "{trace}");
    let parsed = json::parse(&trace).expect("a trace is JSON");
    assert!(parsed.get("links").is_some());
}

#[test]
fn a_stuck_unmount_is_killed_reaped_and_reported_without_touching_the_callers_parent() {
    let temp = Temp::new("stuck-unmount");
    let mounter = temp.executable("fake-mcpfs.sh", FAKE_MOUNTER);
    let mount_root = temp.path("caller/mount");
    std::fs::create_dir(temp.path("caller")).expect("caller parent");
    let keep = temp.write("caller/keep.txt", "keep");

    let (out, _helpers) = run_with_fake_unmount(&temp, &mounter, &mount_root, "demo://server", "hang", Duration::from_secs(10));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(1),
        "stdout: {}\nstderr: {stderr}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(
        stderr.contains("mount cleanup failed") && stderr.contains("fusermount3"),
        "{stderr}"
    );
    assert!(
        stderr.contains("SIGKILL") && stderr.contains("unmount may be incomplete"),
        "{stderr}"
    );
    assert_eq!(std::fs::read_to_string(keep).expect("the caller's file survives"), "keep");
    assert_group_gone(format!("{mount_root}.unmount-pid"));
    assert_group_gone(format!("{mount_root}.mounter-pid"));
}

#[test]
fn a_mounter_that_ignores_term_is_killed_and_reaped_but_a_complete_cleanup_still_succeeds() {
    let temp = Temp::new("stubborn-mounter");
    let mounter = temp.executable("fake-mcpfs.sh", FAKE_MOUNTER);
    let mount_root = temp.path("mount");

    let (out, _helpers) = run_with_fake_unmount(&temp, &mounter, &mount_root, "demo://ignore-term", "exit", Duration::from_secs(10));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "stdout: {}\nstderr: {stderr}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert_eq!(
        std::fs::read_to_string(format!("{mount_root}.term")).expect("SIGTERM was attempted before SIGKILL"),
        "received"
    );
    assert_group_gone(format!("{mount_root}.unmount-pid"));
    assert_group_gone(format!("{mount_root}.mounter-pid"));
    assert!(!std::path::Path::new(&mount_root).exists(), "the fresh mount root was removed");
}

#[test]
fn a_ready_timeout_stops_its_helpers_and_preserves_the_callers_parent() {
    let temp = Temp::new("ready-timeout");
    let mounter = temp.executable("fake-mcpfs.sh", FAKE_MOUNTER);
    let mount_root = temp.path("caller/mount");
    std::fs::create_dir(temp.path("caller")).expect("caller parent");
    let keep = temp.write("caller/keep.txt", "keep");

    let (out, _helpers) = run_with_fake_unmount(&temp, &mounter, &mount_root, "demo://never-ready", "exit", Duration::from_secs(18));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(1),
        "stdout: {}\nstderr: {stderr}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(stderr.contains("did not appear within 10s"), "{stderr}");
    assert!(!stderr.contains("mount cleanup failed"), "{stderr}");
    assert_eq!(std::fs::read_to_string(keep).expect("the caller's file survives"), "keep");
    assert_group_gone(format!("{mount_root}.unmount-pid"));
    assert_group_gone(format!("{mount_root}.mounter-pid"));
}

fn run_with_mounts(temp: &Temp, mounter: &str, mount_root: &str, uris: &[&str], extra: &[&str]) -> std::process::Output {
    let net = temp.write("net.json", &network());
    let inputs = temp.write("inputs.jsonl", &inputs());
    let mut command = std::process::Command::new(engine());
    let path = path_with_fake_unmount(temp);
    command.env("PATH", path).env("FAKE_UNMOUNT", "exit");
    command.args(["run", &net, "--inputs", &inputs, "--mcpfs", mounter, "--mount-root", mount_root]);
    for uri in uris {
        command.args(["--mount", uri]);
    }
    command.args(extra).output().expect("the run starts")
}

#[test]
fn an_existing_single_mount_root_is_refused_before_the_mounter_starts() {
    let temp = Temp::new("existing-single");
    let mounter = temp.executable("fake-mcpfs.sh", FAKE_MOUNTER);
    let mount_root = temp.path("mount");
    std::fs::create_dir(&mount_root).expect("mount root");
    let keep = temp.write("mount/keep.txt", "keep");

    let out = run_with_mounts(&temp, &mounter, &mount_root, &["demo://record"], &[]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "stdout: {}", String::from_utf8_lossy(&out.stdout));
    assert!(stderr.contains("already exists"), "{stderr}");
    assert!(std::path::Path::new(&mount_root).is_dir(), "the caller's root was removed");
    assert_eq!(std::fs::read_to_string(keep).expect("the caller's file survives"), "keep");
    assert!(
        !std::path::Path::new(&format!("{mount_root}.started")).exists(),
        "the mounter started"
    );
}

#[test]
fn several_mounts_keep_an_existing_parent_and_remove_only_fresh_children() {
    let temp = Temp::new("existing-parent");
    let mounter = temp.executable("fake-mcpfs.sh", FAKE_MOUNTER);
    let mount_root = temp.path("mount");
    std::fs::create_dir_all(temp.path("mount/mcp-9")).expect("mount root and unrelated child");
    let keep = temp.write("mount/keep.txt", "keep");
    let unrelated = temp.write("mount/mcp-9/keep.txt", "unrelated");

    let out = run_with_mounts(&temp, &mounter, &mount_root, &["demo://one", "demo://two"], &[]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "stderr: {stderr}");
    assert!(String::from_utf8_lossy(&out.stdout).contains("\"mount\":\"worked\""));
    assert_eq!(std::fs::read_to_string(keep).expect("the caller's file survives"), "keep");
    assert_eq!(
        std::fs::read_to_string(unrelated).expect("an unrelated child survives"),
        "unrelated"
    );
    assert!(!std::path::Path::new(&temp.path("mount/mcp-0")).exists(), "mcp-0 outlived the run");
    assert!(!std::path::Path::new(&temp.path("mount/mcp-1")).exists(), "mcp-1 outlived the run");
}

#[test]
fn an_existing_multi_mount_child_is_refused_before_any_mounter_starts() {
    let temp = Temp::new("existing-child");
    let mounter = temp.executable("fake-mcpfs.sh", FAKE_MOUNTER);
    let mount_root = temp.path("mount");
    std::fs::create_dir_all(temp.path("mount/mcp-1")).expect("existing child");
    let keep = temp.write("mount/keep.txt", "keep");
    let child_keep = temp.write("mount/mcp-1/keep.txt", "child keep");

    let out = run_with_mounts(&temp, &mounter, &mount_root, &["demo://record", "demo://two"], &[]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "stdout: {}", String::from_utf8_lossy(&out.stdout));
    assert!(stderr.contains("mcp-1") && stderr.contains("already exists"), "{stderr}");
    assert_eq!(std::fs::read_to_string(keep).expect("the caller's file survives"), "keep");
    assert_eq!(
        std::fs::read_to_string(child_keep).expect("the existing child survives"),
        "child keep"
    );
    assert!(
        !std::path::Path::new(&temp.path("mount/mcp-0.started")).exists(),
        "a mounter started"
    );
}

#[test]
fn a_later_mount_failure_removes_only_the_fresh_mount_children() {
    let temp = Temp::new("start-failure");
    let mounter = temp.executable("fake-mcpfs.sh", FAKE_MOUNTER);
    let mount_root = temp.path("mount");
    std::fs::create_dir(&mount_root).expect("mount root");
    let keep = temp.write("mount/keep.txt", "keep");

    let out = run_with_mounts(&temp, &mounter, &mount_root, &["demo://one", "demo://fail"], &[]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "stdout: {}", String::from_utf8_lossy(&out.stdout));
    assert!(stderr.contains("ended before it was ready"), "{stderr}");
    assert_eq!(std::fs::read_to_string(keep).expect("the caller's file survives"), "keep");
    assert!(
        !std::path::Path::new(&temp.path("mount/mcp-0")).exists(),
        "mcp-0 outlived the failure"
    );
    assert!(
        !std::path::Path::new(&temp.path("mount/mcp-1")).exists(),
        "mcp-1 outlived the failure"
    );
    assert_group_gone(temp.path("mount/mcp-0.mounter-pid"));
    assert_group_gone(temp.path("mount/mcp-1.mounter-pid"));
}

#[test]
fn a_failure_after_successful_mounts_removes_only_the_fresh_children() {
    let temp = Temp::new("run-failure");
    let mounter = temp.executable("fake-mcpfs.sh", FAKE_MOUNTER);
    let mount_root = temp.path("mount");
    std::fs::create_dir(&mount_root).expect("mount root");
    let keep = temp.write("mount/keep.txt", "keep");
    let trace = temp.path("missing/trace.json");

    let out = run_with_mounts(&temp, &mounter, &mount_root, &["demo://one", "demo://two"], &["--trace", &trace]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "stdout: {}", String::from_utf8_lossy(&out.stdout));
    assert!(stderr.contains("cannot write") && stderr.contains(&trace), "{stderr}");
    assert_eq!(std::fs::read_to_string(keep).expect("the caller's file survives"), "keep");
    assert!(
        !std::path::Path::new(&temp.path("mount/mcp-0")).exists(),
        "mcp-0 outlived the failure"
    );
    assert!(
        !std::path::Path::new(&temp.path("mount/mcp-1")).exists(),
        "mcp-1 outlived the failure"
    );
    assert_group_gone(temp.path("mount/mcp-0.mounter-pid"));
    assert_group_gone(temp.path("mount/mcp-1.mounter-pid"));
}

/// A run with one mount, ready to start; `extra` goes last.
fn one_mount_command(temp: &Temp, mount_root: &str, extra: &[&str]) -> Command {
    let mounter = temp.executable("fake-mcpfs.sh", FAKE_MOUNTER);
    let net = temp.write("net.json", &network());
    let inputs = temp.write("inputs.jsonl", &inputs());
    let mut command = Command::new(engine());
    command.env("PATH", path_with_fake_unmount(temp)).env("FAKE_UNMOUNT", "exit");
    command.args(["run", &net, "--inputs", &inputs, "--mcpfs", &mounter]);
    command.args(["--mount-root", mount_root, "--mount", "demo://server"]).args(extra);
    command
}

fn assert_mount_gone(mount_root: &str) {
    assert_group_gone(format!("{mount_root}.unmount-pid"));
    assert_group_gone(format!("{mount_root}.mounter-pid"));
    assert!(!std::path::Path::new(mount_root).exists(), "the mount root outlived the run");
}

#[test]
fn a_result_that_cannot_be_written_still_tears_the_mount_down() {
    let temp = Temp::new("result-failure");
    let mount_root = temp.path("mount");
    let result = temp.path("result");
    std::fs::create_dir(&result).expect("a directory where the result should go");
    let command = one_mount_command(&temp, &mount_root, &["--result", &result]);
    let (out, _helpers) = output_with_deadline(command, &mount_root, Duration::from_secs(10));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("cannot write the result"), "{stderr}");
    assert_mount_gone(&mount_root);
}

/// Waits for the engine; one that hangs is killed and fails the test.
fn wait_with_deadline(child: &mut Child, limit: Duration) -> ExitStatus {
    let deadline = Instant::now() + limit;
    loop {
        if let Some(status) = child.try_wait().expect("poll the engine") {
            return status;
        }
        if Instant::now() >= deadline {
            signal_group(child.id(), 9);
            let _ = child.wait();
            panic!("the engine did not return within {}s", limit.as_secs());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Nobody reads the run's stdout: its answers and its result cannot be
/// written, which is an error to report after the cleanup, not a panic.
#[test]
fn a_closed_stdout_still_writes_the_trace_and_tears_the_mount_down() {
    let temp = Temp::new("closed-stdout");
    let mount_root = temp.path("mount");
    let trace = temp.path("trace.json");
    let log = temp.path("stderr.log");
    let mut command = one_mount_command(&temp, &mount_root, &["--trace", &trace, "--result", "-"]);
    command
        .stdout(Stdio::piped())
        .stderr(std::fs::File::create(&log).expect("the log"))
        .process_group(0);
    let mut child = command.spawn().expect("the engine starts");
    let _helpers = HelperCleanup {
        mount_root: mount_root.clone(),
    };
    drop(child.stdout.take());
    let status = wait_with_deadline(&mut child, Duration::from_secs(10));
    let stderr = std::fs::read_to_string(&log).expect("the log");
    assert_eq!(status.code(), Some(1), "{stderr}");
    assert!(
        stderr.contains("cannot write the answers") && stderr.contains("cannot write the result"),
        "{stderr}"
    );
    assert!(std::path::Path::new(&trace).exists(), "the trace was not written: {stderr}");
    assert_mount_gone(&mount_root);
}

/// `2>&1 | head -1`: nobody reads what the run says either. Its messages are
/// lost; its exit code, its trace and its cleanup are not.
#[test]
fn a_closed_stderr_changes_neither_the_exit_code_nor_the_teardown() {
    for (stdout_closed, code) in [(false, 0), (true, 1)] {
        let temp = Temp::new("closed-stderr");
        let mount_root = temp.path("mount");
        let trace = temp.path("trace.json");
        let mut command = one_mount_command(&temp, &mount_root, &["--trace", &trace]);
        command
            .stdout(if stdout_closed { Stdio::piped() } else { Stdio::null() })
            .stderr(Stdio::piped())
            .process_group(0);
        let mut child = command.spawn().expect("the engine starts");
        let _helpers = HelperCleanup {
            mount_root: mount_root.clone(),
        };
        drop(child.stdout.take());
        drop(child.stderr.take());
        let status = wait_with_deadline(&mut child, Duration::from_secs(10));
        assert_eq!(status.code(), Some(code), "stdout closed: {stdout_closed}");
        assert!(std::path::Path::new(&trace).exists(), "the trace was not written");
        assert_mount_gone(&mount_root);
    }
}

/// A run that panics unwinds past its own teardown; the mounts still go.
#[test]
fn a_panic_tears_the_mounts_down() {
    let temp = Temp::new("panic");
    let mounter = temp.executable("fake-mcpfs.sh", FAKE_MOUNTER);
    let mount_root = temp.path("mount");
    let _helpers = HelperCleanup {
        mount_root: mount_root.clone(),
    };
    let started = mounts::start(
        &["demo://server".to_string()],
        std::path::Path::new(&mounter),
        Some(std::path::Path::new(&mount_root)),
    );
    let held = mounts::Held(started.expect("the mount starts"));
    let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let _held = held;
        panic!("the run fails (expected by this test)");
    }));
    assert!(run.is_err());
    assert_group_gone(format!("{mount_root}.mounter-pid"));
    assert!(!std::path::Path::new(&mount_root).exists(), "the mount root outlived the panic");
}

/// A usage error is found before anything starts: there is no mount to leave.
#[test]
fn an_invalid_option_is_refused_before_the_mounter_starts() {
    for option in [["--at-once", "nope"], ["--at-once", "0"], ["--ping", "nope"]] {
        let temp = Temp::new("usage");
        let mount_root = temp.path("mount");
        let command = one_mount_command(&temp, &mount_root, &option);
        let (out, _helpers) = output_with_deadline(command, &mount_root, Duration::from_secs(10));
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{option:?}: {stderr}");
        assert!(stderr.contains("usage:"), "{option:?}: {stderr}");
        assert!(
            !std::path::Path::new(&format!("{mount_root}.mounter-pid")).exists(),
            "{option:?}: the mounter started"
        );
        assert!(
            !std::path::Path::new(&mount_root).exists(),
            "{option:?}: a mount directory was left"
        );
    }
}

#[test]
fn a_missing_mounter_is_refused_before_anything_runs() {
    let temp = Temp::new("missing");
    let net = temp.write("net.json", &network());
    let inputs = temp.write("inputs.jsonl", &inputs());
    let out = std::process::Command::new(engine())
        .args([
            "run",
            &net,
            "--inputs",
            &inputs,
            "--mount",
            "demo://server",
            "--mcpfs",
            "/nonexistent/mcpfs-fusefs",
        ])
        .output()
        .expect("the run starts");
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("mcpfs-fusefs"), "{stderr}");
}

#[test]
fn a_mount_with_peers_is_refused() {
    let temp = Temp::new("peers");
    let net = temp.write("net.json", &network());
    let inputs = temp.write("inputs.jsonl", &inputs());
    let peers = temp.write("peers.json", "{\"peers\":[]}");
    let out = std::process::Command::new(engine())
        .args(["run", &net, "--inputs", &inputs, "--peers", &peers, "--mount", "demo://server"])
        .output()
        .expect("the run starts");
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("another machine"), "{stderr}");
}
