//! A connection to a peer over a command's own input and output (decision
//! 0052): `ssh box neuron-engine peer --stdio`, or whatever else runs a
//! command on a machine. The engine knows the wire and not the command.
//!
//! Both ends of it are joined to a local socket pair here, and the peer code
//! gets a socket as it does for an address. So its timeouts, its cancels and
//! its hang-ups are the same for both, and only this file knows the difference.
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use crate::host;
use crate::machines::Made;

/// The most of one line of a command's stderr that is passed on.
const SAID_MAX: u64 = 2000;
/// How long a worker that is over gets to hand out what it still had to say.
const LAST_WORDS_MS: u64 = 2000;

/// Two connected local sockets. The peer code is written for a `TcpStream`, and
/// what it asks of one (read, write, a timeout, a shutdown, a second handle)
/// any stream socket does.
#[cfg(unix)]
fn pair() -> std::io::Result<(TcpStream, TcpStream)> {
    use std::os::fd::OwnedFd;
    let (a, b) = std::os::unix::net::UnixStream::pair()?;
    Ok((TcpStream::from(OwnedFd::from(a)), TcpStream::from(OwnedFd::from(b))))
}
#[cfg(not(unix))]
fn pair() -> std::io::Result<(TcpStream, TcpStream)> {
    Err(std::io::ErrorKind::Unsupported.into())
}

/// Copy until either side ends, each piece as it comes.
fn carry(from: &mut impl Read, to: &mut impl Write) {
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        match from.read(&mut buf) {
            Ok(0) => return,
            Ok(n) => {
                if to.write_all(&buf[..n]).and_then(|()| to.flush()).is_err() {
                    return;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return,
        }
    }
}

/// How a command ended, for whoever waits for its first word.
#[derive(Clone)]
pub struct Ended(Arc<(Mutex<End>, Condvar)>);

#[derive(Default)]
struct End {
    how: Option<String>,
    said: String,
}

impl Ended {
    fn lock(&self) -> std::sync::MutexGuard<'_, End> {
        self.0 .0.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Why there is no connection, if the command has ended or does so now: its
    /// status and the last thing it said.
    pub fn why(&self, program: &str) -> Option<String> {
        let (end, _) = self
            .0
             .1
            .wait_timeout_while(self.lock(), Duration::from_millis(500), |e| e.how.is_none())
            .unwrap_or_else(|p| p.into_inner());
        let how = end.how.as_ref()?;
        let said = if end.said.is_empty() {
            String::new()
        } else {
            format!(": {}", end.said)
        };
        Some(format!("`{program}` ended ({how}){said}"))
    }
}

/// Start `argv` in `dir` and return the socket its input and output are joined
/// to. Closing the socket ends the command: its input ends, and if that is not
/// enough, its process group is stopped.
///
/// `machine` is the one it leads to, when the run started it.
pub fn open(peer: &str, argv: &[String], dir: &Path, machine: Option<&Made>) -> Result<(TcpStream, Ended), String> {
    let over = || machine.is_some_and(Made::is_over);
    if over() {
        return Err("its machine was stopped".into());
    }
    let (program, args) = argv.split_first().ok_or("`through` names no command")?;
    // A path is read from the peers file's folder, where the command starts; a
    // bare name is looked up in PATH.
    let found = if program.contains('/') { dir.join(program) } else { program.into() };
    let (ours, theirs) = pair().map_err(|e| format!("cannot make a socket ({e})"))?;
    let (mut to_command, mut from_command) = (theirs.try_clone().map_err(|e| e.to_string())?, theirs);
    let mut c = std::process::Command::new(found);
    c.args(args).current_dir(dir);
    if let Some(m) = machine {
        c.envs(m.env());
    }
    c.stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = host::spawn_group(&mut c).map_err(|e| format!("cannot start `{program}` ({e})"))?;
    let gid = child.id() as i32;
    let to = machine.map(|m| m.name().to_string());
    COMMANDS.lock().unwrap_or_else(|p| p.into_inner()).push((gid, to));
    if over() {
        host::kill_group(gid); // stopped meanwhile: `cut` did not see this one
    }
    let (mut stdin, mut stdout, stderr) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
    let ended = Ended(Arc::new((Mutex::new(End::default()), Condvar::new())));
    let (told, heard) = (ended.clone(), ended.clone());
    let name = peer.to_string();
    let (said_tx, said_rx) = std::sync::mpsc::channel::<()>();
    let threads = host::spawn_thread("through-in", move || {
        if let Some(stdin) = &mut stdin {
            carry(&mut to_command, stdin);
        }
        drop(stdin);
        let _ = to_command.shutdown(Shutdown::Both);
        let status = stop(&mut child, gid);
        // Its last words are often the reason, and come by another way.
        let _ = said_rx.recv_timeout(Duration::from_millis(200));
        told.lock().how = Some(status);
        told.0 .1.notify_all();
    })
    .and_then(|()| {
        host::spawn_thread("through-out", move || {
            if let Some(stdout) = &mut stdout {
                carry(stdout, &mut from_command);
            }
            let _ = from_command.shutdown(Shutdown::Both);
        })
    })
    .and_then(|()| {
        host::spawn_thread("through-err", move || {
            if let Some(stderr) = stderr {
                pass_on(&name, stderr, &heard);
            }
            drop(said_tx);
        })
    });
    if let Err(why) = threads {
        // Whoever has no thread to carry it has no connection.
        let _ = ours.shutdown(Shutdown::Both);
        host::kill_group(gid);
        return Err(why);
    }
    Ok((ours, ended))
}

/// What a command says on stderr is said on the engine's, with the peer's name.
/// A line it repeats, at every new try, is said once.
fn pass_on(peer: &str, stderr: impl Read, end: &Ended) {
    static LAST: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());
    let mut reader = BufReader::new(stderr);
    let mut line = Vec::new();
    loop {
        line.clear();
        match (&mut reader).take(SAID_MAX).read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        // The machine is somebody's, and this goes to a terminal.
        let text: String = String::from_utf8_lossy(&line).chars().filter(|c| !c.is_control()).collect();
        let text = text.trim().to_string();
        if text.is_empty() {
            continue;
        }
        end.lock().said.clone_from(&text);
        let mut last = LAST.lock().unwrap_or_else(|p| p.into_inner());
        match last.iter_mut().find(|(p, _)| p == peer) {
            Some((_, l)) if *l == text => continue,
            Some((_, l)) => l.clone_from(&text),
            None => last.push((peer.to_string(), text.clone())),
        }
        drop(last);
        host::say(&format!("peer {peer}: {text}"));
    }
}

/// Every command's process group, until it has ended.
/// With it, the machine it leads to, if the run started that.
static COMMANDS: Mutex<Vec<(i32, Option<String>)>> = Mutex::new(Vec::new());

/// End every connection to a machine that is about to be stopped.
pub fn cut(machine: &str) {
    let all = COMMANDS.lock().unwrap_or_else(|p| p.into_inner()).clone();
    for (gid, _) in all.iter().filter(|(_, m)| m.as_deref() == Some(machine)) {
        host::kill_group(*gid);
    }
}

/// The command's input has ended: it has `GRACE_MS` to end too, then it is told
/// to, then it is killed.
fn stop(child: &mut std::process::Child, gid: i32) -> String {
    let mut told = false;
    let mut deadline = host::clock_ms() + host::GRACE_MS;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.to_string(),
            Ok(None) => {}
            Err(e) => break e.to_string(),
        }
        if host::clock_ms() >= deadline {
            if told {
                host::kill_group(gid);
            } else {
                host::term_group(gid);
            }
            told = true;
            deadline = host::clock_ms() + host::GRACE_MS;
        }
        host::sleep_ms(10);
    };
    // What a wrapper left behind (an `ssh` its script did not wait for).
    host::kill_group(gid);
    host::leader_reaped(gid);
    COMMANDS.lock().unwrap_or_else(|p| p.into_inner()).retain(|(g, _)| *g != gid);
    status
}

/// The process is about to end: wait for the commands whose connections were
/// closed, and leave none behind.
pub fn end() {
    let left = || COMMANDS.lock().unwrap_or_else(|p| p.into_inner()).clone();
    let deadline = host::clock_ms() + host::GRACE_MS;
    while !left().is_empty() && host::clock_ms() < deadline {
        host::sleep_ms(5);
    }
    for (gid, _) in left() {
        host::kill_group(gid);
    }
}

/// The worker's end, `peer --stdio`: `serve` gets the one connection, and when
/// it is over, or the input is, the worker's programs are stopped and it is
/// done.
pub fn serve_stdio(serve: impl FnOnce(TcpStream)) -> Result<(), String> {
    // The wire has the output to itself: whatever else would print goes to stderr.
    let mut stdout = host::take_stdout().map_err(|e| format!("cannot use its output ({e})"))?;
    let (ours, theirs) = pair().map_err(|e| format!("cannot make a socket ({e})"))?;
    let (mut to_us, mut from_us) = (theirs.try_clone().map_err(|e| e.to_string())?, theirs);
    let closing = ours.try_clone().map_err(|e| e.to_string())?;
    host::spawn_thread("stdio-in", move || {
        carry(&mut std::io::stdin().lock(), &mut to_us);
        let _ = to_us.shutdown(Shutdown::Write);
    })?;
    let (out_tx, out_rx) = std::sync::mpsc::channel::<()>();
    host::spawn_thread("stdio-out", move || {
        carry(&mut from_us, &mut stdout);
        // Nobody reads any more: the serving side hears it at its next line.
        let _ = from_us.shutdown(Shutdown::Both);
        drop(out_tx);
    })?;
    serve(ours);
    host::kill_live_groups();
    let _ = closing.shutdown(Shutdown::Write);
    let _ = out_rx.recv_timeout(Duration::from_millis(LAST_WORDS_MS));
    Ok(())
}
