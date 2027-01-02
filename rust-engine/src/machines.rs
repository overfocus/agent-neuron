//! Machines that come and go (decision 0052, C): a peer's `start` and `stop`
//! are the operator's own commands, and this file sees that whatever was
//! started is stopped: after a run, a failed or refused one, a signal, and when
//! its time is over. What a crash leaves is on a list beside the peers file.
//!
//! The engine knows no cloud. It gives the commands a name, a time and what
//! `start` printed, and cannot promise anything once its own computer is off:
//! the machine has to remove itself at `NEURON_MACHINE_UNTIL`.
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::host;
use crate::json::{self, Obj, Value};

/// A week, as the longest call.
pub const AT_MOST_MAX: u64 = 604_800_000;
/// How long a machine that was started may take to answer.
const READY_S: u64 = 300;
/// How long one `stop` may take, and how long the next one waits after it failed.
const STOP_S: u64 = 120;
const AGAIN_S: [u64; 2] = [1, 3];
/// The most `start` may say about where the machine is.
const AT_CAP: usize = 4096;
/// The most of one line of a command that is passed on.
const SAID_MAX: u64 = 2000;
/// What a machine answers that was given up because another one failed.
pub const GIVEN_UP: &str = "it was given up";

/// What the peers file says of a peer that is started for a run.
#[derive(Debug, Clone)]
pub struct Machine {
    pub start: Vec<String>,
    pub stop: Vec<String>,
    /// In milliseconds.
    pub at_most: u64,
}

/// One machine, from just before its `start` until its `stop` has worked.
#[derive(Debug)]
pub struct Made {
    peer: String,
    /// `NEURON_MACHINE`, which no other machine has.
    name: String,
    /// The second since 1970 at which it must be gone.
    until: u64,
    began: u64,
    at_most: u64,
    stop: Vec<String>,
    dir: PathBuf,
    /// The last line that `start` printed.
    at: Mutex<String>,
    /// Its entry on the list. The file stays locked as long as this process
    /// lives, which tells a machine in use from one that was left behind.
    entry: PathBuf,
    file: Mutex<File>,
    /// Nothing may be started on it any more.
    over: AtomicBool,
    stopped: Mutex<bool>,
}

/// Every machine of this process, and whether another may still be added.
struct All {
    made: Vec<Arc<Made>>,
    closed: bool,
}

static ALL: Mutex<All> = Mutex::new(All {
    made: Vec::new(),
    closed: false,
});

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// The time of day, which goes on while a computer sleeps.
fn now_s() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn span(seconds: u64) -> String {
    match seconds {
        0..=119 => format!("{seconds} s"),
        120..=7199 => format!("{} min", seconds / 60),
        _ => format!("{} h {} min", seconds / 3600, seconds % 3600 / 60),
    }
}

/// The list of a peers file: a folder beside it, with a file for each machine.
fn list_of(peers_file: &Path) -> PathBuf {
    let mut name = peers_file.as_os_str().to_os_string();
    name.push(".open");
    PathBuf::from(name)
}

impl Made {
    /// Put a new machine on the list. Nothing is started yet: a machine that
    /// cannot be written down is not started.
    pub fn new(peer: &str, machine: &Machine, peers_file: &Path, dir: &Path) -> Result<Arc<Made>, String> {
        let name = format!("neuron-{}", crate::desk::random_hex(6));
        let began = now_s();
        let until = began + machine.at_most.div_ceil(1000);
        let list = list_of(peers_file);
        let entry = list.join(format!("{name}.json"));
        let words = |argv: &[String]| Value::Arr(argv.iter().map(|w| Value::Str(w.clone())).collect());
        let line = Obj::new()
            .int("version", 0)
            .str("machine", name.clone())
            .str("peer", peer.to_string())
            .int("until", until as i64)
            .set("stop", words(&machine.stop))
            .str("dir", dir.to_string_lossy().to_string())
            .build();
        let write = || -> std::io::Result<File> {
            std::fs::create_dir_all(&list)?;
            // Complete and locked before it has the name that is looked for.
            let draft = list.join(format!("{name}.new"));
            let mut options = std::fs::OpenOptions::new();
            options.append(true).create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            let mut f = options.open(&draft)?;
            f.lock()?;
            writeln!(f, "{}", json::write(&line))?;
            f.sync_all()?;
            std::fs::rename(&draft, &entry)?;
            Ok(f)
        };
        let file = write().map_err(|e| format!("cannot write it on the list {} ({e})", list.display()))?;
        let made = Arc::new(Made {
            peer: peer.to_string(),
            name,
            until,
            began,
            at_most: machine.at_most,
            stop: machine.stop.clone(),
            dir: dir.to_path_buf(),
            at: Mutex::new(String::new()),
            entry,
            file: Mutex::new(file),
            over: AtomicBool::new(false),
            stopped: Mutex::new(false),
        });
        let mut all = lock(&ALL);
        if all.closed {
            made.off_the_list();
            return Err(GIVEN_UP.into());
        }
        all.made.push(made.clone());
        Ok(made)
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn is_over(&self) -> bool {
        self.over.load(Ordering::SeqCst)
    }

    /// What its three commands are told.
    pub fn env(&self) -> [(&'static str, String); 3] {
        told(&self.name, &lock(&self.at), self.until)
    }

    fn say(&self, what: &str) {
        host::say(&format!("machine {}: {what}", self.peer));
    }

    /// Run `start`, and have the machine stopped when its time is over.
    pub fn start(self: &Arc<Made>, argv: &[String]) -> Result<(), String> {
        self.say(&format!(
            "starting {}, for {} at most",
            self.name,
            span(self.at_most.div_ceil(1000))
        ));
        let mut c = command(argv, &self.dir, self.env());
        let mut child = host::spawn_group(&mut c).map_err(|e| format!("cannot start `{}` ({e})", argv[0]))?;
        let gid = child.id() as i32;
        let said = tell(&self.peer, child.stderr.take());
        let printed = Arc::new(Mutex::new(Vec::new()));
        let (into, mut stdout) = (printed.clone(), child.stdout.take());
        let (read_tx, read_rx) = std::sync::mpsc::channel::<()>();
        let reading = host::spawn_thread("machine-at", move || {
            let _ends = read_tx;
            let mut buf = [0u8; 4096];
            while let Some(Ok(n @ 1..)) = stdout.as_mut().map(|s| s.read(&mut buf)) {
                let mut all = lock(&into);
                all.extend_from_slice(&buf[..n]);
                // The last line is what counts.
                let extra = all.len().saturating_sub(4 * AT_CAP);
                all.drain(..extra);
            }
        });
        let mut why = reading.err();
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Ok(status),
                Ok(None) => {}
                Err(e) => break Err(e.to_string()),
            }
            if why.is_none() && self.is_over() {
                why = Some(GIVEN_UP.into());
            }
            if why.is_none() && now_s() >= self.until {
                why = Some("its time (`atMost`) was over before `start` was".into());
            }
            if why.is_some() {
                host::kill_group(gid);
            }
            host::sleep_ms(20);
        };
        host::leader_reaped(gid);
        // What it left running may hold its output open: that is not waited for.
        let _ = read_rx.recv_timeout(Duration::from_millis(500));
        let _ = said.recv_timeout(Duration::from_millis(200));
        if let Some(why) = why {
            return Err(why);
        }
        let status = status?;
        if !status.success() {
            return Err(format!("`start` failed ({status})"));
        }
        let printed = String::from_utf8_lossy(&lock(&printed)).to_string();
        let at = printed.lines().map(str::trim).rfind(|l| !l.is_empty()).unwrap_or("").to_string();
        if at.len() > AT_CAP || at.chars().any(char::is_control) {
            return Err("the last line that `start` printed is not an address or a name".into());
        }
        let line = json::write(&Obj::new().str("at", at.clone()).build());
        let kept = {
            let mut f = lock(&self.file);
            writeln!(f, "{line}").and_then(|()| f.sync_all())
        };
        *lock(&self.at) = at;
        kept.map_err(|e| format!("cannot write where it is on the list ({e})"))?;
        let it = self.clone();
        host::spawn_thread("machine-time", move || {
            while now_s() < it.until {
                if it.is_over() {
                    return;
                }
                // Short steps: this computer may have slept.
                host::sleep_ms(250);
            }
            if !it.is_over() {
                it.say(&format!("its time is over ({})", span(it.at_most.div_ceil(1000))));
                it.leave();
                it.stop();
            }
        })
    }

    /// Ask until it answers. `ask` says whether asking again makes sense.
    pub fn wait_for(&self, mut ask: impl FnMut() -> Result<(), (bool, String)>) -> Result<(), String> {
        let end = now_s() + READY_S;
        loop {
            let answer = ask();
            if self.is_over() {
                return Err(GIVEN_UP.into());
            }
            match answer {
                Ok(()) => {
                    self.say(&format!("ready after {}", span(now_s().saturating_sub(self.began))));
                    return Ok(());
                }
                Err((true, _)) if now_s() < end => host::sleep_ms(1000),
                Err((true, why)) => return Err(format!("it was started, and does not answer: {why}")),
                Err((false, why)) => return Err(why),
            }
        }
    }

    /// Nothing more goes there, and what is connected is cut.
    fn leave(&self) {
        self.over.store(true, Ordering::SeqCst);
        crate::through::cut(&self.name);
    }

    /// Run `stop`, three times at most. Whoever comes second waits for the first.
    fn stop(&self) -> bool {
        let mut stopped = lock(&self.stopped);
        if *stopped {
            return true;
        }
        self.say(&format!("stopping {}", self.name));
        *stopped = stop_it(&self.peer, &self.stop, &self.dir, self.env());
        if *stopped {
            self.off_the_list();
            self.say(&format!("stopped after {}", span(now_s().saturating_sub(self.began))));
        } else {
            self.say(&format!(
                "{} IS PERHAPS STILL RUNNING, and may cost money. Look yourself, or try again with `neuron-engine peers stop`",
                self.name
            ));
        }
        *stopped
    }

    fn off_the_list(&self) {
        take_off(&self.entry);
    }
}

fn take_off(entry: &Path) {
    let _ = std::fs::remove_file(entry);
    // The folder goes with its last machine.
    let _ = entry.parent().map(std::fs::remove_dir);
}

fn told(name: &str, at: &str, until: u64) -> [(&'static str, String); 3] {
    [
        ("NEURON_MACHINE", name.to_string()),
        ("NEURON_MACHINE_AT", at.to_string()),
        ("NEURON_MACHINE_UNTIL", until.to_string()),
    ]
}

fn command(argv: &[String], dir: &Path, env: [(&'static str, String); 3]) -> Command {
    // A path is read from the peers file's folder; a bare name is looked up.
    let program = if argv[0].contains('/') {
        dir.join(&argv[0])
    } else {
        PathBuf::from(&argv[0])
    };
    let mut c = Command::new(program);
    c.args(&argv[1..]).current_dir(dir).envs(env);
    c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    c
}

/// Pass on what a command says, with the peer's name. It goes through the engine
/// so that a command is not ended by a terminal that was closed. The receiver
/// hears when it has said everything.
fn tell(peer: &str, from: Option<impl Read + Send + 'static>) -> Receiver<()> {
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    let peer = peer.to_string();
    let _ = host::spawn_thread("machine-said", move || {
        let _ends = tx;
        let Some(from) = from else { return };
        let mut reader = BufReader::new(from);
        let mut line = Vec::new();
        while let Ok(1..) = (&mut reader).take(SAID_MAX).read_until(b'\n', &mut line) {
            let text: String = String::from_utf8_lossy(&line).chars().filter(|c| !c.is_control()).collect();
            if !text.trim().is_empty() {
                host::say(&format!("machine {peer}: {}", text.trim()));
            }
            line.clear();
        }
    });
    rx
}

fn stop_it(peer: &str, argv: &[String], dir: &Path, env: [(&'static str, String); 3]) -> bool {
    for i in 0..=AGAIN_S.len() {
        if i > 0 {
            host::sleep_ms(AGAIN_S[i - 1] * 1000);
        }
        match stop_once(peer, argv, dir, env.clone()) {
            Ok(()) => return true,
            Err(why) => host::say(&format!(
                "machine {peer}: `stop` failed ({why}), try {} of {}",
                i + 1,
                AGAIN_S.len() + 1
            )),
        }
    }
    false
}

fn stop_once(peer: &str, argv: &[String], dir: &Path, env: [(&'static str, String); 3]) -> Result<(), String> {
    let mut c = command(argv, dir, env);
    // A group of its own, so that Ctrl-C does not reach it, and not one of the
    // engine's: those are ended first, and then none is started any more.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut c, 0);
    let mut child = c.spawn().map_err(|e| format!("cannot start `{}`: {e}", argv[0]))?;
    let said = [tell(peer, child.stdout.take()), tell(peer, child.stderr.take())];
    let end = now_s() + STOP_S;
    let mut late = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(e) => return Err(e.to_string()),
        }
        if now_s() >= end {
            late = true;
            host::signal_group(child.id() as i32, host::SIGKILL);
        }
        host::sleep_ms(20);
    };
    for s in said {
        let _ = s.recv_timeout(Duration::from_millis(200));
    }
    match status.success() {
        _ if late => Err(format!("it took more than {}", span(STOP_S))),
        true => Ok(()),
        false => Err(status.to_string()),
    }
}

/// One machine failed, or the run is over: none is added, none is waited for,
/// and nothing more goes to any.
pub fn give_up() {
    let made = {
        let mut all = lock(&ALL);
        all.closed = true;
        all.made.clone()
    };
    for m in made {
        m.leave();
    }
}

/// Stop every machine that is left, side by side, and say whether that worked.
/// Called on every way out of a run; whoever comes second waits for the first.
pub fn end() -> bool {
    give_up();
    let made = lock(&ALL).made.clone();
    std::thread::scope(|s| {
        let stops: Vec<_> = made
            .iter()
            .map(|m| (m, std::thread::Builder::new().spawn_scoped(s, || m.stop())))
            .collect();
        // One that got no thread is stopped here.
        let ok = |(m, t): (&Arc<Made>, std::io::Result<std::thread::ScopedJoinHandle<'_, bool>>)| match t {
            Ok(t) => t.join().unwrap_or(false),
            Err(_) => m.stop(),
        };
        // Every one is waited for, also after one that failed.
        let all: Vec<bool> = stops.into_iter().map(ok).collect();
        !all.contains(&false)
    })
}

/// Stops the machines when it is dropped: a panic leaves none behind.
pub struct Guard;

impl Drop for Guard {
    fn drop(&mut self) {
        end();
    }
}

/// An entry of the list.
pub struct Left {
    pub peer: String,
    pub name: String,
    pub until: u64,
    /// Another process has it: its run is going on.
    pub in_use: bool,
    at: String,
    stop: Vec<String>,
    dir: PathBuf,
    entry: PathBuf,
    /// Holds the lock while this lives.
    _file: File,
}

/// What is on the list of a peers file, and the entries nobody can read.
pub fn left(peers_file: &Path) -> (Vec<Left>, Vec<String>) {
    let (mut found, mut bad) = (Vec::new(), Vec::new());
    let Ok(list) = std::fs::read_dir(list_of(peers_file)) else {
        return (found, bad);
    };
    let mut entries: Vec<PathBuf> = list.flatten().map(|e| e.path()).collect();
    entries.retain(|p| p.extension().is_some_and(|x| x == "json"));
    entries.sort();
    for entry in entries {
        // One that is gone by now was stopped.
        let Ok(file) = File::open(&entry) else { continue };
        let in_use = file.try_lock().is_err();
        match read_left(&entry, file, in_use) {
            Some(l) => found.push(l),
            None => bad.push(entry.display().to_string()),
        }
    }
    (found, bad)
}

fn read_left(entry: &Path, file: File, in_use: bool) -> Option<Left> {
    let text = std::fs::read_to_string(entry).ok()?;
    let mut lines = text.lines();
    let v = json::parse(lines.next()?).ok()?;
    let word = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
    let stop: Option<Vec<String>> = v.get("stop")?.as_arr()?.iter().map(|w| w.as_str().map(str::to_string)).collect();
    // A crash may have cut the second line: then where it is is not known.
    let at = lines.next().and_then(|l| json::parse(l).ok());
    let at = at.and_then(|a| a.get("at").and_then(Value::as_str).map(str::to_string));
    Some(Left {
        peer: word("peer")?,
        name: word("machine")?,
        until: v.get("until")?.as_u64()?,
        in_use,
        at: at.unwrap_or_default(),
        stop: stop.filter(|s| !s.is_empty())?,
        dir: word("dir")?.into(),
        entry: entry.to_path_buf(),
        _file: file,
    })
}

/// `neuron-engine peers stop <file>`: stop what a crash left. Exit 1 if
/// something may still be running.
pub fn stop_main(file: &str) -> ! {
    let (found, bad) = left(Path::new(file));
    if found.is_empty() && bad.is_empty() {
        println!("no machine of {file} is on its list");
    }
    let mut code = 0;
    for entry in bad {
        println!("fail {entry}: cannot be read, so look yourself what it was");
        code = 1;
    }
    for l in found {
        if l.in_use {
            println!("kept {}: {}, a run is using it", l.peer, l.name);
        } else if stop_it(&l.peer, &l.stop, &l.dir, told(&l.name, &l.at, l.until)) {
            take_off(&l.entry);
            println!("ok   {}: {} stopped", l.peer, l.name);
        } else {
            println!("fail {}: {} IS PERHAPS STILL RUNNING", l.peer, l.name);
            code = 1;
        }
    }
    std::process::exit(code);
}
