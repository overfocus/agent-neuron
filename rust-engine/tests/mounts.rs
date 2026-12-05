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
    let mounter = temp.write("fake-mcpfs.sh", FAKE_MOUNTER);
    let mut perms = std::fs::metadata(&mounter).expect("metadata").permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&mounter, perms).expect("chmod");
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
