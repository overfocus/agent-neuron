//! The mcpfs compatibility harness.
//!
//! mcpfs turns an MCP server into a read-only filesystem: every tool becomes
//! an executable script under `tools/`, every resource a file under
//! `resources/`. Its FUSE and virtio-fs adapters need Linux; the crate that
//! does the discovery and the file semantics (`mcpfs-vfs`) builds anywhere.
//! This harness drives that crate against `neuron-engine mcp`, so the part a
//! mount depends on is exercised without a mount: the same discovery, the same
//! inode tree, the same opens, reads and tool calls.
//!
//! ```sh
//! cargo run --release -- ../rust-engine/target/release/neuron-engine   # stdio
//! cargo run --release -- http://127.0.0.1:8787/mcp                      # HTTP
//! ```

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use anyhow::{anyhow, ensure, Context, Result};
use mcpfs_vfs::{parse_mount, FsError, ToolStatus, Vfs};
use serde_json::json;

const ENGINE: &str = "rust-engine/target/release/neuron-engine";

/// mcpfs's error type is not a `std::error::Error`, so `?` needs a hop.
trait Fs<T> {
    fn fs(self, what: &str) -> Result<T>;
}

impl<T> Fs<T> for std::result::Result<T, FsError> {
    fn fs(self, what: &str) -> Result<T> {
        self.map_err(|e| anyhow!("{what}: {e:?}"))
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .context("this crate sits inside the agent-neuron checkout")?
        .to_path_buf();
    let target = std::env::args().nth(1);
    let temp = std::env::temp_dir().join(format!("mcpfs-compat-{}", std::process::id()));
    std::fs::create_dir_all(&temp)?;
    let network = temp.join("network.json");
    std::fs::write(
        &network,
        r#"{"version":0,"name":"mcpfs","neurons":[{"id":"s","source":true},{"id":"a","run":["true"]}],"links":[{"from":"s","to":"a"}]}"#,
    )?;
    let mount = temp.join("mcp");

    let args: Vec<OsString> = match &target {
        Some(uri) if uri.starts_with("http://") || uri.starts_with("https://") => {
            vec![uri.into(), mount.clone().into_os_string()]
        }
        _ => {
            let engine = target
                .map(PathBuf::from)
                .unwrap_or_else(|| root.join(ENGINE));
            ensure!(
                engine.exists(),
                "no engine at {} (cargo build --release in rust-engine, or pass its path)",
                engine.display()
            );
            vec![
                "stdio://".into(),
                mount.clone().into_os_string(),
                "--".into(),
                engine.into_os_string(),
                "mcp".into(),
            ]
        }
    };
    let (_mountpoint, servers) = parse_mount(&args).context("the mcpfs mount line")?;
    // The helper path is embedded in each generated tool script. This harness
    // invokes tools through the VFS itself, so it never runs a script.
    let (vfs, sessions) = Vfs::connect(servers, Path::new("/nonexistent/mcpfs"), None)
        .await
        .context("mcpfs discovery against neuron-engine mcp")?;

    let result = check(&vfs, &network).await;
    sessions
        .shutdown()
        .await
        .context("closing the MCP session")?;
    let _ = std::fs::remove_dir_all(&temp);
    result
}

async fn check(vfs: &Vfs, network: &Path) -> Result<()> {
    let names: Vec<String> = vfs
        .readdir(1, 0)
        .fs("readdir /")?
        .map(|entry| entry.name.to_string())
        .collect();
    println!("mount root: {names:?}");
    for wanted in ["tools", "resources"] {
        ensure!(
            names.iter().any(|name| name == wanted),
            "the mount has no {wanted}/ (got {names:?})"
        );
    }

    // A resource is a file: the listing's size is the read's length.
    let resources = vfs
        .lookup(1, OsStr::new("resources"))
        .fs("lookup resources")?;
    let spec = vfs
        .lookup(resources.ino, OsStr::new("spec"))
        .fs("lookup spec")?;
    let file = vfs
        .lookup(spec.ino, OsStr::new("SPEC.md"))
        .fs("lookup SPEC.md")?;
    let opened = vfs.open(file.ino).await.fs("open SPEC.md")?;
    let bytes = vfs
        .read(file.ino, opened.fh, 0, 1 << 20)
        .fs("read SPEC.md")?
        .as_ref()
        .to_vec();
    vfs.release(file.ino, opened.fh);
    let text = String::from_utf8(bytes).context("SPEC.md is text")?;
    ensure!(
        text.starts_with("# agent-neuron specification"),
        "resources/spec/SPEC.md does not read as the SPEC (starts {:?})",
        text.chars().take(40).collect::<String>()
    );
    ensure!(
        file.size as usize == text.len(),
        "the listing says {} bytes, the read gave {} (a mount stats before it reads)",
        file.size,
        text.len()
    );
    let uri = vfs
        .getxattr(file.ino, OsStr::new("user.mcp.uri"))
        .fs("getxattr user.mcp.uri")?;
    ensure!(
        uri.as_ref() == b"spec://SPEC.md",
        "user.mcp.uri is {:?}",
        String::from_utf8_lossy(&uri)
    );
    println!(
        "resources/spec/SPEC.md: {} bytes, user.mcp.uri={}",
        text.len(),
        String::from_utf8_lossy(&uri)
    );

    // A tool is a script node; a call through the VFS is the daemon's path.
    let tools = vfs.lookup(1, OsStr::new("tools")).fs("lookup tools")?;
    let check = vfs
        .lookup(tools.ino, OsStr::new("check_network"))
        .fs("lookup check_network")?;
    let opened = vfs.open(check.ino).await.fs("open check_network")?;
    let script = vfs
        .read(check.ino, opened.fh, 0, 1 << 16)
        .fs("read check_network")?
        .as_ref()
        .to_vec();
    vfs.release(check.ino, opened.fh);
    let script = String::from_utf8_lossy(&script);
    ensure!(
        script.starts_with("#!"),
        "tools/check_network is not an executable script: {:?}",
        script.chars().take(60).collect::<String>()
    );

    let opened = vfs.open(check.ino).await.fs("open check_network")?;
    let mut arguments = serde_json::Map::new();
    arguments.insert("file".to_string(), json!(network.to_string_lossy()));
    let output = vfs
        .invoke(check.ino, opened.fh, arguments)
        .await
        .fs("invoke check_network")?;
    vfs.release(check.ino, opened.fh);
    ensure!(
        output.status == ToolStatus::Json,
        "check_network did not answer JSON: {:?}",
        String::from_utf8_lossy(&output.bytes)
    );
    let body: serde_json::Value =
        serde_json::from_slice(&output.bytes).context("the tool's JSON")?;
    let errors = body.get("errors").and_then(|e| e.as_array());
    ensure!(
        errors.is_some_and(Vec::is_empty),
        "check_network found errors on a valid network: {body}"
    );
    println!("tools/check_network on a valid network: {body}");

    println!("ok: mcpfs discovery, resources as files and a tool call all work against neuron-engine mcp");
    Ok(())
}
