// Holding a program to its `may` on Linux (SPEC 2.9, decision 0047).
//
// Two mechanisms of the kernel, neither of which needs a right or a package:
//
// - Landlock holds files by path, and keeps signals, `ptrace` and abstract
//   Unix sockets among the processes the program started itself.
// - A seccomp filter holds what Landlock does not see. It refuses what no
//   `may` can name (sockets that are not TCP, io_uring, another process's
//   limits), and stops the program at `connect`, `bind`, `listen`, `chmod` and
//   the setting of file dates. A thread of the engine, the supervisor, then
//   does the call in the program's place, on the program's own socket or file.
//   It copies what the call names and judges its copy, so nothing the
//   program changes meanwhile matters.
//
// Landlock's own network rule is not used: it names a port and no address, so
// a grant of localhost:5432 would be one of port 5432 on every machine.
//
// The restriction is put on between fork and exec: no process of ours stays
// around the program, and its exit, its signals and its pipes are its own.
use std::ffi::{c_char, c_int, c_long, c_ulong, c_void, CString};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

extern "C" {
    fn syscall(n: c_long, ...) -> c_long;
    fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
    fn prctl(option: c_int, ...) -> c_int;
    fn openat(dir: c_int, path: *const c_char, flags: c_int, ...) -> c_int;
    fn connect(fd: c_int, addr: *const c_void, len: u32) -> c_int;
    fn bind(fd: c_int, addr: *const c_void, len: u32) -> c_int;
    fn listen(fd: c_int, backlog: c_int) -> c_int;
    fn getsockopt(fd: c_int, level: c_int, name: c_int, value: *mut c_void, len: *mut u32) -> c_int;
    fn getsockname(fd: c_int, addr: *mut c_void, len: *mut u32) -> c_int;
    fn socketpair(domain: c_int, kind: c_int, protocol: c_int, fds: *mut c_int) -> c_int;
    fn poll(fds: *mut PollFd, n: c_ulong, timeout: c_int) -> c_int;
    fn read(fd: c_int, buf: *mut c_void, n: usize) -> isize;
    fn write(fd: c_int, buf: *const c_void, n: usize) -> isize;
}

// -- The numbers of the kernel ------------------------------------------------

/// System calls with one number on every architecture.
mod same {
    pub const PIDFD_OPEN: i64 = 434;
    pub const OPENAT2: i64 = 437;
    pub const PIDFD_GETFD: i64 = 438;
    pub const LANDLOCK_CREATE_RULESET: i64 = 444;
    pub const LANDLOCK_ADD_RULE: i64 = 445;
    pub const LANDLOCK_RESTRICT_SELF: i64 = 446;
    pub const FCHMODAT2: i64 = 452;
}

#[cfg(target_arch = "aarch64")]
mod nr {
    pub const ARCH: u32 = 0xC000_00B7;
    pub const CONNECT: i64 = 203;
    pub const BIND: i64 = 200;
    pub const LISTEN: i64 = 201;
    pub const SOCKET: i64 = 198;
    pub const SOCKETPAIR: i64 = 199;
    pub const SENDTO: i64 = 206;
    pub const SENDMSG: i64 = 211;
    pub const SENDMMSG: i64 = 269;
    pub const FCHMOD: i64 = 52;
    pub const FCHMODAT: i64 = 53;
    pub const UTIMENSAT: i64 = 88;
    /// `chmod(path, mode)`, which only older architectures have.
    pub const CHMOD: Option<i64> = None;
    pub const PRLIMIT64: i64 = 261;
    pub const PROCESS_VM_READV: i64 = 270;
    pub const SECCOMP: i64 = 277;
    pub const CAPSET: i64 = 91;
    pub const SETSOCKOPT: i64 = 208;
    pub const IOCTL: i64 = 29;
    pub const REFUSED: &[i64] = &[
        54, 55, 5, 6, 7, 14, 15, 16, // chown, xattr
        180, 186, 187, 188, 189, 190, 191, 192, 193, 194, 195, 196, 197, // message queues, semaphores, shared memory
        217, 218, 219, 280, 241, 282, // keys, bpf, perf, userfaultfd
        26, 262, // watching directories, which tells the names in them
    ];
}

#[cfg(target_arch = "x86_64")]
mod nr {
    pub const ARCH: u32 = 0xC000_003E;
    pub const CONNECT: i64 = 42;
    pub const BIND: i64 = 49;
    pub const LISTEN: i64 = 50;
    pub const SOCKET: i64 = 41;
    pub const SOCKETPAIR: i64 = 53;
    pub const SENDTO: i64 = 44;
    pub const SENDMSG: i64 = 46;
    pub const SENDMMSG: i64 = 307;
    pub const FCHMOD: i64 = 91;
    pub const FCHMODAT: i64 = 268;
    pub const UTIMENSAT: i64 = 280;
    pub const CHMOD: Option<i64> = Some(90);
    pub const PRLIMIT64: i64 = 302;
    pub const PROCESS_VM_READV: i64 = 310;
    pub const SECCOMP: i64 = 317;
    pub const CAPSET: i64 = 126;
    pub const SETSOCKOPT: i64 = 54;
    pub const IOCTL: i64 = 16;
    pub const REFUSED: &[i64] = &[
        92, 93, 94, 260, 188, 189, 190, 197, 198, 199, // chown, xattr
        240, 68, 69, 70, 71, 64, 65, 66, 220, 29, 30, 31, 67, // message queues, semaphores, shared memory
        248, 249, 250, 321, 298, 323, // keys, bpf, perf, userfaultfd
        253, 294, 300, // watching directories, which tells the names in them
        132, 235, 261, // the old ways to set a file's dates, which no current C library uses
    ];
}

#[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
compile_error!("holding a program on Linux needs the system call numbers of this architecture (hold.rs)");

const EPERM: i32 = 1;
const EACCES: i32 = 13;
const EFAULT: i32 = 14;
const ENAMETOOLONG: i32 = 36;
const ENOTTY: i32 = 25;
const ENOSYS: i32 = 38;

const O_PATH_CLOEXEC: c_int = 0o10000000 | 0o2000000;
#[cfg(target_arch = "aarch64")]
const O_NOFOLLOW: c_int = 0o100000;
#[cfg(target_arch = "x86_64")]
const O_NOFOLLOW: c_int = 0o400000;

/// Landlock's file rights.
mod fs {
    pub const EXECUTE: u64 = 1;
    pub const WRITE_FILE: u64 = 1 << 1;
    pub const READ_FILE: u64 = 1 << 2;
    pub const READ_DIR: u64 = 1 << 3;
    pub const TRUNCATE: u64 = 1 << 14;
    pub const IOCTL_DEV: u64 = 1 << 15;
    /// Every right of Landlock version 6: what is not granted is refused.
    pub const ALL: u64 = (1 << 16) - 1;
    /// The rights a rule on a file, and not a directory, may name.
    pub const OF_A_FILE: u64 = EXECUTE | WRITE_FILE | READ_FILE | TRUNCATE | IOCTL_DEV;
    pub const READ: u64 = EXECUTE | READ_FILE | READ_DIR;
    /// All but the reads, device ioctls, and making devices.
    pub const WRITE: u64 = ALL & !(READ | IOCTL_DEV | (1 << 6) | (1 << 11));
}

/// What every program may read: where the system keeps its programs and
/// libraries, its TLS configuration and trust roots, the time zone, and the
/// names of this machine.
const SYSTEM: [&str; 15] = [
    "/usr",
    "/bin",
    "/sbin",
    "/lib",
    "/lib64",
    "/etc/ld.so.cache",
    "/etc/ssl",
    "/etc/pki",
    "/etc/ca-certificates",
    "/etc/crypto-policies",
    "/etc/localtime",
    "/etc/hosts",
    "/dev/zero",
    "/dev/random",
    "/dev/urandom",
];

// -- What the kernel reads and writes -----------------------------------------

#[repr(C, packed)]
struct PathRule {
    allowed: u64,
    fd: i32,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct Ins {
    code: u16,
    jt: u8,
    jf: u8,
    k: u32,
}
#[repr(C)]
struct Filter {
    len: u16,
    ins: *const Ins,
}
/// One call the program is stopped at.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Call {
    id: u64,
    pid: u32,
    flags: u32,
    nr: i32,
    arch: u32,
    ip: u64,
    args: [u64; 6],
}
#[repr(C)]
struct Reply {
    id: u64,
    val: i64,
    error: i32,
    flags: u32,
}
#[repr(C)]
struct PollFd {
    fd: c_int,
    events: i16,
    revents: i16,
}
const NOTIF_RECV: u32 = 0xC050_2100;
const NOTIF_SEND: u32 = 0xC018_2101;
const NOTIF_ID_VALID: u32 = 0x4008_2102;

fn errno() -> i32 {
    io::Error::last_os_error().raw_os_error().unwrap_or(EPERM)
}

fn owned(fd: c_long) -> io::Result<OwnedFd> {
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedFd::from_raw_fd(fd as RawFd) })
}

// -- The hold -----------------------------------------------------------------

/// What one neuron's program is held to. Paths are absolute and free of
/// symbolic links, as they were when the neuron was planted.
#[derive(Debug, Default)]
pub struct Hold {
    /// The program itself: it may be started, which is not reading it.
    pub program: PathBuf,
    pub read: Vec<PathBuf>,
    pub write: Vec<PathBuf>,
    /// Loopback ports it may connect to; `None` is any (decision 0050).
    pub connect: Vec<Option<u16>>,
    /// Ports it may listen on, and whether on every address; `None` is any.
    pub listen: Vec<(Option<u16>, bool)>,
    /// What its environment gets, besides what the neuron names.
    pub env: Vec<(String, String)>,
}

/// Can this machine hold a program? Tried on one that does nothing.
pub fn supported() -> Result<(), String> {
    let version = unsafe { syscall(same::LANDLOCK_CREATE_RULESET as c_long, 0usize, 0usize, 1usize) };
    if version < 6 {
        let has = if version < 0 {
            "has no Landlock, or it is switched off".to_string()
        } else {
            format!("has version {version} of Landlock")
        };
        return Err(format!(
            "this kernel {has}: holding a program to its may needs version 6, which came with Linux 6.12 (decision 0047)"
        ));
    }
    let mut c = Command::new("/bin/sh");
    c.args(["-c", ":"]).env_clear();
    Hold::default()
        .on(&mut c)
        .map_err(|e| format!("this machine cannot hold a program to its may ({e})"))?;
    match c.status() {
        // A machine without a shell: the hold was put on before the start failed.
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("this machine cannot hold a program to its may ({e})")),
        Ok(s) if s.success() => Ok(()),
        Ok(s) => Err(format!(
            "this machine cannot hold a program to its may (a shell that does nothing ended with {s})"
        )),
    }
}

impl Hold {
    /// Hold the program `c` will start. For one start: it takes a thread, which
    /// ends with the last process of the program.
    pub fn on(&self, c: &mut Command) -> io::Result<()> {
        c.envs(self.env.iter().map(|(k, v)| (k, v)));
        let rules = self.rules()?;
        let filter = filter();
        let mut pair = [0 as c_int; 2];
        // SOCK_STREAM | SOCK_CLOEXEC
        owned(unsafe { socketpair(1, 1 | 0o2000000, 0, pair.as_mut_ptr()) } as c_long).map(std::mem::forget)?;
        let (ours, theirs) = unsafe { (OwnedFd::from_raw_fd(pair[0]), OwnedFd::from_raw_fd(pair[1])) };
        let judge = Judge {
            write: self.write.clone(),
            connect: self.connect.clone(),
            listen: self.listen.clone(),
        };
        crate::host::spawn_thread("hold", move || {
            if let Some(calls) = listener(&ours) {
                drop(ours);
                supervise(calls, judge);
            }
        })
        .map_err(io::Error::other)?;
        // Between fork and exec: system calls only, and nothing allocated.
        unsafe {
            c.pre_exec(move || {
                let failed = |r: c_long| if r < 0 { Err(io::Error::last_os_error()) } else { Ok(r) };
                // PR_SET_NO_NEW_PRIVS: a setuid program gives no rights any more,
                // and neither does being root.
                failed(prctl(38, 1usize, 0usize, 0usize, 0usize) as c_long)?;
                let (head, none) = ([0x2008_0522u32, 0], [0u32; 6]);
                failed(syscall(nr::CAPSET as c_long, head.as_ptr(), none.as_ptr()))?;
                failed(syscall(same::LANDLOCK_RESTRICT_SELF as c_long, rules.as_raw_fd(), 0usize))?;
                let program = Filter {
                    len: filter.len() as u16,
                    ins: filter.as_ptr(),
                };
                // SECCOMP_SET_MODE_FILTER; NEW_LISTENER, and WAIT_KILLABLE_RECV: a
                // call the supervisor has is ended by a deadly signal alone.
                let calls = failed(syscall(nr::SECCOMP as c_long, 1usize, 8usize | 32, &program as *const Filter))? as c_int;
                // The engine takes its own copy, and this one goes at the exec.
                let said = [std::process::id() as c_int, calls];
                let mut taken = 0u8;
                if write(theirs.as_raw_fd(), said.as_ptr() as *const c_void, 8) != 8
                    || read(theirs.as_raw_fd(), &mut taken as *mut u8 as *mut c_void, 1) != 1
                    || taken != 1
                {
                    return Err(io::Error::from_raw_os_error(EPERM));
                }
                Ok(())
            });
        }
        Ok(())
    }

    /// The Landlock ruleset. Made for every start: a tree that was removed
    /// and made again since the last one is another tree to the kernel.
    fn rules(&self) -> io::Result<OwnedFd> {
        // Files; no network rule; abstract Unix sockets and signals.
        let handled = [fs::ALL, 0, 3];
        let rules = owned(unsafe {
            syscall(
                same::LANDLOCK_CREATE_RULESET as c_long,
                handled.as_ptr(),
                std::mem::size_of_val(&handled),
                0usize,
            )
        })?;
        for path in SYSTEM {
            if let Ok(real) = std::fs::canonicalize(path) {
                grant(&rules, &real, fs::READ)?;
            }
        }
        if let Ok(null) = std::fs::canonicalize("/dev/null") {
            grant(&rules, &null, fs::READ_FILE | fs::WRITE_FILE | fs::TRUNCATE | fs::IOCTL_DEV)?;
        }
        if !self.program.as_os_str().is_empty() {
            grant(&rules, &self.program, fs::EXECUTE)?;
        }
        for path in &self.read {
            grant(&rules, path, fs::READ)?;
        }
        for path in &self.write {
            grant(&rules, path, fs::WRITE)?;
        }
        Ok(rules)
    }
}

/// Grant `rights` on `path` and below. A path that leads through a symbolic
/// link now did not when the neuron was planted: another program put it there,
/// and it grants nothing.
fn grant(rules: &OwnedFd, path: &Path, rights: u64) -> io::Result<()> {
    let named = |e: io::Error| io::Error::new(e.kind(), format!("{}: {}", path.display(), e));
    let c = CString::new(path.as_os_str().as_bytes()).map_err(io::Error::other)?;
    // struct open_how: flags, mode, resolve (RESOLVE_NO_SYMLINKS)
    let how = [O_PATH_CLOEXEC as u64, 0, 4];
    // AT_FDCWD
    let at = owned(unsafe {
        syscall(
            same::OPENAT2 as c_long,
            -100 as c_long,
            c.as_ptr(),
            how.as_ptr(),
            std::mem::size_of_val(&how),
        )
    })
    .map_err(named)?;
    let dir = std::fs::metadata(format!("/proc/self/fd/{}", at.as_raw_fd()))
        .map_err(named)?
        .is_dir();
    let rule = PathRule {
        allowed: if dir { rights } else { rights & fs::OF_A_FILE },
        fd: at.as_raw_fd(),
    };
    // LANDLOCK_RULE_PATH_BENEATH
    let r = unsafe {
        syscall(
            same::LANDLOCK_ADD_RULE as c_long,
            rules.as_raw_fd(),
            1usize,
            &rule as *const PathRule,
            0usize,
        )
    };
    if r != 0 {
        return Err(named(io::Error::last_os_error()));
    }
    Ok(())
}

/// The filter, in the kernel's own small language: a run of tests on the
/// call's number, each with what becomes of the call.
fn filter() -> Vec<Ins> {
    const ALLOW: u32 = 0x7fff_0000;
    const ASK: u32 = 0x7fc0_0000;
    const KILL: u32 = 0x8000_0000;
    let refuse = |e: i32| 0x0005_0000 | e as u32;
    let op = |code, k| Ins { code, jt: 0, jf: 0, k };
    let load = |at| op(0x20, at);
    let arg = |n: u32| op(0x20, 16 + 8 * n);
    let and = |k| op(0x54, k);
    let end = |k| op(0x06, k);
    // Equal: skip `jt` instructions; else skip `jf`.
    let is = |k: u32, jt, jf| Ins { code: 0x15, jt, jf, k };
    // A call of another architecture has other numbers.
    let mut f = vec![load(4), is(nr::ARCH, 1, 0), end(KILL), load(0)];
    if cfg!(target_arch = "x86_64") {
        // x32 calls: the same architecture, with numbers of their own.
        f.extend([
            Ins {
                code: 0x35,
                jt: 0,
                jf: 1,
                k: 0x4000_0000,
            },
            end(refuse(ENOSYS)),
        ]);
    }
    let asked = [
        nr::CONNECT,
        nr::BIND,
        nr::LISTEN,
        nr::FCHMOD,
        nr::FCHMODAT,
        same::FCHMODAT2,
        nr::UTIMENSAT,
    ];
    for n in asked.into_iter().chain(nr::CHMOD) {
        f.extend([is(n as u32, 0, 1), end(ASK)]);
    }
    // setxattrat, removexattrat and file_setattr have one number everywhere.
    for n in nr::REFUSED.iter().copied().chain([463, 466, 469]) {
        f.extend([is(n as u32, 0, 1), end(refuse(EPERM))]);
    }
    // io_uring does what other calls do, past this filter.
    for n in [425, 426, 427] {
        f.extend([is(n, 0, 1), end(refuse(ENOSYS))]);
    }
    // MSG_FASTOPEN makes a connection without `connect`.
    for (n, flags) in [(nr::SENDTO, 3), (nr::SENDMSG, 2), (nr::SENDMMSG, 3)] {
        f.extend([
            is(n as u32, 0, 5),
            arg(flags),
            and(0x2000_0000),
            is(0, 1, 0),
            end(refuse(EPERM)),
            end(ALLOW),
        ]);
    }
    // Socket options that send what goes to an allowed address by another road:
    // a source route, a device. (level, option)
    let roads = [
        (0, 4),
        (0, 50),
        (1, 25),
        (1, 62),
        (41, 6),
        (41, 54),
        (41, 55),
        (41, 57),
        (41, 59),
        (41, 76),
    ];
    for (level, option) in roads {
        f.extend([
            is(nr::SETSOCKOPT as u32, 0, 6),
            arg(1),
            is(level, 0, 3),
            arg(2),
            is(option, 0, 1),
            end(refuse(EPERM)),
            load(0),
        ]);
    }
    // Controls of a file system that change a file open for reading only: its
    // flags, its version, its encryption, making it read-only for good
    // (verity), and all that btrfs has. `cp` goes on without.
    f.extend([
        is(nr::IOCTL as u32, 0, 10),
        arg(1),
        is(0x800c_6613, 7, 0),
        and(0x4000_ff00),
        is(0x4000_6600, 5, 0),
        is(0x4000_7600, 4, 0),
        is(0x4000_5800, 3, 0),
        and(0xff00),
        is(0x9400, 1, 0),
        end(ALLOW),
        end(refuse(ENOTTY)),
    ]);
    // Another process's limits: one on its time ends it.
    f.extend([is(nr::PRLIMIT64 as u32, 0, 4), arg(0), is(0, 1, 0), end(refuse(EPERM)), end(ALLOW)]);
    // A socket is TCP over IPv4 or IPv6 and nothing else.
    f.extend([
        is(nr::SOCKET as u32, 0, 11),
        arg(0),
        is(2, 1, 0),
        is(10, 0, 6),
        arg(1),
        and(0xf),
        is(1, 0, 3),
        arg(2),
        is(0, 2, 0),
        is(6, 1, 0),
        end(refuse(EACCES)),
        end(ALLOW),
    ]);
    // A pair of datagram sockets could send to any Unix socket by its name.
    f.extend([
        is(nr::SOCKETPAIR as u32, 0, 7),
        arg(0),
        is(1, 0, 4),
        arg(1),
        and(0xf),
        is(2, 1, 0),
        end(ALLOW),
        end(refuse(EACCES)),
    ]);
    f.push(end(ALLOW));
    f
}

// -- The supervisor -------------------------------------------------------------

/// The engine's copy of the descriptor the program's calls come in on.
fn listener(ours: &OwnedFd) -> Option<OwnedFd> {
    let mut said = [0 as c_int; 2];
    if unsafe { read(ours.as_raw_fd(), said.as_mut_ptr() as *mut c_void, 8) } != 8 {
        return None; // it never started
    }
    let calls = of(said[0] as u32, said[1] as u64);
    let taken = calls.is_some() as u8;
    unsafe { write(ours.as_raw_fd(), &taken as *const u8 as *const c_void, 1) };
    calls
}

/// A copy of descriptor `fd` of the thread `tid`.
fn of(tid: u32, fd: u64) -> Option<OwnedFd> {
    // PIDFD_THREAD
    let who = owned(unsafe { syscall(same::PIDFD_OPEN as c_long, tid as c_long, 0o200usize) }).ok()?;
    owned(unsafe { syscall(same::PIDFD_GETFD as c_long, who.as_raw_fd(), fd as c_int as c_long, 0usize) }).ok()
}

struct Judge {
    write: Vec<PathBuf>,
    connect: Vec<Option<u16>>,
    listen: Vec<(Option<u16>, bool)>,
}

/// How many connections of one program may be waited for at once beside its
/// other calls. One more is made in line, and only the program waits for it.
const CONNECTING: usize = 32;

fn supervise(calls: OwnedFd, judge: Judge) {
    let (calls, judge, connecting) = (Arc::new(calls), Arc::new(judge), Arc::new(AtomicUsize::new(0)));
    loop {
        let mut p = PollFd {
            fd: calls.as_raw_fd(),
            events: 1,
            revents: 0,
        };
        let n = unsafe { poll(&mut p, 1, -1) };
        if n < 0 && errno() == 4 {
            continue;
        }
        // No call and an end: the last process of the program is gone.
        if n < 0 || p.revents & 1 == 0 {
            return;
        }
        let mut call = Call::default();
        if unsafe { ioctl(calls.as_raw_fd(), NOTIF_RECV as c_ulong, &mut call as *mut Call) } != 0 {
            continue; // the caller was killed meanwhile
        }
        let answer = {
            let (calls, judge) = (calls.clone(), judge.clone());
            move || {
                let error = -judge.call(&calls, &call).err().unwrap_or(0);
                let reply = Reply {
                    id: call.id,
                    val: 0,
                    error,
                    flags: 0,
                };
                unsafe { ioctl(calls.as_raw_fd(), NOTIF_SEND as c_ulong, &reply as *const Reply) };
            }
        };
        // Only a connection may take long.
        if call.nr as i64 == nr::CONNECT && connecting.load(Ordering::SeqCst) < CONNECTING {
            connecting.fetch_add(1, Ordering::SeqCst);
            let (now, inline) = (connecting.clone(), answer.clone());
            let started = crate::host::spawn_thread("hold-connect", move || {
                answer();
                now.fetch_sub(1, Ordering::SeqCst);
            });
            if started.is_err() {
                connecting.fetch_sub(1, Ordering::SeqCst);
                inline();
            }
        } else {
            answer();
        }
    }
}

impl Judge {
    /// Do the call in the program's place, or say with which error it fails.
    fn call(&self, calls: &OwnedFd, call: &Call) -> Result<(), i32> {
        let did = |r: c_long| if r < 0 { Err(errno()) } else { Ok(()) };
        let n = call.nr as i64;
        if ![nr::CONNECT, nr::BIND, nr::LISTEN].contains(&n) {
            return self.change(calls, call);
        }
        let mut addr = [0u8; 128];
        let len = (call.args[2] as u32 as usize).min(addr.len());
        if n != nr::LISTEN {
            copy(call.pid, call.args[1], &mut addr[..len])?;
        }
        let socket = of(call.pid, call.args[0]).ok_or(EPERM)?;
        still(calls, call)?;
        let fd = socket.as_raw_fd();
        if n == nr::CONNECT {
            return match address(&addr[..len]) {
                Some((true, port)) if self.connect.iter().any(|p| p.is_none_or(|p| p == port)) => {
                    did(unsafe { connect(fd, addr.as_ptr() as *const c_void, len as u32) } as c_long)
                }
                _ => Err(EACCES),
            };
        }
        // Port 0 asks for a free one: that is any port.
        let any = self.listen.iter().any(|(p, _)| p.is_none());
        let may = |addr: &[u8]| {
            address(addr).is_some_and(|(loopback, port)| {
                (any && loopback) || (port != 0 && self.listen.iter().any(|(p, every)| *p == Some(port) && (loopback || *every)))
            })
        };
        if n == nr::BIND {
            // With any port, a listener on every address is put on this
            // machine's own: most servers name none, and mean that.
            if any && !may(&addr[..len]) {
                here(fd, &mut addr[..len]);
            }
            return match may(&addr[..len]) {
                true => did(unsafe { bind(fd, addr.as_ptr() as *const c_void, len as u32) } as c_long),
                false => Err(EACCES),
            };
        }
        // A socket that listens without an address is given one, on every
        // address of the machine. What it has cannot change once it has it.
        let mut len = addr.len() as u32;
        did(unsafe { getsockname(fd, addr.as_mut_ptr() as *mut c_void, &mut len) } as c_long)?;
        let end = (len as usize).min(addr.len());
        if any && address(&addr[..end]).is_some_and(|(_, port)| port == 0) && here(fd, &mut addr[..end]) {
            did(unsafe { bind(fd, addr.as_ptr() as *const c_void, len) } as c_long)?;
        }
        match may(&addr[..(len as usize).min(addr.len())]) {
            true => did(unsafe { listen(fd, call.args[1] as c_int) } as c_long),
            false => Err(EACCES),
        }
    }

    /// `chmod` and the setting of dates, by path or by descriptor. The file is
    /// opened here, looked up where it really is, and changed through what
    /// was opened.
    fn change(&self, calls: &OwnedFd, call: &Call) -> Result<(), i32> {
        const AT_FDCWD: i32 = -100;
        const AT_SYMLINK_NOFOLLOW: u64 = 0x100;
        const AT_EMPTY_PATH: u64 = 0x1000;
        let n = call.nr as i64;
        let a = &call.args;
        let dates = n == nr::UTIMENSAT;
        // (directory, path, what to set, flags)
        let (dir, path, what, flags) = if n == nr::FCHMOD {
            (a[0], None, a[1], 0)
        } else if Some(n) == nr::CHMOD {
            (AT_FDCWD as u64, Some(a[0]), a[1], 0)
        } else {
            let flags = if n == nr::FCHMODAT { 0 } else { a[3] };
            (a[0], Some(a[1]).filter(|p| !(dates && *p == 0)), a[2], flags)
        };
        let path = match path {
            None => None,
            Some(at) => {
                let mut text = vec![0u8; 4096];
                let end = copy_text(call.pid, at, &mut text)?;
                text.truncate(end);
                Some(text).filter(|t| !(t.is_empty() && flags & AT_EMPTY_PATH != 0))
            }
        };
        let file = match path {
            None => of(call.pid, dir).ok_or(EPERM)?,
            Some(text) => {
                let base = if text.first() == Some(&b'/') {
                    None
                } else if dir as i32 == AT_FDCWD {
                    let cwd = CString::new(format!("/proc/{}/cwd", call.pid)).map_err(|_| EPERM)?;
                    Some(owned(unsafe { openat(AT_FDCWD, cwd.as_ptr(), O_PATH_CLOEXEC) } as c_long).map_err(|_| EPERM)?)
                } else {
                    Some(of(call.pid, dir).ok_or(EPERM)?)
                };
                let text = CString::new(text).map_err(|_| EPERM)?;
                let nofollow = if flags & AT_SYMLINK_NOFOLLOW != 0 { O_NOFOLLOW } else { 0 };
                let at = base.as_ref().map_or(AT_FDCWD, |b| b.as_raw_fd());
                owned(unsafe { openat(at, text.as_ptr(), O_PATH_CLOEXEC | nofollow) } as c_long)
                    .map_err(|e| e.raw_os_error().unwrap_or(EPERM))?
            }
        };
        let mut times = [0u8; 32];
        if dates && what != 0 {
            copy(call.pid, what, &mut times)?;
        }
        still(calls, call)?;
        let here = format!("/proc/self/fd/{}", file.as_raw_fd());
        let real = std::fs::read_link(&here).map_err(|_| EPERM)?;
        if !self.write.iter().any(|w| real.starts_with(w)) || (!dates && what & 0o6000 != 0) {
            return Err(EPERM);
        }
        let here = CString::new(here).map_err(|_| EPERM)?;
        let r = unsafe {
            if dates {
                let times = if what == 0 { std::ptr::null() } else { times.as_ptr() };
                syscall(nr::UTIMENSAT as c_long, AT_FDCWD as c_long, here.as_ptr(), times, 0usize)
            } else {
                syscall(nr::FCHMODAT as c_long, AT_FDCWD as c_long, here.as_ptr(), what as u32 as c_long)
            }
        };
        if r < 0 {
            return Err(errno());
        }
        Ok(())
    }
}

/// Is the program still in this very call? Its thread's number may have gone to
/// another program, and then what was read and taken is not its own.
fn still(calls: &OwnedFd, call: &Call) -> Result<(), i32> {
    match unsafe { ioctl(calls.as_raw_fd(), NOTIF_ID_VALID as c_ulong, &call.id as *const u64) } {
        0 => Ok(()),
        _ => Err(EPERM),
    }
}

/// Fill `to` from the program's memory.
fn copy(pid: u32, from: u64, to: &mut [u8]) -> Result<(), i32> {
    let ours = [to.as_mut_ptr() as usize, to.len()];
    let theirs = [from as usize, to.len()];
    let n = unsafe {
        syscall(
            nr::PROCESS_VM_READV as c_long,
            pid as c_long,
            ours.as_ptr(),
            1usize,
            theirs.as_ptr(),
            1usize,
            0usize,
        )
    };
    if n == to.len() as c_long {
        Ok(())
    } else {
        Err(EFAULT)
    }
}

/// Copy a text that ends with a zero, and say how long it is. In pieces that
/// cross no page: the memory after the text's end may not be there.
fn copy_text(pid: u32, from: u64, to: &mut [u8]) -> Result<usize, i32> {
    let mut at = 0;
    while at < to.len() {
        let here = from.checked_add(at as u64).ok_or(EFAULT)?;
        let step = (4096 - (here % 4096) as usize).min(to.len() - at);
        copy(pid, here, &mut to[at..at + step])?;
        if let Some(end) = to[at..at + step].iter().position(|b| *b == 0) {
            return Ok(at + end);
        }
        at += step;
    }
    Err(ENAMETOOLONG)
}

/// Whether an address is this machine's own loopback, and its port. `None` for
/// what is not an internet address.
fn address(a: &[u8]) -> Option<(bool, u16)> {
    let port = u16::from_be_bytes([*a.get(2)?, *a.get(3)?]);
    match u16::from_ne_bytes([a[0], a[1]]) {
        2 => Some((a.get(4..8)? == [127, 0, 0, 1], port)),
        10 => {
            let ip: [u8; 16] = a.get(8..24)?.try_into().ok()?;
            let ip = std::net::Ipv6Addr::from(ip);
            Some((
                ip == std::net::Ipv6Addr::LOCALHOST || ip.to_ipv4_mapped() == Some(std::net::Ipv4Addr::LOCALHOST),
                port,
            ))
        }
        _ => None,
    }
}

/// Put an address that is every address of the machine on its loopback, the
/// port as it is. A socket that takes both kinds of address gets 127.0.0.1,
/// which is what `localhost` and `127.0.0.1` both reach. Whether it was one.
fn here(fd: RawFd, a: &mut [u8]) -> bool {
    match (a.len(), a.first_chunk().map(|f| u16::from_ne_bytes(*f))) {
        (8.., Some(2)) if a[4..8] == [0; 4] => a[4..8].copy_from_slice(&[127, 0, 0, 1]),
        (24.., Some(10)) if a[8..24] == [0; 16] => {
            let (mut only, mut len) = (1 as c_int, 4u32);
            // IPPROTO_IPV6, IPV6_V6ONLY
            let r = unsafe { getsockopt(fd, 41, 26, &mut only as *mut c_int as *mut c_void, &mut len) };
            let to = match r == 0 && only == 0 {
                true => std::net::Ipv4Addr::LOCALHOST.to_ipv6_mapped(),
                false => std::net::Ipv6Addr::LOCALHOST,
            };
            a[8..24].copy_from_slice(&to.octets());
        }
        _ => return false,
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How many threads of this process are supervisors.
    fn supervisors() -> usize {
        let threads = std::fs::read_dir("/proc/self/task").expect("threads").flatten();
        threads
            .filter(|t| std::fs::read_to_string(t.path().join("comm")).is_ok_and(|n| n.trim() == "hold"))
            .count()
    }

    /// A supervisor ends with the last process of its program, and also when the
    /// program never started. (Needs a kernel that can hold a program.)
    #[test]
    fn no_supervisor_outlives_its_program() {
        supported().expect("a kernel that can hold a program");
        for name in ["/bin/sh", "/no/such/program"] {
            for _ in 0..20 {
                let mut c = Command::new(name);
                c.args(["-c", ":"]);
                Hold::default().on(&mut c).expect("the hold");
                assert_eq!(c.status().is_ok(), name == "/bin/sh");
            }
        }
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while supervisors() > 0 {
            assert!(std::time::Instant::now() < until, "{} supervisors are left", supervisors());
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
}
