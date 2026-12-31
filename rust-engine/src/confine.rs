// Confining a program to its `may` (SPEC 2.4, decision 0018, S2a).
//
// `run --confine <file>` asks for it. Every `run` and `serve` program of the
// tree then starts under the platform's sandbox with a profile built from its
// neuron's `may`: the baseline every program gets, and nothing beyond it that
// the `may` does not name. A run the engine cannot hold to that is refused
// before any process starts — it fails closed.
//
// Two mechanisms. On macOS it is `sandbox-exec`, whose limits are the ones the
// probes of 0018 found: files are held by path, and connections by port on `*`
// or `localhost` only. On Linux it is Landlock and a supervisor (hold.rs,
// decision 0047). On both, a `connect` to a named host goes through the
// engine's own proxy (proxy.rs, S2b): the program can reach that one loopback
// port, and the proxy lets it out only to what its `may` lists.
use crate::json::{self, Value};
use crate::net::May;
use std::path::{Path, PathBuf};

#[cfg(not(target_os = "linux"))]
const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";

/// What the host starts in a program's place: the command, and on Linux what
/// is put on the process before the program begins.
#[derive(Debug, Clone, Default)]
pub struct Held {
    pub cmd: Vec<String>,
    /// A level 0 program that may say what it used, on descriptor 3 (SPEC 3.1).
    pub claims: bool,
    /// A program to be held that was not there to be: this does not start it,
    /// not even if it is there by now, for nothing would hold it.
    absent: bool,
    /// Its proxy, which ends with the last copy of this.
    _proxy: Option<std::sync::Arc<crate::proxy::Open>>,
    #[cfg(target_os = "linux")]
    hold: Option<std::sync::Arc<crate::hold::Hold>>,
}

impl Held {
    /// A program that is held to nothing.
    pub fn free(cmd: Vec<String>) -> Held {
        Held { cmd, ..Default::default() }
    }

    /// The same, and whether it may say what it used.
    pub fn claiming(mut self, claims: bool) -> Held {
        self.claims = claims;
        self
    }

    /// Put the hold on the process `c` will start. Its environment is set by
    /// now, and its working directory.
    pub fn on(&self, c: &mut std::process::Command) -> std::io::Result<()> {
        if self.absent {
            // What the system says of a missing program (ENOENT).
            return Err(std::io::Error::from_raw_os_error(2));
        }
        #[cfg(target_os = "linux")]
        if let Some(hold) = &self.hold {
            return hold.on(c);
        }
        let _ = c;
        Ok(())
    }
}

/// The `--confine` file: what belongs to the machine, not to the house rules.
/// `tools` are the trees this machine keeps its interpreters in; every
/// confined program may read them.
///
/// `seen` is where each path led when it was first asked about: a working
/// directory and an entry, and the real path. It is kept, for a program that
/// may write a folder can put a link in its place, and a grant read again
/// after that would follow it. The copies of a `Confine` share it.
#[derive(Debug, Clone)]
pub struct Confine {
    tools: Vec<PathBuf>,
    seen: std::sync::Arc<std::sync::Mutex<Seen>>,
    /// The neurons whose open listener was told of, shared by the copies too.
    #[cfg(not(target_os = "linux"))]
    told: std::sync::Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
}

type Seen = std::collections::HashMap<(PathBuf, String), PathBuf>;

impl Confine {
    /// `{"version": 0, "tools": [absolute paths]}`, closed. Errors name the file.
    pub fn load(path: &str) -> Result<Confine, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("the confine file {}: cannot read ({})", path, e))?;
        let v = json::parse(&text).map_err(|e| format!("the confine file {}: not JSON ({})", path, e))?;
        let bad = |why: &str| format!("the confine file {}: {}", path, why);
        if !v.is_obj() {
            return Err(bad("not an object"));
        }
        for k in v.keys() {
            if !matches!(k, "version" | "tools") {
                return Err(bad(&format!("unknown field '{}'", k)));
            }
        }
        if v.get("version").and_then(|x| x.as_i64()) != Some(0) {
            return Err(bad("version must be 0"));
        }
        let mut tools = Vec::new();
        match v.get("tools") {
            None => {}
            Some(Value::Arr(items)) => {
                for item in items {
                    match item.as_str() {
                        Some(s) if Path::new(s).is_absolute() => tools.push(real(Path::new("/"), s)),
                        _ => return Err(bad("tools is an array of absolute paths")),
                    }
                }
            }
            Some(_) => return Err(bad("tools is an array of absolute paths")),
        }
        Ok(Confine {
            tools,
            seen: Default::default(),
            #[cfg(not(target_os = "linux"))]
            told: Default::default(),
        })
    }

    /// `entry` as the sandbox sees it, as it was the first time (`seen`).
    fn real(&self, cwd: &Path, entry: &str) -> PathBuf {
        let mut seen = self.seen.lock().unwrap_or_else(|p| p.into_inner());
        let key = (cwd.to_path_buf(), entry.to_string());
        seen.entry(key).or_insert_with(|| real(cwd, entry)).clone()
    }

    /// Can this engine confine a program on this machine at all?
    pub fn supported() -> Result<(), String> {
        #[cfg(target_os = "linux")]
        return crate::hold::supported();
        #[cfg(not(target_os = "linux"))]
        {
            if !cfg!(target_os = "macos") {
                return Err("this engine confines programs on macOS and Linux only (decisions 0018 and 0047)".into());
            }
            if !Path::new(SANDBOX_EXEC).is_file() {
                return Err(format!("{} is missing: this machine has no sandbox the engine knows", SANDBOX_EXEC));
            }
            Ok(())
        }
    }

    /// The command that runs `cmd` confined to `may`, for the neuron `id`
    /// whose working directory is `cwd`. An entry of the `may` the sandbox
    /// cannot enforce is an error: the run is refused.
    ///
    /// A program that cannot be found fails to start exactly as it does
    /// unconfined (the `exit 127` of SPEC 6.1), and nothing runs.
    pub fn wrap(&self, id: &str, cmd: &[String], cwd: &Path, may: Option<&May>) -> Result<Held, String> {
        self.wrapped(id, cmd, cwd, may, true)
    }

    /// Whether `wrap` would hold this program, and why not: a peer is asked
    /// before the run starts anything (SPEC 2.9). No proxy is started.
    pub fn can_hold(&self, id: &str, program: &str, cwd: &Path, may: Option<&May>) -> Result<(), String> {
        self.wrapped(id, &[program.to_string()], cwd, may, false).map(|_| ())
    }

    fn wrapped(&self, id: &str, cmd: &[String], cwd: &Path, may: Option<&May>, proxied: bool) -> Result<Held, String> {
        if cmd.is_empty() {
            return Err(format!("'{id}' names no program"));
        }
        // Looked at whether or not the program is there: the `may` is refused
        // for what it says.
        let found = cmd.first().and_then(|name| find(name, cwd));
        let absent = found.is_none();
        let program = found.unwrap_or_else(|| PathBuf::from("/"));
        let held = self.held(id, cmd, program, cwd, may, proxied && !absent)?;
        Ok(match absent {
            true => Held {
                absent,
                ..Held::free(cmd.to_vec())
            },
            false => held,
        })
    }

    #[cfg(not(target_os = "linux"))]
    fn held(&self, id: &str, cmd: &[String], program: PathBuf, cwd: &Path, may: Option<&May>, proxied: bool) -> Result<Held, String> {
        let (profile, proxy) = self.profile(id, cwd, may, proxied)?;
        let mut out = vec![SANDBOX_EXEC.to_string(), "-p".to_string(), profile];
        let mut open = None;
        if let Some((port, credential, proxy)) = proxy {
            open = Some(std::sync::Arc::new(proxy));
            // The program is told where its proxy is, with its own fresh Basic
            // credential, in the variables a proxy-aware program reads (both
            // cases: tools differ). One that ignores them reaches no named
            // host at all. The host's spawn clears the environment, so they
            // are set by `env`, which then becomes the program.
            out.push("/usr/bin/env".to_string());
            out.extend(
                proxy_env(port, &credential)
                    .into_iter()
                    .map(|(name, value)| format!("{name}={value}")),
            );
        }
        out.push(program.to_string_lossy().to_string());
        out.extend(cmd.iter().skip(1).cloned());
        Ok(Held {
            _proxy: open,
            ..Held::free(out)
        })
    }

    /// The same on Linux: the program is started as it is, and held (hold.rs).
    #[cfg(target_os = "linux")]
    fn held(&self, id: &str, cmd: &[String], program: PathBuf, cwd: &Path, may: Option<&May>, proxied: bool) -> Result<Held, String> {
        let none = May::default();
        let may = may.unwrap_or(&none);
        // The kernel grants what is there, not a path that will be: a run whose
        // `may` names nothing yet is refused, and not started with less.
        let there = |what: &str, entries: &[String]| -> Result<Vec<PathBuf>, String> {
            let one = |entry: &String| {
                let path = self.real(cwd, entry);
                match path.exists() {
                    true => Ok(path),
                    false => Err(format!(
                        "'{id}' may {what} '{entry}', which does not exist: on Linux a confined run needs it to be there first (decision 0047)"
                    )),
                }
            };
            entries.iter().map(one).collect()
        };
        let mut hold = crate::hold::Hold {
            program: self.real(cwd, &program.to_string_lossy()),
            read: there("read", &may.read)?,
            write: there("write", &may.write)?,
            ..Default::default()
        };
        hold.read.extend(self.tools.iter().filter(|t| t.exists()).cloned());
        for entry in &may.listen {
            let (port, every) = listens(id, entry)?;
            hold.listen.push((port, every));
        }
        let mut named: Vec<String> = Vec::new();
        for entry in &may.connect {
            match entry.rsplit_once(':') {
                Some(("localhost" | "127.0.0.1", port)) => hold.connect.push(number(id, entry, port)?),
                _ => named.push(entry.clone()),
            }
        }
        // The proxy is started last, once nothing else can refuse the plant.
        let mut open = None;
        if proxied && !named.is_empty() {
            let (port, credential, proxy) = crate::proxy::start(id, named)?;
            open = Some(std::sync::Arc::new(proxy));
            hold.connect.push(Some(port));
            hold.env = proxy_env(port, &credential);
        }
        let mut cmd = cmd.to_vec();
        cmd[0] = program.to_string_lossy().to_string();
        Ok(Held {
            cmd,
            claims: false,
            absent: false,
            _proxy: open,
            hold: Some(std::sync::Arc::new(hold)),
        })
    }

    /// The macOS sandbox profile of one neuron: the baseline of 0018 point 4, then
    /// what its `may` names. With a named host in `connect`, the neuron's
    /// proxy is started and its port returned beside the profile.
    #[cfg(not(target_os = "linux"))]
    fn profile(&self, id: &str, cwd: &Path, may: Option<&May>, proxied: bool) -> Result<Profile, String> {
        // The baseline: the system's own base profile, the right to start
        // processes and to signal the ones it started (a program that cannot
        // stop its own child leaves it running), metadata of any path (never
        // contents), and the machine's tool trees. Not the files of the
        // working directory, not a temp directory, not HOME.
        let mut p = String::from(
            "(version 1)(deny default)(import \"system.sb\")(allow process-exec)(allow process-fork)(allow signal (target same-sandbox))(allow file-read-metadata)",
        );
        // The system's TLS configuration and trust roots: a client that
        // cannot read them does not start, and they are public.
        p.push_str("(allow file-read* (subpath \"/private/etc/ssl\"))");
        // The names this machine gives itself: without them `localhost` is
        // not found, whatever ports the program may use (decision 0050).
        p.push_str("(allow file-read* (literal \"/private/etc/hosts\"))");
        for tool in &self.tools {
            p.push_str(&format!("(allow file-read* (subpath {}))", quoted(tool)));
        }
        // The working directory itself, as a directory and no deeper: a
        // program must be able to learn where it is (an interpreter that
        // cannot ask for its working directory does not start), and that same
        // right shows it the names in the directory. Their contents stay shut.
        p.push_str(&format!("(allow file-read-data (literal {}))", quoted(&self.real(cwd, "."))));
        let none = May::default();
        let may = may.unwrap_or(&none);
        // A path names a file or a whole tree (0018 point 5), resolved through
        // symbolic links now: the sandbox matches real paths.
        for entry in &may.read {
            p.push_str(&format!("(allow file-read* (subpath {}))", quoted(&self.real(cwd, entry))));
        }
        for entry in &may.write {
            p.push_str(&format!("(allow file-write* (subpath {}))", quoted(&self.real(cwd, entry))));
        }
        // A loopback entry is held by the sandbox itself; every other host
        // is the proxy's to hold (0018 point 6).
        let mut named: Vec<String> = Vec::new();
        for entry in &may.connect {
            let (host, port) = entry.rsplit_once(':').unwrap_or((entry, ""));
            if matches!(host, "localhost" | "127.0.0.1") {
                let port = written(number(id, entry, port)?);
                p.push_str(&format!("(allow network-outbound (remote tcp \"localhost:{}\"))", port));
            } else {
                named.push(entry.clone());
            }
        }
        for entry in &may.listen {
            let (port, every) = listens(id, entry)?;
            // To this sandbox `localhost` is every address the machine has, so
            // the port is held and the address is not (decision 0050).
            if !every {
                let mut told = self.told.lock().unwrap_or_else(|p| p.into_inner());
                if told.insert(id.to_string()) {
                    eprintln!("{}", open_to_others(id, entry));
                }
            }
            let (local, port) = (if every { "*" } else { "localhost" }, written(port));
            p.push_str(&format!(
                "(allow network-bind (local tcp \"{l}:{port}\"))(allow network-inbound (local tcp \"{l}:{port}\"))",
                l = local,
                port = port
            ));
        }
        // The proxy is started last, once nothing else can refuse the plant.
        let proxy = if named.is_empty() || !proxied {
            None
        } else {
            let (port, credential, open) = crate::proxy::start(id, named)?;
            p.push_str(&format!("(allow network-outbound (remote tcp \"localhost:{}\"))", port));
            Some((port, credential, open))
        };
        Ok((p, proxy))
    }
}

/// A macOS profile, and the port, credential and end of the neuron's proxy.
#[cfg(not(target_os = "linux"))]
type Profile = (String, Option<(u16, String, crate::proxy::Open)>);

/// The port of a `listen` entry (`None`: any), and whether it is on every address.
fn listens(id: &str, entry: &str) -> Result<(Option<u16>, bool), String> {
    let (host, port) = entry.rsplit_once(':').unwrap_or((entry, ""));
    let every = match host {
        "localhost" | "127.0.0.1" => false,
        "0.0.0.0" => true,
        _ => {
            return Err(format!(
                "'{}' may listen '{}': a confined run holds a listener to localhost, 127.0.0.1 or 0.0.0.0 only (decision 0018)",
                id, entry
            ));
        }
    };
    Ok((number(id, entry, port)?, every))
}

/// A port, or `None` for `*`: any port of this machine (decision 0050).
fn number(id: &str, entry: &str, port: &str) -> Result<Option<u16>, String> {
    if port == "*" && !entry.starts_with("0.0.0.0:") {
        return Ok(None);
    }
    port.parse()
        .map(Some)
        .map_err(|_| format!("'{id}' may use '{entry}', which has no port"))
}

/// What a run on macOS is told, once for each neuron, before its program starts (SPEC 2.9).
#[cfg(not(target_os = "linux"))]
fn open_to_others(id: &str, entry: &str) -> String {
    format!(
        "neuron-engine: '{id}' may listen '{entry}'. macOS holds the port and not the address: \
         if a program opens its server on every address, other machines can reach it (decision 0050)"
    )
}

/// A port as a profile writes it.
#[cfg(not(target_os = "linux"))]
fn written(port: Option<u16>) -> String {
    port.map_or("*".to_string(), |p| p.to_string())
}

/// How a program is told where its proxy is.
fn proxy_env(port: u16, credential: &str) -> Vec<(String, String)> {
    let url = format!("http://neuron:{credential}@127.0.0.1:{port}");
    let mut env: Vec<(String, String)> = ["HTTP_PROXY", "HTTPS_PROXY", "http_proxy", "https_proxy"]
        .iter()
        .map(|name| (name.to_string(), url.clone()))
        .collect();
    env.push(("NODE_USE_ENV_PROXY".into(), "1".into()));
    env
}

/// A path as the sandbox will see it: joined to `base` when relative, then
/// its longest existing part resolved through symbolic links and the rest
/// kept as written, so a program may create the file its `may` names.
fn real(base: &Path, entry: &str) -> PathBuf {
    let joined = if Path::new(entry).is_absolute() {
        PathBuf::from(entry)
    } else {
        base.join(entry)
    };
    let mut existing = joined.clone();
    let mut rest: Vec<std::ffi::OsString> = Vec::new();
    loop {
        if let Ok(resolved) = std::fs::canonicalize(&existing) {
            let mut out = resolved;
            for part in rest.iter().rev() {
                out.push(part);
            }
            return out;
        }
        match (
            existing.file_name().map(|n| n.to_os_string()),
            existing.parent().map(Path::to_path_buf),
        ) {
            (Some(name), Some(parent)) => {
                rest.push(name);
                existing = parent;
            }
            _ => return joined,
        }
    }
}

/// A path as a profile string.
#[cfg(not(target_os = "linux"))]
fn quoted(path: &Path) -> String {
    let s = path.to_string_lossy().replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{}\"", s)
}

/// Where the program is, as the engine would find it (SPEC 2.3): a name with
/// `/` relative to the working directory, a bare name on `PATH`.
fn find(name: &str, cwd: &Path) -> Option<PathBuf> {
    if name.is_empty() {
        return None;
    }
    if name.contains('/') {
        let p = if Path::new(name).is_absolute() {
            PathBuf::from(name)
        } else {
            cwd.join(name)
        };
        return p.is_file().then_some(p);
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|d| d.join(name)).find(|p| p.is_file())
}
