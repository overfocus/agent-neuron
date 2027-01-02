// The real host: processes, pipes, process groups and signals.
//
// LEVEL 0 (SPEC 3.1): one process per call, in its own process group; the
// engine writes one JSON value to stdin and closes it; stdout is read with the
// 1 MiB cap; the call settles 100 ms after the process exits, even if a child
// still holds stdout open (decision 0001, Appendix C); an over-long output
// fails the call, and the group is killed at once.
//
// LEVEL 1 (SPEC 3.2): one long-lived process per neuron. A writer thread sends
// the engine's lines, so a process that never reads its stdin holds nobody up;
// one reader per stream forwards lines, stderr bytes and the process's exit
// into one queue with the time they were read; the engine waits on that queue
// up to its next wake-up. A serve process is noticed as down when it exits
// (after a 100 ms grace, so its last lines are read) or closes stdout.
//
// Everything is the standard library plus `kill`, `pipe`, `read`, `signal` and
// `write` (extern "C", POSIX): each child goes in its own process group at
// spawn (`process_group(0)`, stable on darwin and linux), and a group is
// signalled with `kill(-pgid, sig)`.
use crate::confine::Held;
use crate::json;
use std::collections::HashMap;
use std::io::{Read, Write};
#[cfg(unix)]
use std::os::unix::process::{CommandExt as _, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

/// 1 MiB: a level 0 output or a level 1 line over this fails (SPEC 3.1, 3.2).
pub const CAP: usize = 1_048_576;
/// A call settles this long after its process exits (decision 0001).
pub const SETTLE_MS: u64 = 100;
/// SIGTERM to a group, then SIGKILL 2 s later (SPEC 3.1, 3.2, 6.3).
pub const GRACE_MS: u64 = 2000;
/// The stderr head kept for crash messages (SPEC 6.1 wants the first 500).
pub const STDERR_KEEP: usize = 4096;
/// How long a stream pipe's reader may take nothing before it is cut off, and
/// how long it gets to take the rest once the run is over (SPEC 9.1).
pub const STREAM_GRACE_MS: u64 = 1000;

/// One line on stderr. Unlike `eprintln!` it never panics: what a run says may
/// be lost with its reader (`2>&1 | head -1`), the run and its cleanup not.
pub fn say(line: &str) {
    let _ = writeln!(std::io::stderr(), "{}", line);
}

#[derive(Debug)]
pub enum L0Out {
    /// stdout carried more than 1 MiB.
    Overlong,
    /// stdout carried one JSON value (whitespace around it allowed).
    Answer(json::Value),
    /// stdout was empty or whitespace only.
    Quiet,
    /// stdout was something else; its head, for the `not JSON:` message.
    Junk(String),
    /// non-zero exit: the code and the head of stderr.
    Exit { code: i32, stderr: String },
    /// killed by a signal: its number and the head of stderr.
    Signal { num: i32, stderr: String },
    /// A call carried by a peer whose graph failed as a whole: the composed
    /// neuron's `inner` code (6.1), with the inner cause as its message. Only a
    /// peer's outcome produces this; a local program never does.
    Inner(String),
}

#[derive(Debug)]
pub enum Line {
    Obj(json::Value),
    Text(String),
    Overlong,
}

#[derive(Debug)]
#[allow(dead_code)]
pub enum Ev {
    /// A level 0 program produced its whole outcome. `started` says whether
    /// the call ever began where it ran: a remote outcome that could not
    /// reach its worker, or was refused by it before anything could run,
    /// arrives with `false` (the driver's `run` marks it, 11.3's unstarted
    /// case; finding 8, 0014). A local program always ran.
    /// `used` is what the program said it used, if it was asked (SPEC 10.4):
    /// any JSON value, however the program ended; the engine judges it.
    L0Done {
        l0: usize,
        out: L0Out,
        started: bool,
        used: Option<json::Value>,
    },
    /// A level 1 process wrote one line.
    L1Line { server: usize, gen: usize, line: Line },
    /// A level 1 process's stdout closed (`exited: false`) or the process
    /// exited (`exited: true`, after the settle).
    /// `lost`: the process was on a peer and the connection to it ended, so
    /// nothing is known of the program itself.
    L1Down {
        server: usize,
        gen: usize,
        exited: bool,
        lost: bool,
    },
    /// A serve start the worker could not even take (decision 0013, P1):
    /// unreachable, a handshake mode it does not speak, a spawn it rejected.
    /// The start failure carries the reason the wire gave, so the engine
    /// refuses or restarts for the same reasons a local start would — never
    /// for silence (the start deadline is the last word of a peer that says
    /// nothing at all, finding 5, 0014). `away` says that it was the peer that
    /// could not be reached or stopped answering, not the start that failed.
    ServeStartFailed {
        server: usize,
        gen: usize,
        why: String,
        away: bool,
    },
    /// An http request finished (SPEC 3.3): the engine finds the call by `idx`.
    HttpDone { idx: usize, out: crate::http::HttpOut },
    /// A tick from a side surface (the desk accepted an answer): the engine
    /// reads it when it takes the event.
    Desk,
    /// A live producer's injection (SPEC 4.1, decision 0020): injected when
    /// the engine takes it, at the stamp it was read with.
    Inject(Box<crate::fixture::Input>),
    /// The live producer is done: no injection is still to come (6.2 rule 6).
    InputsClosed,
    /// Nothing happened in the host: something beside the queue is waiting
    /// for the engine (a call or a cancel for a hosted graph, decision 0020),
    /// and this ends the engine's wait so it looks.
    Nudge,
}

impl Ev {
    /// The level 1 process an event is from.
    fn server(&self) -> Option<usize> {
        match self {
            Ev::L1Line { server, .. } | Ev::L1Down { server, .. } | Ev::ServeStartFailed { server, .. } => Some(*server),
            _ => None,
        }
    }
}

pub struct HostMsg {
    pub t: u64,
    pub ev: Ev,
}

struct Shared {
    q: Mutex<Vec<HostMsg>>,
    cv: Condvar,
}

// -- The host clock ----------------------------------------------------------

static HOST_START: OnceLock<Instant> = OnceLock::new();

/// Whole milliseconds since the host was made: the engine's real clock. Every
/// reader thread stamps the events it pushes with this, so an event's time is
/// when it was read, not when the engine got to it.
pub fn clock_ms() -> u64 {
    let start = HOST_START.get_or_init(Instant::now);
    start.elapsed().as_millis() as u64
}

pub fn sleep_ms(ms: u64) {
    thread::sleep(Duration::from_millis(ms));
}

// -- Signals (the same POSIX numbers on darwin and linux) --------------------

const SIGHUP: i32 = 1;
const SIGINT: i32 = 2;
pub const SIGKILL: i32 = 9;
const SIGTERM: i32 = 15;

/// What `signal` takes, and says it was, for a signal that is ignored.
const SIG_IGN: usize = 1;

/// The name of a signal a child died from (SPEC 6.1: the name, never the
/// number). The signals a platform numbers differently are configured here
/// (USR1, USR2, CHLD, CONT, STOP, TSTP, CLD, PROF, WINCH, POLL); the rest are
/// the POSIX numbers on every platform of this engine.
pub fn signal_name(num: i32) -> String {
    #[cfg(target_vendor = "apple")]
    let table: &[(i32, &str)] = &[
        (1, "SIGHUP"),
        (2, "SIGINT"),
        (3, "SIGQUIT"),
        (6, "SIGABRT"),
        (9, "SIGKILL"),
        (13, "SIGPIPE"),
        (14, "SIGALRM"),
        (15, "SIGTERM"),
        (20, "SIGCHLD"),
        (23, "SIGURG"),
        (28, "SIGWINCH"),
        (30, "SIGUSR1"),
        (31, "SIGUSR2"),
    ];
    #[cfg(not(target_vendor = "apple"))]
    let table: &[(i32, &str)] = &[
        (1, "SIGHUP"),
        (2, "SIGINT"),
        (3, "SIGQUIT"),
        (6, "SIGABRT"),
        (9, "SIGKILL"),
        (13, "SIGPIPE"),
        (14, "SIGALRM"),
        (15, "SIGTERM"),
        (10, "SIGUSR1"),
        (12, "SIGUSR2"),
        (16, "SIGSTKFLT"),
        (17, "SIGCHLD"),
        (18, "SIGCONT"),
        (23, "SIGURG"),
        (28, "SIGWINCH"),
    ];
    match table.iter().find(|(n, _)| *n == num) {
        Some((_, name)) => name.to_string(),
        None => format!("SIG{num}"),
    }
}

#[cfg(unix)]
extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
    fn pipe(fds: *mut i32) -> i32;
    fn read(fd: i32, buf: *mut core::ffi::c_void, n: usize) -> isize;
    fn signal(sig: i32, handler: usize) -> usize;
    fn write(fd: i32, buf: *const core::ffi::c_void, n: usize) -> isize;
    fn dup2(from: i32, to: i32) -> i32;
    fn fcntl(fd: i32, cmd: i32, ...) -> i32;
}

/// Off unix (the page host's WebAssembly, decision 0033) there are no processes
/// and no signals: every call fails as the system would refuse it, and the page
/// host never makes one (it runs no process).
#[cfg(not(unix))]
mod no_processes {
    pub unsafe fn kill(_: i32, _: i32) -> i32 {
        -1
    }
    pub unsafe fn pipe(_: *mut i32) -> i32 {
        -1
    }
    pub unsafe fn read(_: i32, _: *mut core::ffi::c_void, _: usize) -> isize {
        -1
    }
    pub unsafe fn signal(_: i32, _: usize) -> usize {
        0
    }
    pub unsafe fn write(_: i32, _: *const core::ffi::c_void, _: usize) -> isize {
        -1
    }
    pub unsafe fn setsockopt(_: i32, _: i32, _: i32, _: *const core::ffi::c_void, _: u32) -> i32 {
        -1
    }
    pub unsafe fn poll(_: *mut super::PollFd, _: super::NfdsT, _: i32) -> i32 {
        -1
    }
    pub unsafe fn ioctl(_: i32, _: core::ffi::c_ulong, _: *mut i32) -> i32 {
        -1
    }
}
#[cfg(not(unix))]
use no_processes::*;

// -- A connection whose far end is gone ---------------------------------------

/// Quiet for this long, the far end of a connection is asked if it is there;
/// then this often, and after this many questions unanswered it is gone.
const PROBE_AFTER_S: i32 = 15;
const PROBE_EVERY_S: i32 = 5;
const PROBES: i32 = 3;

#[cfg(unix)]
extern "C" {
    fn setsockopt(fd: i32, level: i32, name: i32, value: *const core::ffi::c_void, len: u32) -> i32;
}

/// The socket options `watch_the_far_end` sets: (level, name, value), with
/// the numbers of each system's own headers.
#[cfg(target_os = "macos")]
const FAR_END: [(i32, i32, i32); 5] = [
    (0xffff, 0x0008, 1),                               // SO_KEEPALIVE
    (6, 0x10, PROBE_AFTER_S),                          // TCP_KEEPALIVE
    (6, 0x101, PROBE_EVERY_S),                         // TCP_KEEPINTVL
    (6, 0x102, PROBES),                                // TCP_KEEPCNT
    (6, 0x80, PROBE_AFTER_S + PROBE_EVERY_S * PROBES), // TCP_RXT_CONNDROPTIME, in s
];
#[cfg(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64")))]
const FAR_END: [(i32, i32, i32); 5] = [
    (1, 9, 1),                                                // SO_KEEPALIVE
    (6, 4, PROBE_AFTER_S),                                    // TCP_KEEPIDLE
    (6, 5, PROBE_EVERY_S),                                    // TCP_KEEPINTVL
    (6, 6, PROBES),                                           // TCP_KEEPCNT
    (6, 18, (PROBE_AFTER_S + PROBE_EVERY_S * PROBES) * 1000), // TCP_USER_TIMEOUT, in ms
];
#[cfg(not(any(
    target_os = "macos",
    all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64"))
)))]
const FAR_END: [(i32, i32, i32); 0] = [];

/// Have the system close this connection when its far end has vanished (a
/// machine asleep or unplugged, a VPN that went down) without a word, about
/// 30 s after it was last heard: a blocked read then fails. A far end that is
/// there answers by itself, however long its program has nothing to say, and
/// an outage shorter than that goes unnoticed. The last option is the same
/// limit for bytes sent and never acknowledged, which the questions do not
/// cover. An option the system refuses is left as it was.
pub fn watch_the_far_end(sock: &std::net::TcpStream) {
    // Off unix (the page host's WebAssembly build) there is no socket to watch.
    #[cfg(not(unix))]
    let _ = sock;
    #[cfg(unix)]
    use std::os::fd::AsRawFd;
    #[cfg(unix)]
    for (level, name, value) in FAR_END {
        unsafe {
            setsockopt(
                sock.as_raw_fd(),
                level,
                name,
                (&value as *const i32).cast(),
                std::mem::size_of::<i32>() as u32,
            );
        }
    }
}

/// Does the process group have a member, whoever started it? A probe with signal 0 (POSIX).
/// A leader the engine has not reaped yet still counts, and a leftover zombie
/// grandchild can hold the answer true for a moment; both are honest readings
/// of "a live member" for an engine whose monitors reap what they see.
pub fn has_member(gid: i32) -> bool {
    gid > 0 && unsafe { kill(-gid, 0) == 0 }
}

/// SIGTERM to a group of the engine's. One that ended is left alone: its id may
/// be another program's by now.
pub fn term_group(gid: i32) {
    if group_alive(gid) {
        signal_group(gid, SIGTERM);
    }
}

/// SIGKILL to a group of the engine's, by the same rule.
pub fn kill_group(gid: i32) {
    if group_alive(gid) {
        signal_group(gid, SIGKILL);
    }
}

pub fn signal_group(gid: i32, sig: i32) {
    if gid > 0 {
        unsafe { kill(-gid, sig) };
    }
}

// -- The live-group registry: a signal to the CLI kills them all ---------

/// The process groups the engine started that still have a member. A program is
/// started through it, so that none can slip past the end of the engine between
/// its start and its place on the list.
struct Groups {
    started: Mutex<Started>,
    /// Programs start one at a time, where the system needs it (`Turn`).
    turn: Option<Turn>,
}

struct Started {
    live: Vec<i32>,
    /// Programs being started: not on the list yet.
    starting: usize,
    /// The engine is ending: nothing is started any more.
    ending: bool,
}

/// How long the end of the engine waits for a start under way: one can hang, on
/// a dead mount say, and a signal must end the engine all the same.
const STARTING_MS: u64 = 2000;

static GROUPS: Groups = Groups::new(if cfg!(target_os = "macos") { Some(Turn::new(TURN)) } else { None });

/// How long the others wait for one start under way.
const TURN: Duration = Duration::from_millis(1000);

/// One start at a time (#116). macOS makes a pipe and marks it close-on-exec in
/// two steps, so a program started by another thread between them inherits the
/// pipe, and the call it belongs to does not see its input or output end until
/// that program exits. Linux does both in one step.
///
/// A start can hang, on a dead mount say. Once it has been under way for
/// `patience` the others stop waiting for it, all of them at once, and start
/// side by side until it is over: a pipe can leak then, as it could before.
struct Turn {
    patience: Duration,
    /// When the start under way began.
    since: Mutex<Option<Instant>>,
    over: Condvar,
}

impl Turn {
    const fn new(patience: Duration) -> Turn {
        Turn {
            patience,
            since: Mutex::new(None),
            over: Condvar::new(),
        }
    }

    /// Wait for the start under way, then do this one.
    fn take<T>(&self, start: impl FnOnce() -> T) -> T {
        let mut since = self.since.lock().unwrap_or_else(|p| p.into_inner());
        while let Some(begun) = *since {
            let waited = begun.elapsed();
            if waited >= self.patience {
                drop(since);
                return start(); // it hangs: go without a turn
            }
            since = self
                .over
                .wait_timeout(since, self.patience - waited)
                .unwrap_or_else(|p| p.into_inner())
                .0;
        }
        *since = Some(Instant::now());
        drop(since);
        let _ends = TurnEnds(self);
        start()
    }
}

/// The turn ends with the start, however the start ends.
struct TurnEnds<'a>(&'a Turn);

impl Drop for TurnEnds<'_> {
    fn drop(&mut self) {
        *self.0.since.lock().unwrap_or_else(|p| p.into_inner()) = None;
        self.0.over.notify_one();
    }
}

impl Groups {
    const fn new(turn: Option<Turn>) -> Groups {
        Groups {
            started: Mutex::new(Started {
                live: Vec::new(),
                starting: 0,
                ending: false,
            }),
            turn,
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Started> {
        self.started.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Start a program that leads a group of its own, when its turn comes, and
    /// list the group. The list's lock is not held meanwhile. Once the engine is
    /// ending this does not return: the process is about to exit, and its run
    /// has no one to tell.
    fn start(&self, spawn: impl FnOnce() -> std::io::Result<std::process::Child>) -> std::io::Result<std::process::Child> {
        match &self.turn {
            Some(turn) => turn.take(|| self.start_now(spawn)),
            None => self.start_now(spawn),
        }
    }

    fn start_now(&self, spawn: impl FnOnce() -> std::io::Result<std::process::Child>) -> std::io::Result<std::process::Child> {
        loop {
            let mut started = self.lock();
            if !started.ending {
                started.starting += 1;
                break;
            }
            drop(started);
            sleep_ms(1000);
        }
        let child = spawn();
        let mut started = self.lock();
        started.starting -= 1;
        if let Ok(child) = &child {
            started.live.push(child.id() as i32);
        }
        child
    }

    /// Kill every group, and what was being started as well. For the end of
    /// the process: nothing starts after it.
    fn end(&self) {
        let deadline = clock_ms() + STARTING_MS;
        loop {
            let (live, starting) = {
                let mut started = self.lock();
                started.ending = true;
                (started.live.clone(), started.starting)
            };
            for gid in live {
                signal_group(gid, SIGKILL);
            }
            if starting == 0 || clock_ms() >= deadline {
                return;
            }
            sleep_ms(5);
        }
    }
}

/// The process's stdout, for its one user: what anything else prints from now
/// on goes to stderr.
#[cfg(unix)]
pub fn take_stdout() -> std::io::Result<std::fs::File> {
    use std::os::fd::AsFd;
    let own = std::io::stdout().as_fd().try_clone_to_owned()?;
    if unsafe { dup2(2, 1) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(own.into())
}
#[cfg(not(unix))]
pub fn take_stdout() -> std::io::Result<std::fs::File> {
    Err(std::io::ErrorKind::Unsupported.into())
}

/// Start a program in a process group of its own, which the end of the engine
/// kills with the others.
pub fn spawn_group(c: &mut std::process::Command) -> std::io::Result<std::process::Child> {
    #[cfg(unix)]
    return GROUPS.start(|| c.process_group(0).spawn());
    #[cfg(not(unix))]
    GROUPS.start(|| c.spawn())
}

fn unregister_group(gid: i32) {
    GROUPS.lock().live.retain(|g| *g != gid);
}

/// The leader of a group was reaped: the group leaves the list once nobody is
/// left of it. Its id cannot be given to another process while it has a
/// member, so it is watched closely and dropped soon after the last one went.
pub fn leader_reaped(gid: i32) {
    if group_alive(gid) {
        // Should the thread not start, the group stays listed: better a stale
        // id than members that nothing would end.
        let _ = thread::Builder::new().name("group-watch".into()).spawn(move || {
            while has_member(gid) {
                sleep_ms(20);
            }
            unregister_group(gid);
        });
        return;
    }
    unregister_group(gid);
}

/// Is the group on the list, for the tests of who takes it off?
#[cfg(test)]
pub fn group_is_listed(gid: i32) -> bool {
    GROUPS.lock().live.contains(&gid)
}

/// Does a group the engine started still have a member? A group that ended has
/// left the list, whoever has its id by now: that one is not the engine's to
/// wait for or to signal.
pub fn group_alive(gid: i32) -> bool {
    GROUPS.lock().live.contains(&gid) && has_member(gid)
}

/// Every live group the process still knows of, killed at once: the MCP
/// server's stdin-EOF exit uses it (a client gone mid-run leaves no programs
/// behind, and the polite `end_run` discipline needs a process to keep
/// waiting — there is none after the exit). A group already reaped is a
/// no-op, the way `kill_group` reads dead ids. Nothing can be started after it
/// (a thread that tries waits for ever), so the caller must exit at once.
pub fn kill_live_groups() {
    GROUPS.end();
}

// -- The self-pipe signal teardown (SIGINT, SIGTERM, SIGHUP: decision 0001) --

static SIGNAL_WRITE: AtomicI32 = AtomicI32::new(-1);

/// One handler for SIGINT, SIGTERM and SIGHUP: it writes the signal's number
/// into a pipe (all it may do safely); a thread then kills every registered
/// group and leaves, so an interrupted run leaves no programs behind.
pub fn install_signal_teardown() {
    let mut fds = [0i32; 2];
    if unsafe { pipe(fds.as_mut_ptr()) } != 0 {
        return; // without a pipe, the default disposition ends us cleanly
    }
    let (read_fd, write_fd) = (fds[0], fds[1]);
    // The thread first: handlers with nobody reading their pipe would swallow
    // an interrupt. Refused, the default dispositions stay and end us cleanly.
    let started = start_thread("signal-teardown", move || {
        let mut buf = [0u8; 1];
        let n = unsafe { read(read_fd, buf.as_mut_ptr() as *mut core::ffi::c_void, 1) };
        if n < 1 {
            return;
        }
        GROUPS.end();
        // A machine started for the run costs money until it is stopped.
        crate::machines::end();
        // A hangup ends with the status it always had in a shell.
        std::process::exit(if i32::from(buf[0]) == SIGHUP { 129 } else { 130 });
    });
    if started.is_err() {
        return;
    }
    SIGNAL_WRITE.store(write_fd, Ordering::SeqCst);
    extern "C" fn handler(sig: i32) {
        let fd = SIGNAL_WRITE.load(Ordering::SeqCst);
        if fd >= 0 {
            unsafe { write(fd, [sig as u8].as_ptr() as *const core::ffi::c_void, 1) };
        }
    }
    unsafe {
        let handler = handler as extern "C" fn(i32) as usize;
        signal(SIGINT, handler);
        signal(SIGTERM, handler);
        // Closing the terminal sends SIGHUP. A run started with it ignored
        // (`nohup`) is meant to outlive that, and is never without its
        // protection in between.
        if signal(SIGHUP, SIG_IGN) != SIG_IGN {
            signal(SIGHUP, handler);
        }
    }
}

// -- Spawning ----------------------------------------------------------------

/// Directories a run's mounts put before the engine's PATH (docs/MCP-MOUNTS.md):
/// a mounted MCP server's `tools/` is where its commands live. Empty unless the
/// run started a mount, so a plain run's PATH is exactly the engine's, which
/// SPEC 2.4 passes and nothing else about the environment changes.
static EXTRA_PATH: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

pub fn grant_path(dir: PathBuf) {
    if let Ok(mut list) = EXTRA_PATH.lock() {
        list.push(dir);
    }
}

/// The first executable named `name` in the run's mounted tool directories.
fn resolve_on_extra_path(name: &str) -> Option<PathBuf> {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    let list = EXTRA_PATH.lock().ok()?;
    for dir in list.iter() {
        let candidate = dir.join(name);
        let executable = std::fs::metadata(&candidate)
            .map(|meta| {
                #[cfg(unix)]
                return meta.is_file() && meta.permissions().mode() & 0o111 != 0;
                #[cfg(not(unix))]
                meta.is_file()
            })
            .unwrap_or(false);
        if executable {
            return Some(candidate);
        }
    }
    None
}

/// Descriptor 3 is where a program says what it used (SPEC 3.1), so in the
/// engine it must be nothing: the copy made for a program between fork and exec
/// would close whatever else has that number, the pipe on which a failed start
/// is reported among them. Taken at the engine's start, when it is free.
pub fn keep_third() {
    #[cfg(unix)]
    {
        static ONCE: std::sync::Once = std::sync::Once::new();
        const F_GETFD: i32 = 1;
        const F_SETFD: i32 = 2;
        const FD_CLOEXEC: i32 = 1;
        ONCE.call_once(|| unsafe {
            if fcntl(3, F_GETFD) >= 0 {
                return; // whoever started the engine left it open: it stays so
            }
            let Ok(null) = std::fs::File::open("/dev/null") else { return };
            if null.as_raw_fd() == 3 {
                std::mem::forget(null);
            } else if dup2(null.as_raw_fd(), 3) == 3 {
                fcntl(3, F_SETFD, FD_CLOEXEC);
            }
        });
    }
}

/// The most a program may write about what it used.
const CLAIM_CAP: usize = 4096;

/// What a program wrote on descriptor 3, its first `CLAIM_CAP` bytes and one:
/// one JSON value, or nothing.
fn claimed(said: &[u8]) -> Option<json::Value> {
    (said.len() <= CLAIM_CAP).then(|| json_of(said)).flatten()
}

/// One program: argument 0 on `PATH` unless it contains `/` (then relative to
/// the program's working directory), a minimal environment (`PATH` and only
/// the neuron's named variables, a name the engine lacks stays unset), the
/// working directory, and its own process group (SPEC 2.3, 2.4, 3.1).
fn spawn(
    held: &Held,
    cwd: Option<&Path>,
    env_names: &[String],
    settings: &[(String, String)],
    third: Option<&std::io::PipeWriter>,
) -> std::io::Result<std::process::Child> {
    let cmd = &held.cmd;
    let Some(name) = cmd.first() else {
        return Err(std::io::Error::other("an empty command"));
    };
    // Said by name: the system's own error is the one of a missing program.
    if let Some(dir) = cwd.filter(|d| !d.as_os_str().is_empty() && !d.is_dir()) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("no working directory {}", dir.display()),
        ));
    }
    // A relative executable is relative to the program's working directory
    // (2.3); on darwin the spawn's own chdir around the exec, so the engine
    // resolves it against the cwd itself and passes an absolute path. A bare
    // name resolves on the run's own PATH — the engine's, with a mount's
    // tools/ in front (docs/MCP-MOUNTS.md) — because the child's PATH is not
    // what the spawn searches.
    let absolute = if !name.contains('/') {
        resolve_on_extra_path(name).unwrap_or_else(|| Path::new(name).to_path_buf())
    } else {
        match cwd {
            Some(dir) if !Path::new(name).is_absolute() => dir.join(name),
            _ => Path::new(name).to_path_buf(),
        }
    };
    let mut c = std::process::Command::new(absolute);
    c.args(&cmd[1..]);
    if let Some(dir) = cwd {
        c.current_dir(dir);
    }
    c.env_clear();
    let mut path = std::ffi::OsString::new();
    if let Ok(list) = EXTRA_PATH.lock() {
        for dir in list.iter() {
            path.push(dir);
            path.push(":");
        }
    }
    if let Some(engine_path) = std::env::var_os("PATH") {
        path.push(engine_path);
    }
    if !path.is_empty() {
        c.env("PATH", path);
    }
    for env_name in env_names {
        if let Some(value) = crate::settings::given(env_name, env_names, settings) {
            c.env(env_name, value);
        }
    }
    c.stdin(std::process::Stdio::piped());
    c.stdout(std::process::Stdio::piped());
    c.stderr(std::process::Stdio::piped());
    #[cfg(unix)]
    if let Some(third) = third {
        let fd = third.as_raw_fd();
        // Between fork and exec: one system call. The copy survives the exec.
        unsafe {
            c.pre_exec(move || match dup2(fd, 3) {
                3 => Ok(()),
                _ => Err(std::io::Error::last_os_error()),
            });
        }
    }
    #[cfg(not(unix))]
    let _ = third;
    // Last: what holds the program (decision 0047) is put on what is above.
    held.on(&mut c)?;
    spawn_group(&mut c)
}

/// The level 0 outcome of a status, the stdout bytes and an over-long mark:
/// an over-long output first, then a signal, then the code, then what stdout
/// was (SPEC 3.1, 6.1). A failure carries the stderr head; the engine trims
/// its message to 500 characters.
pub fn outcome_of(status: &std::process::ExitStatus, data: &[u8], over: bool, stderr: &str) -> L0Out {
    if over {
        return L0Out::Overlong;
    }
    #[cfg(unix)]
    if let Some(num) = status.signal() {
        return L0Out::Signal {
            num,
            stderr: stderr.to_string(),
        };
    }
    let code = status.code().unwrap_or(1);
    if code != 0 {
        return L0Out::Exit {
            code,
            stderr: stderr.to_string(),
        };
    }
    if data.iter().all(json::is_space) {
        return L0Out::Quiet;
    }
    match json_of(data) {
        Some(v) => L0Out::Answer(v),
        None => {
            let text: String = String::from_utf8_lossy(data).chars().take(2000).collect();
            L0Out::Junk(text)
        }
    }
}

/// The JSON value a program wrote. Bytes that are not UTF-8 are not JSON text
/// (SPEC 3.1, 3.2): never repaired, or the engine would answer what the
/// program did not say. Only a message about junk shows them replaced.
fn json_of(bytes: &[u8]) -> Option<json::Value> {
    json::parse(std::str::from_utf8(bytes).ok()?).ok()
}

// -- A stream's shared head (a cap) -------------------------------------------

struct Head {
    data: Vec<u8>,
    over: bool,
}

fn new_head() -> Arc<Mutex<Head>> {
    Arc::new(Mutex::new(Head {
        data: Vec::new(),
        over: false,
    }))
}

// -- Reading a process's streams to its settle (issue #100) --------------------

#[repr(C)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}

#[cfg(target_os = "linux")]
type NfdsT = core::ffi::c_ulong;
#[cfg(not(target_os = "linux"))]
type NfdsT = core::ffi::c_uint;

#[cfg(target_os = "linux")]
const FIONREAD: core::ffi::c_ulong = 0x541B;
#[cfg(not(target_os = "linux"))]
const FIONREAD: core::ffi::c_ulong = 0x4004_667F; // _IOR('f', 127, int)

const POLLIN: i16 = 0x1;

#[cfg(unix)]
extern "C" {
    fn poll(fds: *mut PollFd, nfds: NfdsT, timeout: i32) -> i32;
    fn ioctl(fd: i32, request: core::ffi::c_ulong, ...) -> i32;
}

/// A stream's descriptor: the system's on unix; off unix (decision 0033) no
/// stream is ever read, and `poll` and `ioctl` fail as `no_processes` says.
#[cfg(unix)]
use std::os::fd::AsRawFd as Fd;
#[cfg(not(unix))]
trait Fd {
    fn as_raw_fd(&self) -> i32 {
        -1
    }
}
#[cfg(not(unix))]
impl<T> Fd for T {}

/// When a process exited, and how many of its stream readers are not done
/// yet. The wait thread delivers the outcome only once every reader is done,
/// so what a program wrote before it exited is never lost to a reader that
/// was not scheduled in time (issue #100).
struct Settle {
    state: Mutex<(Option<Instant>, usize)>,
    cv: Condvar,
}

impl Settle {
    fn new(readers: usize) -> Arc<Settle> {
        Arc::new(Settle {
            state: Mutex::new((None, readers)),
            cv: Condvar::new(),
        })
    }

    fn exit_at(&self) -> Option<Instant> {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).0
    }

    /// The process exited (its leader was reaped) now.
    fn exited(&self) {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        s.0.get_or_insert_with(Instant::now);
        self.cv.notify_all();
    }

    /// One reader is done: it reached the end of its stream, or took
    /// everything the pipe held when the settle ended.
    fn reader_done(&self) {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        s.1 = s.1.saturating_sub(1);
        self.cv.notify_all();
    }

    /// Wait for every reader, then for the end of the settle after the exit:
    /// the outcome is whole and its moment is the one decision 0001 gives.
    fn wait(&self) {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        while s.1 > 0 {
            s = self.cv.wait(s).unwrap_or_else(|e| e.into_inner());
        }
        let at = s.0;
        drop(s);
        if let Some(at) = at {
            let settle = Duration::from_millis(SETTLE_MS);
            let gone = at.elapsed();
            if gone < settle {
                thread::sleep(settle - gone);
            }
        }
    }
}

/// How a stream reader ended.
#[derive(PartialEq, Debug)]
enum ReadEnd {
    /// The stream closed: nobody holds it any more.
    Closed,
    /// The settle after the exit ended with the stream still held open (a
    /// child of the program has it): what the pipe held then was taken.
    Settled,
}

/// Read `f` to its end, handing each chunk to `take`; or, when the process
/// has exited and the settle is over while something still holds the stream,
/// take exactly what the pipe holds at that moment and stop. A program's own
/// bytes are all in the pipe once it has exited, so none is lost however late
/// this thread runs; what a child writes after the settle is not read.
///
/// The wait in `poll` is one settle long, so the reader always sees the exit
/// before the settle after it has ended.
fn read_settled<R: Read + Fd>(f: &mut R, settle: &Settle, take: &mut dyn FnMut(&[u8])) -> ReadEnd {
    let fd = f.as_raw_fd();
    let mut buf = [0u8; 8192];
    loop {
        let wait_ms = match settle.exit_at() {
            None => SETTLE_MS,
            Some(at) => {
                let gone = at.elapsed().as_millis() as u64;
                if gone >= SETTLE_MS {
                    break;
                }
                SETTLE_MS - gone
            }
        };
        let mut pfd = PollFd {
            fd,
            events: POLLIN,
            revents: 0,
        };
        let r = unsafe { poll(&mut pfd, 1, wait_ms as i32) };
        if r < 0 {
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return ReadEnd::Closed;
        }
        if r == 0 {
            continue; // the wait ended: look at the exit again
        }
        match f.read(&mut buf) {
            Ok(0) => return ReadEnd::Closed,
            Ok(n) => take(&buf[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return ReadEnd::Closed,
        }
    }
    // The settle is over and the stream is still held: take what is there.
    let mut left: i32 = 0;
    if unsafe { ioctl(fd, FIONREAD, &mut left as *mut i32) } != 0 {
        left = 0;
    }
    let mut left = left.max(0) as usize;
    while left > 0 {
        let want = left.min(buf.len());
        match f.read(&mut buf[..want]) {
            Ok(0) => return ReadEnd::Closed,
            Ok(n) => {
                take(&buf[..n]);
                left -= n;
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    ReadEnd::Settled
}

/// A stderr head kept to `STDERR_KEEP` bytes, read to the settle.
fn read_stderr_head<R: Read + Fd>(f: &mut R, settle: &Settle, head: &Mutex<Vec<u8>>) {
    let mut room = STDERR_KEEP;
    read_settled(f, settle, &mut |chunk| {
        if room == 0 {
            return; // logs nobody reads again
        }
        if let Ok(mut h) = head.lock() {
            h.extend_from_slice(&chunk[..chunk.len().min(room)]);
        }
        room = room.saturating_sub(chunk.len());
    });
}

/// Start a thread, the door of every thread a call needs (the host's and the
/// peers'; a few elsewhere start their own, and each handles a refusal there).
/// An `Err` is the system refusing (a limit on a process's threads): the caller
/// decides what that ends. A test can make a thread of a name be refused.
fn start_thread(name: &str, f: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
    #[cfg(test)]
    let refused = refusal::get();
    #[cfg(test)]
    if refused == name {
        return Err(std::io::Error::other("refused for a test"));
    }
    let builder = thread::Builder::new().name(name.into());
    #[cfg(test)]
    let f = move || {
        refusal::set(refused); // the threads it starts are refused as its own would be
        f()
    };
    builder.spawn(f).map(|_| ())
}

/// The refusal of a thread by name, for a test: held by the thread that set it
/// and inherited by the threads started through `start_thread`, so tests that
/// share a process never see each other's.
#[cfg(test)]
pub mod refusal {
    use std::cell::Cell;
    thread_local! {
        static NAME: Cell<&'static str> = const { Cell::new("") };
    }
    pub fn get() -> &'static str {
        NAME.with(|n| n.get())
    }
    pub fn set(name: &'static str) {
        NAME.with(|n| n.set(name));
    }
    /// Refuse the threads called `name` until the guard drops.
    pub fn refuse(name: &'static str) -> Guard {
        set(name);
        Guard
    }
    pub struct Guard;
    impl Drop for Guard {
        fn drop(&mut self) {
            set("");
        }
    }
}

/// A thread that waits for the work it will be handed. The program's pipes
/// exist only after the program does, so a call takes every thread first,
/// starts the program, and sends each its pipe: a refused thread then ends the
/// call before anything ran, and dropping the sender ends the others.
fn park<T: Send + 'static>(name: &str, f: impl FnOnce(T) + Send + 'static) -> Result<std::sync::mpsc::Sender<T>, String> {
    let (tx, rx) = std::sync::mpsc::channel::<T>();
    spawn_thread(name, move || {
        if let Ok(work) = rx.recv() {
            f(work);
        }
    })?;
    Ok(tx)
}

// -- The host ----------------------------------------------------------------

/// The process layer under the engine's loop: it starts every process, reads
/// every stream, and delivers what happened with the time it was read.
pub struct Host {
    shared: Arc<Shared>,
    /// Level 1 processes by (node, generation): the writer of stdin, the head
    /// of stderr, and whether the process has exited (the monitor's word).
    serves: HashMap<(usize, usize), Serve>,
    /// The process group of each level 0 call, by the engine's `l0` index.
    l0s: HashMap<usize, i32>,
}

struct Serve {
    tx: Option<std::sync::mpsc::Sender<WriteMsg>>,
    stderr: Arc<Mutex<Vec<u8>>>,
    exited: Arc<AtomicBool>,
}

enum WriteMsg {
    Line(String),
    Close,
}

fn push_ev(shared: &Arc<Shared>, ev: Ev) {
    if let Ok(mut q) = shared.q.lock() {
        q.push(HostMsg { t: clock_ms(), ev });
        shared.cv.notify_all();
    }
}

/// A handle a side thread (an http request, the desk) holds: it posts events
/// into the engine's queue, stamped when they were posted, and wakes the
/// engine's wait.
#[derive(Clone)]
pub struct Post {
    shared: Arc<Shared>,
}

impl Post {
    /// Post one event now; the engine reads it at its next pump.
    pub fn post(&self, ev: Ev) {
        push_ev(&self.shared, ev);
    }
}

/// A named thread, so a panic names its work. The system may refuse one (a
/// limit on a process's threads): the `Err` says so, and the caller ends what
/// the thread was for, with an error, rather than leave anyone waiting.
pub fn spawn_thread(name: &str, f: impl FnOnce() + Send + 'static) -> Result<(), String> {
    start_thread(name, f).map_err(|e| format!("the system refused a thread: {} ({})", name, e))
}

/// One line, plus its newline, to a process's stdin, if the pipe is open:
/// `true` when the line is safely written and flushed.
fn write_stdin(stdin: &mut Option<std::process::ChildStdin>, bytes: &[u8]) -> bool {
    let Some(f) = stdin.as_mut() else { return true }; // closed: the lines are lost, not errors
    let ok = f.write_all(bytes).and_then(|_| f.write_all(b"\n")).and_then(|_| f.flush()).is_ok();
    if !ok {
        *stdin = None;
    }
    ok
}

/// One level 1 line, framed and read: a JSON object with a string `type` is a
/// protocol object; anything else is other text (junk at the engine, SPEC 3.2).
fn push_line(shared: &Arc<Shared>, node: usize, gen: usize, bytes: &[u8]) {
    let line = match bytes.last() {
        Some(b'\r') => &bytes[..bytes.len() - 1],
        _ => bytes,
    };
    if line.is_empty() {
        return; // a blank line is ignored
    }
    let protocol = json_of(line).filter(|v| v.is_obj() && v.get("type").and_then(|t| t.as_str()).is_some());
    let line = match protocol {
        Some(v) => Line::Obj(v),
        None => Line::Text(String::from_utf8_lossy(line).to_string()),
    };
    push_ev(shared, Ev::L1Line { server: node, gen, line });
}

impl Default for Host {
    fn default() -> Self {
        Self::new()
    }
}

impl Host {
    /// A handle for side threads (the http client, the desk): they post their
    /// events into this engine's queue.
    pub fn post_handle(&self) -> Post {
        Post {
            shared: self.shared.clone(),
        }
    }

    pub fn new() -> Host {
        HOST_START.get_or_init(Instant::now);
        Host {
            shared: Arc::new(Shared {
                q: Mutex::new(Vec::new()),
                cv: Condvar::new(),
            }),
            serves: HashMap::new(),
            l0s: HashMap::new(),
        }
    }

    /// An event as if it had been read at `t`.
    #[cfg(test)]
    pub fn push_at(&self, t: u64, ev: Ev) {
        self.shared.q.lock().expect("the queue").push(HostMsg { t, ev });
    }

    /// The next event: one already queued whose time is before the absolute
    /// due time `t`, else a wait for one until `t`. `None` means the wake-up
    /// at `t` is due and nothing arrived before it; a `t` of `None` waits
    /// until one event arrives, however long.
    pub fn pump(&self, t: Option<u64>) -> Option<HostMsg> {
        self.pump_to(t, None)
    }

    /// `pump`, when the wake-up at `t` ends a wait: the outcome waited for
    /// (`ends_it`) goes first if it was read at `t` itself (SPEC 6.2 rule 7).
    /// That instant is a whole millisecond, so the wait lasts until it is
    /// over. Anything else read at `t` goes after the wake-up, which was set
    /// before (rule 1).
    pub fn pump_to(&self, t: Option<u64>, ends_it: Option<&dyn Fn(&Ev) -> bool>) -> Option<HostMsg> {
        let mut q = self.shared.q.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            let Some(t) = t else {
                if !q.is_empty() {
                    return Some(q.remove(0));
                }
                q = self.shared.cv.wait(q).unwrap_or_else(|e| e.into_inner());
                continue;
            };
            if q.first().is_some_and(|m| m.t < t) {
                return Some(q.remove(0));
            }
            if let Some(ends_it) = ends_it {
                let tied = q.iter().take_while(|m| m.t == t);
                if let Some(m) = tied.clone().find(|m| ends_it(&m.ev)) {
                    // What one process said is taken in the order it said it.
                    let from = m.ev.server();
                    let first = tied
                        .clone()
                        .position(|o| std::ptr::eq(o, m) || (from.is_some() && o.ev.server() == from));
                    return first.map(|i| q.remove(i));
                }
            }
            // Events are stamped under the lock held here: none can still
            // come with a time before `now`.
            let now = clock_ms();
            let over = if ends_it.is_some() { t + 1 } else { t };
            if now >= over {
                return None;
            }
            q = self
                .shared
                .cv
                .wait_timeout(q, Duration::from_millis(over - now))
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    // -- Level 0 (SPEC 3.1) --------------------------------------------------

    /// Start one level 0 program for the call the engine indexes at `l0`:
    /// spawn it in its own group, write the input to stdin and close it in a
    /// thread of its own (a program that never reads holds nobody up), read
    /// stdout with the 1 MiB cap, and settle 100 ms after
    /// the process exits before the whole outcome is delivered (decision
    /// 0001). `Ok(gid)` is the process group; a spawn failure is the error
    /// text (an `exit 127:` at once, Appendix C). Its four threads (stdin,
    /// stdout, stderr, the wait) are all taken before the program starts, so a
    /// thread the system refuses is that `Err` and nothing runs.
    pub fn l0_begin(
        &mut self,
        l0: usize,
        cmd: &Held,
        cwd: Option<&Path>,
        env_names: &[String],
        settings: &[(String, String)],
        input: &[u8],
    ) -> Result<i32, String> {
        // Every thread the call needs is taken before the program starts: a
        // thread the system refuses then ends the call with nothing run, and
        // never leaves a program whose outcome nobody would report (#111). The
        // threads wait for their pipes; a spawn that fails drops the senders
        // and they end.
        let head = new_head();
        let stderr_head = Arc::new(Mutex::new(Vec::new()));
        let settle = Settle::new(if cmd.claims { 3 } else { 2 });
        // The input is always written by a thread of its own, never by the
        // caller: a pipe holds as little as 512 bytes on macOS, so even a short
        // input can block on a program that does not read, and the caller is
        // the engine's thread, which fires the timeouts.
        let stdin_thread = {
            let input = input.to_vec();
            park("l0-stdin", move |stdin: std::process::ChildStdin| {
                let mut stdin = stdin;
                let _ = stdin.write_all(&input);
                drop(stdin); // closing ends the one JSON value
            })?
        };
        let reader_events = self.shared.clone();
        let (head_reader, settle_out) = (head.clone(), settle.clone());
        let read_thread = park("l0-read", move |stdout: std::process::ChildStdout| {
            #[cfg(test)]
            if l0 == probe::LATE_READER {
                sleep_ms(3 * SETTLE_MS); // a reader the system did not schedule in time
            }
            let mut f = stdout;
            let head = head_reader;
            let mut over_reported = false;
            read_settled(&mut f, &settle_out, &mut |chunk| {
                let n = chunk.len();
                let mut h = head.lock().unwrap_or_else(|e| e.into_inner());
                if h.over {
                    return; // the tail is dropped; only the drain runs
                }
                if h.data.len() + n > CAP {
                    let room = CAP - h.data.len();
                    h.data.extend_from_slice(&chunk[..room.min(n)]);
                    h.over = true;
                    drop(h);
                    // The over-long cut reports at once: the engine kills
                    // the group now, whatever the process does after it
                    // wrote (6.3, 3.1).
                    if !over_reported {
                        over_reported = true;
                        push_ev(
                            &reader_events,
                            Ev::L0Done {
                                l0,
                                out: L0Out::Overlong,
                                started: true,
                                used: None,
                            },
                        );
                    }
                } else {
                    h.data.extend_from_slice(chunk);
                }
            });
            settle_out.reader_done();
        })?;
        let (stderr_reader, settle_err) = (stderr_head.clone(), settle.clone());
        let stderr_thread = park("l0-stderr", move |stderrf: std::process::ChildStderr| {
            let mut f = stderrf;
            read_stderr_head(&mut f, &settle_err, &stderr_reader);
            settle_err.reader_done();
        })?;
        // Read while the program runs, as the others are: a pipe nobody reads
        // would stop a program that writes much, and its answer with it.
        let said = Arc::new(Mutex::new(Vec::new()));
        let claim_thread = match cmd.claims {
            true => {
                let (said, settle_claim) = (said.clone(), settle.clone());
                Some(park("l0-claim", move |from: std::io::PipeReader| {
                    let mut from = from;
                    read_settled(&mut from, &settle_claim, &mut |chunk| {
                        let mut said = said.lock().unwrap_or_else(|e| e.into_inner());
                        let room = (CLAIM_CAP + 1).saturating_sub(said.len());
                        said.extend_from_slice(&chunk[..chunk.len().min(room)]);
                    });
                    settle_claim.reader_done();
                })?)
            }
            false => None,
        };
        let monitor = self.shared.clone();
        let wait_thread = park("l0-wait", move |(child, gid): (std::process::Child, i32)| {
            let mut child = child;
            let status = child.wait();
            leader_reaped(gid);
            settle.exited();
            settle.wait();
            let (data, over) = match head.lock() {
                Ok(h) => (h.data.clone(), h.over),
                Err(_) => (Vec::new(), false),
            };
            let stderr = match stderr_head.lock() {
                Ok(h) => String::from_utf8_lossy(&h).to_string(),
                Err(_) => String::new(),
            };
            let out = match status {
                Ok(st) => outcome_of(&st, &data, over, &stderr),
                Err(e) => L0Out::Exit {
                    code: 127,
                    stderr: e.to_string(),
                },
            };
            let said = said.lock().unwrap_or_else(|e| e.into_inner());
            let used = claimed(&said);
            drop(said);
            push_ev(
                &monitor,
                Ev::L0Done {
                    l0,
                    out,
                    started: true,
                    used,
                },
            );
        })?;
        let (claim, third) = match cmd.claims {
            true => {
                keep_third();
                let (r, w) = std::io::pipe().map_err(|e| format!("no pipe for what the program used ({e})"))?;
                (Some(r), Some(w))
            }
            false => (None, None),
        };
        let mut child = spawn(cmd, cwd, env_names, settings, third.as_ref()).map_err(|e| e.to_string())?;
        drop(third);
        let gid = child.id() as i32;
        self.l0s.insert(l0, gid);
        let _ = stdin_thread.send(child.stdin.take().expect("piped stdin"));
        // The threads are parked and alive: a send fails only for a thread
        // that panicked, whose call the engine's timeout then ends.
        let _ = read_thread.send(child.stdout.take().expect("piped stdout"));
        let _ = stderr_thread.send(child.stderr.take().expect("piped stderr"));
        if let (Some(thread), Some(claim)) = (claim_thread, claim) {
            let _ = thread.send(claim);
        }
        let _ = wait_thread.send((child, gid));
        Ok(gid)
    }

    pub fn l0_gid(&self, l0: usize) -> Option<i32> {
        self.l0s.get(&l0).copied()
    }

    /// The group of a level 0 call matters again only if the engine signals
    /// it; the monitor thread owns the child and stays until the exit.
    pub fn l0_forget(&mut self, l0: usize) {
        self.l0s.remove(&l0);
    }

    // -- Level 1 (SPEC 3.2) --------------------------------------------------

    /// Start one long-lived process: spawn it in its own group, write the
    /// `hello` line, and read its stdout as protocol lines and its stderr as
    /// logs. `Ok(gid)` is the process group; a spawn failure the reason.
    #[allow(clippy::too_many_arguments)]
    pub fn l1_begin(
        &mut self,
        node: usize,
        gen: usize,
        hello: &str,
        cmd: &Held,
        cwd: Option<&Path>,
        env_names: &[String],
        settings: &[(String, String)],
    ) -> Result<i32, String> {
        // Every thread is taken before the program starts, as in `l0_begin`.
        let (tx, rx) = std::sync::mpsc::channel::<WriteMsg>();
        let stderr_head: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));
        let exited = Arc::new(AtomicBool::new(false));
        let hello = hello.to_string();
        let write_thread = park("l1-write", move |stdin: std::process::ChildStdin| {
            let mut stdin = Some(stdin);
            let _ = write_stdin(&mut stdin, hello.as_bytes());
            for m in rx {
                match m {
                    WriteMsg::Line(line) => {
                        if !write_stdin(&mut stdin, line.as_bytes()) {
                            // A broken pipe (the process closed or died): the
                            // engine's steps stay right; these lines are lost
                            // to a process that cannot read.
                            stdin = None;
                        }
                    }
                    WriteMsg::Close => {
                        // Closing stdin is the shutdown (SPEC 3.2).
                        stdin.take();
                    }
                }
            }
        })?;
        let reader = self.shared.clone();
        let settle = Settle::new(2);
        let (settle_out, exited_reader) = (settle.clone(), exited.clone());
        let read_thread = park("l1-read", move |stdout: std::process::ChildStdout| {
            let mut f = stdout;
            let mut line: Vec<u8> = Vec::new();
            let mut drain = false; // after an over-long line: skip to the newline
            let end = read_settled(&mut f, &settle_out, &mut |chunk| {
                for &b in chunk {
                    if drain {
                        if b == b'\n' {
                            drain = false;
                            line.clear();
                        }
                        continue;
                    }
                    if b == b'\n' {
                        push_line(&reader, node, gen, &line);
                        line.clear();
                        continue;
                    }
                    if line.len() >= CAP {
                        // The line is past the cap with no end in sight: one
                        // over-long line marks it, and the tail's bytes are
                        // dropped.
                        push_ev(
                            &reader,
                            Ev::L1Line {
                                server: node,
                                gen,
                                line: Line::Overlong,
                            },
                        );
                        drain = true;
                        line.clear();
                        continue;
                    }
                    line.push(b);
                }
            });
            if !line.is_empty() && !drain {
                push_line(&reader, node, gen, &line);
            }
            // Every line is pushed before the monitor may report the exit.
            settle_out.reader_done();
            if end == ReadEnd::Settled {
                return; // the process exited: the monitor reports it
            }
            // The stdout is closed; the process may still live (a helper
            // holding the stream open). The engine hears it after a settle,
            // but only when the monitor has not already reported the exit: its
            // event carries the settled truth.
            for _ in 0..(SETTLE_MS / 10) {
                sleep_ms(10);
                if exited_reader.load(Ordering::SeqCst) {
                    return;
                }
            }
            push_ev(
                &reader,
                Ev::L1Down {
                    server: node,
                    gen,
                    exited: false,
                    lost: false,
                },
            );
        })?;
        let (settle_err, head_writer) = (settle.clone(), stderr_head.clone());
        let stderr_thread = park("l1-stderr", move |stderrf: std::process::ChildStderr| {
            let mut f = stderrf;
            read_stderr_head(&mut f, &settle_err, &head_writer);
            settle_err.reader_done();
        })?;
        let monitor = self.shared.clone();
        let exited_wait = exited.clone();
        let wait_thread = park("l1-wait", move |(child, gid): (std::process::Child, i32)| {
            let mut child = child;
            let _ = child.wait();
            leader_reaped(gid);
            exited_wait.store(true, Ordering::SeqCst);
            settle.exited();
            // The last lines are read (and pushed) before the exit is.
            settle.wait();
            push_ev(
                &monitor,
                Ev::L1Down {
                    server: node,
                    gen,
                    exited: true,
                    lost: false,
                },
            );
        })?;
        let mut child = spawn(cmd, cwd, env_names, settings, None).map_err(|e| e.to_string())?;
        let gid = child.id() as i32;
        self.serves.insert(
            (node, gen),
            Serve {
                tx: Some(tx),
                stderr: stderr_head,
                exited,
            },
        );
        let _ = write_thread.send(child.stdin.take().expect("piped stdin"));
        let _ = read_thread.send(child.stdout.take().expect("piped stdout"));
        let _ = stderr_thread.send(child.stderr.take().expect("piped stderr"));
        let _ = wait_thread.send((child, gid));
        Ok(gid)
    }

    /// Write one line to a level 1 process's stdin: never a blocking step.
    pub fn l1_send(&mut self, node: usize, gen: usize, line: String) {
        if let Some(s) = self.serves.get(&(node, gen)) {
            if let Some(tx) = &s.tx {
                let _ = tx.send(WriteMsg::Line(line));
            }
        }
    }

    /// The `shutdown` of SPEC 3.2: stdin is closed; the process exits.
    pub fn l1_close(&mut self, node: usize, gen: usize) {
        if let Some(s) = self.serves.get_mut(&(node, gen)) {
            if let Some(tx) = s.tx.take() {
                let _ = tx.send(WriteMsg::Close);
            }
        }
    }

    /// The head of stderr a level 1 process has written, for a crash message.
    pub fn l1_stderr_head(&self, node: usize, gen: usize) -> String {
        match self.serves.get(&(node, gen)) {
            Some(s) => {
                let buf = s.stderr.lock().unwrap_or_else(|e| e.into_inner());
                String::from_utf8_lossy(&buf).to_string()
            }
            None => String::new(),
        }
    }

    /// Has the process of (node, gen) already exited, by the monitor's word?
    /// The engine reads it to know who is still of the process group.
    pub fn l1_exited(&self, node: usize, gen: usize) -> bool {
        self.serves
            .get(&(node, gen))
            .map(|s| s.exited.load(Ordering::SeqCst))
            .unwrap_or(true)
    }

    /// The end of a run (Appendix C): stdin closed (by the caller); then, for
    /// every process still of a group, SIGTERM after 2 s and SIGKILL 2 s
    /// later, silently; the host returns after the processes are gone.
    pub fn end_run(&mut self, serve_gids: &[i32]) {
        // The shutdown of 3.2 works like this: the stdin is closed and the
        // processes have the 2 s to end on their own; what stays after that
        // gets the term, and what stays after 2 s more, the kill.
        let mut alive: Vec<i32> = serve_gids.iter().copied().filter(|g| group_alive(*g)).collect();
        let deadline = clock_ms() + GRACE_MS;
        while clock_ms() < deadline && !alive.is_empty() {
            sleep_ms(50);
            alive = alive.iter().copied().filter(|g| group_alive(*g)).collect();
        }
        if !alive.is_empty() {
            for gid in &alive {
                term_group(*gid);
            }
        }
        // The kill 2 s later for whatever remains (a group member may ignore
        // the term; the leader ends with the rest of the group).
        let deadline = clock_ms() + GRACE_MS;
        alive.retain(|gid| group_alive(*gid));
        while clock_ms() < deadline && !alive.is_empty() {
            sleep_ms(50);
            alive = alive.iter().copied().filter(|g| group_alive(*g)).collect();
        }
        for gid in &alive {
            kill_group(*gid);
        }
        // A SIGKILL group is gone almost at once; a bounded wait keeps the
        // promise that the run returns after the processes are gone.
        for _ in 0..50 {
            alive.retain(|gid| group_alive(*gid));
            if alive.is_empty() {
                break;
            }
            sleep_ms(100);
        }
    }

    /// A run the engine refused before it started the work: term everything
    /// at once (no notes: nothing was reported), kill what stays.
    pub fn end_refused(&mut self, gids: &[i32]) {
        let mine: Vec<i32> = gids.iter().copied().filter(|g| group_alive(*g)).collect();
        if mine.is_empty() {
            return;
        }
        for gid in &mine {
            term_group(*gid);
        }
        sleep_ms(500);
        for gid in &mine {
            if group_alive(*gid) {
                kill_group(*gid);
            }
        }
        sleep_ms(200);
    }
}

#[cfg(test)]
mod probe {
    use super::*;

    /// A program whose start is under way as the engine ends is killed too, and
    /// none is started after that (#66). The list is the test's own, or the
    /// other tests' programs would end with it.
    #[test]
    fn the_end_of_the_engine_waits_for_a_start_under_way() {
        let groups: &'static Groups = Box::leak(Box::new(Groups::new(None)));
        let sleep = || std::process::Command::new("/bin/sleep").arg("30").process_group(0).spawn();
        let (spawned, is_spawned) = std::sync::mpsc::channel();
        let starter = thread::spawn(move || {
            groups.start(|| {
                let child = sleep();
                // Started, and not on the list yet: the engine ends here.
                spawned.send(()).expect("the test waits");
                sleep_ms(300);
                child
            })
        });
        is_spawned.recv().expect("a start");
        groups.end();
        let mut child = starter.join().expect("the starter").expect("sleep starts");
        let gid = child.id() as i32;
        let listed = groups.lock().live.contains(&gid);
        let killed = (0..100).any(|_| {
            sleep_ms(10);
            matches!(child.try_wait(), Ok(Some(_)))
        });
        let _ = child.kill();
        let _ = child.wait();
        assert!(listed && killed, "listed {listed}, killed {killed}");

        let (asked, later) = std::sync::mpsc::channel();
        thread::spawn(move || {
            groups.start(|| {
                let _ = asked.send(());
                Err(std::io::Error::other("the test starts nothing more"))
            })
        });
        assert!(later.recv_timeout(Duration::from_millis(200)).is_err(), "a start after the end");
    }

    /// The engine's own starts take turns where a pipe can leak, and only there.
    #[test]
    fn the_engine_takes_turns_on_macos() {
        assert_eq!(GROUPS.turn.is_some(), cfg!(target_os = "macos"));
    }

    /// Threads that start programs at once do it one at a time (#116): no start
    /// runs while another has made its pipes and not yet closed them to others.
    #[test]
    fn starts_take_turns() {
        let groups: &'static Groups = Box::leak(Box::new(Groups::new(Some(Turn::new(Duration::from_secs(60))))));
        let busy: &'static AtomicI32 = Box::leak(Box::new(AtomicI32::new(0)));
        let starters: Vec<_> = (0..12)
            .map(|_| {
                thread::spawn(move || {
                    let mut others = 0;
                    let _ = groups.start(|| {
                        others = busy.fetch_add(1, Ordering::SeqCst);
                        sleep_ms(10);
                        busy.fetch_sub(1, Ordering::SeqCst);
                        Err(std::io::Error::other("the test starts nothing"))
                    });
                    others
                })
            })
            .collect();
        for s in starters {
            assert_eq!(s.join().expect("a starter"), 0, "another start was under way");
        }
    }

    /// A start that hangs holds the others up for one `TURN` in all, not one
    /// each, and they take turns again once it is over.
    #[test]
    fn a_start_that_hangs_does_not_hold_up_the_others() {
        let turn: &'static Turn = Box::leak(Box::new(Turn::new(TURN)));
        let (begun, is_begun) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel::<()>();
        let hung = thread::spawn(move || {
            turn.take(|| {
                begun.send(()).expect("the test waits");
                let _ = released.recv();
            })
        });
        is_begun.recv().expect("a start");
        let t = Instant::now();
        for _ in 0..5 {
            turn.take(|| ());
        }
        let took = t.elapsed();
        assert!(took < 3 * TURN, "five starts took {took:?}");
        assert!(turn.since.lock().expect("the turn").is_some(), "the hung start still has its turn");
        drop(release);
        hung.join().expect("the hung start");
        assert!(turn.since.lock().expect("the turn").is_none(), "its turn is over");
    }

    /// A start that hangs does not hold up the end of the engine for good.
    #[test]
    fn the_end_of_the_engine_does_not_wait_for_ever() {
        let groups: &'static Groups = Box::leak(Box::new(Groups::new(None)));
        let (spawned, is_spawned) = std::sync::mpsc::channel();
        thread::spawn(move || {
            groups.start(|| {
                spawned.send(()).expect("the test waits");
                sleep_ms(60_000);
                Err(std::io::Error::other("never"))
            })
        });
        is_spawned.recv().expect("a start");
        let before = clock_ms();
        groups.end();
        let took = clock_ms() - before;
        assert!((STARTING_MS..STARTING_MS + 1500).contains(&took), "{took} ms");
    }

    /// Every option of `watch_the_far_end` is one this system takes, and reads
    /// back as it was set. (What the system then does with a far end that
    /// vanished needs a network to lose: loopback always answers.)
    #[test]
    fn the_far_end_of_a_connection_is_watched() {
        use std::os::fd::AsRawFd;
        extern "C" {
            fn getsockopt(fd: i32, level: i32, name: i32, value: *mut core::ffi::c_void, len: *mut u32) -> i32;
        }
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a listener");
        let sock = std::net::TcpStream::connect(listener.local_addr().expect("its address")).expect("a connection");
        watch_the_far_end(&sock);
        for (level, name, want) in FAR_END {
            let (mut got, mut len) = (0i32, 4u32);
            let ok = unsafe { getsockopt(sock.as_raw_fd(), level, name, (&mut got as *mut i32).cast(), &mut len) };
            assert_eq!(ok, 0, "option {name:#x}: {}", std::io::Error::last_os_error());
            // A flag reads back as any value but 0.
            assert!(got == want || (want == 1 && got != 0), "option {name:#x}: {got}, not {want}");
        }
    }

    /// A program that ended leaves the list of groups, at either level, and its
    /// id is never signalled again.
    #[test]
    fn a_program_that_ended_is_off_the_list() {
        let cmd: Vec<String> = ["/bin/sh", "-c", "exit 0"].map(String::from).to_vec();
        let mut h = Host::new();
        let l0 = h.l0_begin(0, &Held::free(cmd.clone()), None, &[], &[], b"1").expect("it starts");
        let l1 = h.l1_begin(0, 1, "{}", &Held::free(cmd.clone()), None, &[], &[]).expect("it starts");
        for gid in [l0, l1] {
            let off = (0..300).any(|_| {
                sleep_ms(10);
                !group_is_listed(gid)
            });
            assert!(off, "{gid} is still listed");
        }
    }

    /// The real host's level 0 round trip on one call of `echo`, asserted so
    /// a spawning failure names itself here and not hidden in a run.
    #[test]
    fn l0_echo_round_trip() {
        let input = b"{\"n\": 1}";
        let dir = std::env::temp_dir().to_string_lossy().to_string();
        let cases: Vec<(&str, Vec<String>)> = vec![
            (
                "no cwd",
                vec!["/bin/sh".into(), "-c".into(), "read -r x; echo \"{\\\"o\\\": $x}\"".into()],
            ),
            ("with cwd", vec!["/bin/sh".into(), "-c".into(), "echo '{\"o\": \"cwd-ok\"}'".into()]),
        ];
        for (what, cmd) in cases {
            let mut h = Host::new();
            let with_dir = what.starts_with("with");
            let cwd = if with_dir {
                Some(std::path::PathBuf::from(dir.clone()))
            } else {
                None
            };
            let gid = h
                .l0_begin(0, &Held::free(cmd.clone()), cwd.as_deref(), &[], &[], input)
                .expect("the call starts");
            let _ = gid;
            let Some(m) = h.pump(Some(clock_ms() + 5000)) else {
                panic!("{}: no outcome in 5 s", what);
            };
            match m.ev {
                Ev::L0Done { l0: 0, out, .. } => match out {
                    L0Out::Answer(_) => {
                        // (the answer's shape is the probe's own business)
                    }
                    L0Out::Junk(text) => panic!("{}: junk: {}", what, text),
                    L0Out::Exit { code, stderr } => panic!("{}: exit {}: {}", what, code, stderr),
                    L0Out::Signal { num, stderr } => panic!("{}: signal {}: {}", what, num, stderr),
                    L0Out::Overlong => panic!("{}: overlong", what),
                    other => panic!("{}: quiet {:?}", what, other),
                },
                other => panic!("wrong ev: {:?}", other),
            }
        }
    }

    /// The call whose stdout reader starts three settles late.
    pub(super) const LATE_READER: usize = 999_999;

    /// Issue #100, made sure of: a reader that runs only after the settle
    /// still takes what the program wrote before it exited.
    #[test]
    fn a_late_reader_still_takes_the_answer() {
        let cmd: Vec<String> = ["/bin/sh", "-c", "echo '{\"n\": 1}'"].map(String::from).to_vec();
        let mut h = Host::new();
        h.l0_begin(LATE_READER, &Held::free(cmd.clone()), None, &[], &[], b"1")
            .expect("it starts");
        let m = h.pump(Some(clock_ms() + 5000)).expect("an outcome");
        match m.ev {
            Ev::L0Done { out: L0Out::Answer(_), .. } => {}
            other => panic!("wrong ev: {other:?}"),
        }
    }

    /// A child that keeps stdout open does not hold the call: it settles about
    /// one settle after the program exits, with what the program wrote.
    #[test]
    fn a_child_holding_stdout_does_not_hold_the_call() {
        let cmd: Vec<String> = ["/bin/sh", "-c", "(sleep 3; echo late) & echo '{\"n\": 1}'"]
            .map(String::from)
            .to_vec();
        let mut h = Host::new();
        let began = clock_ms();
        h.l0_begin(0, &Held::free(cmd.clone()), None, &[], &[], b"1").expect("it starts");
        let m = h.pump(Some(clock_ms() + 5000)).expect("an outcome");
        let took = clock_ms() - began;
        match m.ev {
            Ev::L0Done { out: L0Out::Answer(_), .. } => {}
            other => panic!("wrong ev: {other:?}"),
        }
        assert!((SETTLE_MS..SETTLE_MS + 1000).contains(&took), "{took} ms");
    }

    /// A level 1 process's last lines are heard before its exit is.
    #[test]
    fn a_serve_process_last_lines_come_before_its_down() {
        let cmd: Vec<String> = ["/bin/sh", "-c", "read -r x; echo one; echo two; exit 0"]
            .map(String::from)
            .to_vec();
        let mut h = Host::new();
        h.l1_begin(0, 1, "{}", &Held::free(cmd.clone()), None, &[], &[]).expect("it starts");
        let mut seen = Vec::new();
        while let Some(m) = h.pump(Some(clock_ms() + 5000)) {
            match m.ev {
                Ev::L1Line { line: Line::Text(t), .. } => seen.push(t),
                Ev::L1Down { exited, .. } => {
                    seen.push(format!("down {exited}"));
                    if exited {
                        break;
                    }
                }
                _ => {}
            }
        }
        assert_eq!(seen.first().map(String::as_str), Some("one"), "{seen:?}");
        assert_eq!(seen.get(1).map(String::as_str), Some("two"), "{seen:?}");
        assert_eq!(seen.last().map(String::as_str), Some("down true"), "{seen:?}");
    }

    /// The instant of a wait's end is a whole millisecond: an outcome read
    /// late in it is in time, and only one read after it is left behind.
    #[test]
    fn a_wait_lasts_to_the_end_of_its_millisecond() {
        for i in 0..200 {
            let host = Host::new();
            let due = clock_ms() + 2;
            let shared = host.shared.clone();
            let spin_to = |t: u64| while clock_ms() < t {};
            let late = thread::spawn(move || {
                spin_to(due);
                let began = Instant::now();
                while began.elapsed() < Duration::from_micros(i * 5) {}
                push_ev(&shared, Ev::Nudge);
            });
            spin_to(due);
            let taken = host.pump_to(Some(due), Some(&|ev| matches!(ev, Ev::Nudge)));
            late.join().expect("the late event");
            match taken {
                Some(m) => assert_eq!(m.t, due),
                None => assert!(host.shared.q.lock().expect("the queue")[0].t > due),
            }
        }
    }
    /// A marker file a program would create, so "no program ran" is seen.
    fn marker(name: &str) -> (std::path::PathBuf, Vec<String>) {
        let path = std::env::temp_dir().join(format!("an-refused-{}-{}", std::process::id(), name));
        let _ = std::fs::remove_file(&path);
        let script = format!("touch {}; cat", path.display());
        (path, ["/bin/sh", "-c", &script].map(String::from).to_vec())
    }

    /// The system refusing any one thread of a level 0 call ends the call with
    /// an error and no program run: not a program whose outcome nobody reports
    /// (#111). The input's writer is one of the threads.
    #[test]
    fn a_refused_thread_ends_a_level_0_call_before_the_program_runs() {
        let input = b"{\"n\": 1}";
        for name in ["l0-stdin", "l0-read", "l0-stderr", "l0-wait"] {
            let (path, cmd) = marker(name);
            let _refuse = refusal::refuse(name);
            let mut h = Host::new();
            let err = h.l0_begin(0, &Held::free(cmd.clone()), None, &[], &[], input).expect_err(name);
            assert!(err.contains("the system refused a thread") && err.contains(name), "{name}: {err}");
            sleep_ms(300);
            assert!(!path.exists(), "{name}: the program ran");
            assert!(h.l0_gid(0).is_none(), "{name}: a group is kept");
        }
    }

    /// The same for the four threads of a level 1 process.
    #[test]
    fn a_refused_thread_ends_a_level_1_start_before_the_program_runs() {
        for name in ["l1-write", "l1-read", "l1-stderr", "l1-wait"] {
            let (path, cmd) = marker(name);
            let _refuse = refusal::refuse(name);
            let mut h = Host::new();
            let err = h.l1_begin(0, 1, "{}", &Held::free(cmd.clone()), None, &[], &[]).expect_err(name);
            assert!(err.contains("the system refused a thread") && err.contains(name), "{name}: {err}");
            sleep_ms(300);
            assert!(!path.exists(), "{name}: the program ran");
            assert!(!h.serves.contains_key(&(0, 1)), "{name}: a serve is kept");
        }
    }

    /// The engine's thread never writes a program's stdin: an input far over
    /// any pipe's size, to a program that never reads, returns at once (a
    /// write on this thread would block it, and with it every timeout).
    #[test]
    fn the_caller_never_writes_stdin() {
        let cmd: Vec<String> = ["/bin/sh", "-c", "exec sleep 3"].map(String::from).to_vec();
        let input = vec![b'x'; 1 << 20];
        let mut h = Host::new();
        let began = Instant::now();
        let gid = h.l0_begin(0, &Held::free(cmd.clone()), None, &[], &[], &input).expect("it starts");
        let took = began.elapsed();
        kill_group(gid);
        assert!(took < Duration::from_secs(1), "l0_begin took {took:?}: it wrote the input itself");
    }
}
