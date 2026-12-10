// A run's MCP mounts (docs/MCP-MOUNTS.md, shape A): mcpfs turns an MCP server
// into a read-only directory, and a neuron with that mount's `tools/` on PATH
// calls its tools like commands. The mount lives exactly as long as the run:
// started before the engine starts, torn down after the last program ends.
//
// mcpfs mounts on Linux only; this module does not care, it starts whatever
// mounter it is given and waits for the directory to fill. A host without one
// gets a clear refusal before anything runs.

use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use crate::host;

/// How long a mount may take to appear: mcpfs processes a server's catalog at
/// mount time, before the first file exists, and one slow server must not hang
/// a run for ever.
const READY: Duration = Duration::from_secs(10);

pub struct Mount {
    dir: PathBuf,
    child: Child,
}

impl Mount {
    /// The directory that goes on PATH: `<mount>/tools`.
    pub fn tools(&self) -> PathBuf {
        self.dir.join("tools")
    }
}

/// Start one mounter per URI and wait until each mount has a directory listing.
/// `root` names the mount point (one URI: the root itself; several: `root/mcp-N`),
/// and the default is a fresh directory under the engine's temp directory.
/// Every mount point must be fresh. With several URIs the root may already
/// exist, but only as the parent of fresh `mcp-N` directories.
pub fn start(uris: &[String], mounter: &Path, root: Option<&Path>) -> Result<Vec<Mount>, String> {
    let dirs: Vec<PathBuf> = (0..uris.len())
        .map(|i| match root {
            Some(root) if uris.len() == 1 => root.to_path_buf(),
            Some(root) => root.join(format!("mcp-{i}")),
            None => std::env::temp_dir().join(format!("agent-neuron-mount-{}-{i}", std::process::id())),
        })
        .collect();
    // Refuse every occupied mount point before starting any mounter. Creating
    // the leaf with create_dir below closes the check/create race.
    for dir in &dirs {
        if dir.exists() {
            return Err(format!(
                "the mount directory {} already exists; use a fresh directory",
                dir.display()
            ));
        }
    }
    let mut mounts: Vec<Mount> = Vec::new();
    for (uri, dir) in uris.iter().zip(dirs) {
        if let Some(parent) = dir.parent() {
            if let Err(e) = std::fs::create_dir_all(parent) {
                teardown(mounts);
                return Err(format!("the mount directory {} could not be created ({e})", dir.display()));
            }
        }
        if let Err(e) = std::fs::create_dir(&dir) {
            teardown(mounts);
            return Err(format!("the mount directory {} could not be created ({e})", dir.display()));
        }
        let spawned = Command::new(mounter)
            .arg("mount")
            .arg(&dir)
            .arg(uri)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .process_group(0)
            .spawn();
        let child = match spawned {
            Ok(child) => child,
            Err(e) => {
                let _ = std::fs::remove_dir(&dir);
                teardown(mounts);
                return Err(format!(
                    "{} could not start ({e}); a mount needs mcpfs-fusefs on this host (--mcpfs names it)",
                    mounter.display()
                ));
            }
        };
        host::register_group(child.id() as i32);
        let mut mount = Mount { dir, child };
        if let Err(why) = wait_ready(&mut mount) {
            teardown(vec![mount]);
            teardown(mounts);
            return Err(why);
        }
        mounts.push(mount);
    }
    Ok(mounts)
}

fn wait_ready(mount: &mut Mount) -> Result<(), String> {
    let deadline = Instant::now() + READY;
    loop {
        let ready = std::fs::read_dir(&mount.dir)
            .map(|mut entries| entries.next().is_some())
            .unwrap_or(false);
        if ready {
            return Ok(());
        }
        if let Ok(Some(status)) = mount.child.try_wait() {
            return Err(format!(
                "the mount of {} ended before it was ready ({status}); the server did not answer",
                mount.dir.display()
            ));
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "the mount of {} did not appear within {}s",
                mount.dir.display(),
                READY.as_secs()
            ));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Unmount, stop the mounter, remove the engine-created directory: on the run's
/// normal end and on its failure. A caller-supplied parent is never removed.
/// A signal kills the mounter through the group registry; the directory is then
/// left for the system's temp cleanup.
pub fn teardown(mounts: Vec<Mount>) {
    for mut mount in mounts {
        host::unregister_group(mount.child.id() as i32);
        // A real FUSE mount must be unmounted before its daemon dies, or the
        // kernel keeps the mount point busy and the daemon lingers.
        let _ = Command::new("fusermount3")
            .args(["-u", "--"])
            .arg(&mount.dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        host::kill_group(mount.child.id() as i32);
        let _ = mount.child.wait();
        let _ = std::fs::remove_dir_all(&mount.dir);
    }
}
