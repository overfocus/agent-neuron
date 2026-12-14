// A run's MCP mounts (docs/MCP-MOUNTS.md, shape A): mcpfs turns an MCP server
// into a read-only directory, and a neuron with that mount's `tools/` on PATH
// calls its tools like commands. The mount lives exactly as long as the run:
// started before the engine starts, torn down after the last program ends.
//
// mcpfs mounts on Linux only; this module does not care, it starts whatever
// mounter it is given and waits for the directory to fill. A host without one
// gets a clear refusal before anything runs.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use crate::host;

/// How long a mount may take to appear: mcpfs processes a server's catalog at
/// mount time, before the first file exists, and one slow server must not hang
/// a run for ever.
const READY: Duration = Duration::from_secs(10);

/// Each teardown phase is bounded: the first wait, the SIGTERM grace and the
/// last SIGKILL reap each get two seconds, for each engine-owned helper.
const HELPER_GRACE: Duration = Duration::from_secs(2);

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

/// A run's mounts, held while it runs. The run takes them back to tear them
/// down and report; dropped still holding them (a panic), it does both itself.
pub struct Held(pub Vec<Mount>);

impl Drop for Held {
    fn drop(&mut self) {
        if let Err(why) = teardown(std::mem::take(&mut self.0)) {
            host::say(&format!("mount cleanup failed: {why}"));
        }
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
                return start_failed(mounts, format!("the mount directory {} could not be created ({e})", dir.display()));
            }
        }
        if let Err(e) = std::fs::create_dir(&dir) {
            return start_failed(mounts, format!("the mount directory {} could not be created ({e})", dir.display()));
        }
        let spawned = host::spawn_group(
            Command::new(mounter)
                .arg("mount")
                .arg(&dir)
                .arg(uri)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::inherit()),
        );
        let child = match spawned {
            Ok(child) => child,
            Err(e) => {
                let mut why = format!(
                    "{} could not start ({e}); a mount needs mcpfs-fusefs on this host (--mcpfs names it)",
                    mounter.display()
                );
                if let Err(e) = std::fs::remove_dir(&dir) {
                    why.push_str(&format!("; the fresh mount directory {} could not be removed ({e})", dir.display()));
                }
                return start_failed(mounts, why);
            }
        };
        let mut mount = Mount { dir, child };
        if let Err(why) = wait_ready(&mut mount) {
            mounts.push(mount);
            return start_failed(mounts, why);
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
            host::leader_reaped(mount.child.id() as i32);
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

fn start_failed(mounts: Vec<Mount>, why: String) -> Result<Vec<Mount>, String> {
    match teardown(mounts) {
        Ok(()) => Err(why),
        Err(cleanup) => Err(format!("{why}; mount cleanup failed: {cleanup}")),
    }
}

/// Wait until the direct child is reaped and its whole process group is gone.
/// A leader can exit while leaving a helper behind, so either fact alone is not
/// enough to call teardown complete. Once both hold, the group's id may be
/// given to anyone: the host's list says whether it is still the engine's.
fn wait_stopped(child: &mut Child, gid: i32, status: &mut Option<ExitStatus>, grace: Duration) -> std::io::Result<bool> {
    let deadline = Instant::now() + grace;
    loop {
        if status.is_none() {
            let reaped = child.try_wait();
            // An error: it is not there to be reaped any more.
            if !matches!(reaped, Ok(None)) {
                host::leader_reaped(gid);
            }
            *status = reaped?;
        }
        if status.is_some() && !host::group_alive(gid) {
            return Ok(true);
        }
        if Instant::now() >= deadline {
            return Ok(false);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Stop one engine-owned helper without ever waiting unboundedly. `first` is
/// the unmount command's working time; a mounter gets zero because its first
/// termination step is SIGTERM once unmount has finished.
fn stop_helper(child: &mut Child, gid: i32, name: &str, dir: &Path, first: Duration) -> Result<ExitStatus, String> {
    let mut status = None;
    if matches!(wait_stopped(child, gid, &mut status, first), Ok(true)) {
        return Ok(status.expect("a stopped helper has a status"));
    }
    if host::group_alive(gid) {
        host::term_group(gid);
    }
    if matches!(wait_stopped(child, gid, &mut status, HELPER_GRACE), Ok(true)) {
        return Ok(status.expect("a stopped helper has a status"));
    }
    if host::group_alive(gid) {
        host::kill_group(gid);
    }
    match wait_stopped(child, gid, &mut status, HELPER_GRACE) {
        Ok(true) => Ok(status.expect("a stopped helper has a status")),
        Ok(false) => Err(format!(
            "{name} for {} was still live or unreaped {}s after SIGKILL; cleanup is incomplete",
            dir.display(),
            HELPER_GRACE.as_secs()
        )),
        Err(e) => Err(format!(
            "{name} for {} could not be reaped after SIGKILL ({e}); cleanup is incomplete",
            dir.display()
        )),
    }
}

/// Unmount, terminate and reap every engine-owned helper, then remove only the
/// fresh mount directory. Cleanup continues after an error so one broken mount
/// cannot leave the others running. A caller-supplied parent is never removed.
/// A signal also kills the mounter and any active unmount through the group
/// registry; the directory is then left for the system's temp cleanup.
pub fn teardown(mounts: Vec<Mount>) -> Result<(), String> {
    let mut failures = Vec::new();
    for mut mount in mounts {
        let mounter_gid = mount.child.id() as i32;
        // A real FUSE mount must be unmounted before its daemon dies, or the
        // kernel keeps the mount point busy and the daemon lingers. The
        // unmount helper gets a group of its own so its children are bounded too.
        let spawned = host::spawn_group(
            Command::new("fusermount3")
                .args(["-u", "--"])
                .arg(&mount.dir)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null()),
        );
        match spawned {
            Ok(mut unmount) => {
                let gid = unmount.id() as i32;
                let stopped = stop_helper(&mut unmount, gid, "fusermount3", &mount.dir, HELPER_GRACE);
                match stopped {
                    Ok(status) if status.success() => {}
                    Ok(status) => failures.push(format!(
                        "fusermount3 for {} ended with {status}; unmount may be incomplete",
                        mount.dir.display()
                    )),
                    Err(why) => failures.push(why),
                }
            }
            // The stand-in lifecycle on a host without FUSE has nothing to
            // unmount. Other spawn failures are real incomplete cleanup.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => failures.push(format!(
                "fusermount3 for {} could not start ({e}); cleanup is incomplete",
                mount.dir.display()
            )),
        }
        if let Err(why) = stop_helper(&mut mount.child, mounter_gid, "the mounter", &mount.dir, Duration::ZERO) {
            failures.push(why);
        }
        if let Err(e) = std::fs::remove_dir_all(&mount.dir) {
            if e.kind() != std::io::ErrorKind::NotFound {
                failures.push(format!(
                    "the fresh mount directory {} could not be removed ({e})",
                    mount.dir.display()
                ));
            }
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(failures.join("; "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn group(program: &str, args: &[&str]) -> Child {
        use std::os::unix::process::CommandExt;
        Command::new(program).args(args).process_group(0).spawn().expect("it starts")
    }

    /// A helper that ended long ago may have passed its id on: what leads that
    /// group now is not the engine's to stop (#67). The number cannot be had on
    /// purpose, so the test gives the stranger's as the helper's.
    #[test]
    fn a_group_that_took_a_gone_helpers_id_is_left_alone() {
        let mut helper = group("/bin/sh", &["-c", "exit 3"]);
        helper.wait().expect("the helper is reaped");
        let mut stranger = group("/bin/sleep", &["30"]);
        let stopped = stop_helper(&mut helper, stranger.id() as i32, "the mounter", Path::new("m"), Duration::ZERO);
        let survived = stranger.try_wait().expect("its state").is_none();
        let _ = stranger.kill();
        let _ = stranger.wait();
        assert!(survived, "a group the engine did not start was signalled");
        assert_eq!(stopped.expect("the helper is stopped").code(), Some(3));
    }

    /// What a gone helper left in its group is stopped all the same.
    #[test]
    fn what_a_gone_helper_left_is_stopped() {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "trap '' TERM; sleep 30 & exit 0"]);
        let mut helper = host::spawn_group(&mut command).expect("the helper starts");
        let gid = helper.id() as i32;
        helper.wait().expect("the helper is reaped");
        assert!(host::group_alive(gid), "it left something");
        let stopped = stop_helper(&mut helper, gid, "the mounter", Path::new("m"), Duration::ZERO);
        let left = host::has_member(gid);
        host::kill_group(gid);
        assert!(stopped.is_ok() && !left, "{stopped:?}, left: {left}");
        let unlisted = (0..100).any(|_| {
            host::sleep_ms(10);
            !host::group_is_listed(gid)
        });
        assert!(unlisted, "its id is still on the list");
    }

    /// A mounter that ends early leaves the list of the engine's groups as it
    /// is reaped, so that nothing signals its id while the rest comes down.
    #[test]
    fn a_mounter_that_ended_early_is_off_the_list() {
        let mut command = Command::new("/bin/sh");
        let child = host::spawn_group(command.args(["-c", "exit 1"])).expect("the mounter starts");
        let gid = child.id() as i32;
        let mut mount = Mount {
            dir: PathBuf::from("/nowhere/mount"),
            child,
        };
        assert!(host::group_is_listed(gid));
        assert!(wait_ready(&mut mount).is_err());
        assert!(!host::group_is_listed(gid));
    }
}
