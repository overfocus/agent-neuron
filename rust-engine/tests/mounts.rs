// A run's MCP mounts (docs/MCP-MOUNTS.md, shape A), proved with a stand-in
// mounter: mcpfs itself is Linux-only, so what a mac (or any host) can prove
// is the lifecycle and the delivery — the mounter starts, the mount is waited
// for, its tools/ joins every program's PATH, a neuron calls a mounted tool by
// name, and the mount is torn down at the run's end.
use rust_engine::json;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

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
    fn executable(&self, name: &str, contents: &str) -> String {
        let path = self.write(name, contents);
        let mut perms = std::fs::metadata(&path).expect("metadata").permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&path, perms).expect("chmod");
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
dir="$2"
if [ "$3" = "demo://record" ]; then
  printf started > "$dir.started"
fi
if [ "$3" = "demo://fail" ]; then
  exit 1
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
while :; do sleep 1; done
"#;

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

fn run_with_mounts(temp: &Temp, mounter: &str, mount_root: &str, uris: &[&str], extra: &[&str]) -> std::process::Output {
    let net = temp.write("net.json", &network());
    let inputs = temp.write("inputs.jsonl", &inputs());
    let mut command = std::process::Command::new(engine());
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
