# Mounting MCP servers for a run: the neuron side of mcpfs

**Status: decided (Kevin, 2026-12-05): shape A, built** ([decision 0027](decisions/0027-a-run-may-mount-mcp-servers.md)). The server half is built and
verified: `neuron-engine mcp` is mountable, over stdio and over Streamable
HTTP ([docs/MCPFS.md](MCPFS.md), `mcpfs-compat/`). This note is about the other
half — a run that *uses* an MCP server so that its neurons do not need an MCP
client at all — and about the one place the SPEC nearly blocks it.

A mount gives a server's tools to every neuron of the run. To give them to one neuron only, on any platform, use
`neuron-engine mcp-neuron` ([decision 0043](decisions/0043-a-neuron-that-calls-an-mcp-server.md)).

## The concept

A neuron is any program. mcpfs turns an MCP server into a directory: its tools
are executable scripts, its resources are files. Put the two together and a
neuron calls MCP tools the way it calls `ls`:

```sh
"run": ["check_network", "--file", "net.json"]
```

No SDK, no JSON-RPC in the program, no new neuron kind. The engine already
starts programs, owns their lifetime and records what they answered; what it
lacks is a way to say "this run may see these MCP servers" and to make the
mount alive for exactly the run's duration.

## What existed, and what was missing (2026-12-05)

Since decision 0027 every row is built or settled; the table is kept as the
state the decision started from.

| Piece | State |
|---|---|
| The server, mountable by mcpfs (stdio and HTTP) | built, `mcpfs-compat/` |
| A run's programs seeing a mount | missing then; built: `run --mount`, each tool a command on `PATH` |
| A mount's lifetime tied to a run (start, wait, teardown) | missing then; built: mounted before the run starts, torn down after it, a failed teardown reported and the run exits 1 |
| A file-level way to declare the mount | not needed: shape A declares it on the command line |

## Candidate shapes

| Shape | How it declares | What it costs | Keeps 2.8's question? |
|---|---|---|---|
| **A. Side file + PATH** — `run net.json --mount <uri>...` (or `--mounts file`) | on the command line | nothing in the network file; the mount's tool directories are appended to `PATH`, which the SPEC already passes; teardown after the run; `may.read` must name the mount root for a confined run | yes — a mount says what the host offers the run, not how a neuron decides |
| **B. `mounts` top-level field + a reserved env name** | in the file | the 11th field, a new normative subsection, an exception to "the environment is empty except PATH and the env names" (2.4), `check` rules, a fixture; the map then says what its host must provide, like `cwd` and commands already do | yes, but the field is host-specific data in a portable file |
| **C. No engine change** — the neuron mounts it | in the command | each call starts and unmounts mcpfs; needs FUSE and the neuron's own grants; no lifecycle, no sharing | yes |

**Recommendation: A.** The SPEC's environment rule leaves `PATH` as the one
variable every program already gets, and mcpfs's own promise is "run each
mounted tool as a shell command". Appending the mount's `tools/` to `PATH`
delivers exactly that with no field, no new environment name and no contract
change — a default that does nothing, since `--mount` absent changes nothing.
Resources are reachable by path when the caller also passes `--mount-root`;
that is opt-in and documented, not a convention the engine invents.

B is the honest choice if a map should be able to say "this run needs the docs
server" in git; it is a contract change (decision record, SPEC 2.4 and 2.8, a
fixture) and should wait until a second consumer wants it. C is what anyone can
do today.

## What breaks, either way

1. **`may.read` and confinement.** A confined program that executes a mounted
   tool reads the script and the mcpfs helper; the mount root must be in its
   `may.read`, or every confined mount run fails at the first tool call.
2. **Peers.** A mount lives on the engine's host; a `run` neuron placed on a
   peer executes on another machine and cannot see it. P0 rule: `--mount` with
   `--peers` is refused, or the mount is local-only and the placement of its
   neurons is refused (`check` cannot know; the run can).
3. **Staleness and effects.** The mount must outlive every program of the run,
   including an effect call that runs to its own end after the run is cut
   (SPEC 11). Teardown is after the last program, never at the run's last event.
4. **Composed networks.** One mount for the whole run, every inner instance
   sharing it: mounting per call would start a server per call.
5. **A Linux host.** mcpfs mounts on Linux only (FUSE or virtio-fs). The
   engine can say so plainly and refuse, rather than run a map whose paths do
   not exist. On macOS the lifecycle can be tested with a stand-in mounter;
   the real mount cannot.
6. **Trust.** mcpfs's own warning: only mount servers you trust, and mounting
   runs the server's catalog immediately. The engine should say the same where
   it refuses and where it mounts.

## Build order (shape A)

| Step | What it proves | Gate |
|---|---|---|
| P0 | `--mount URI` starts `mcpfs-fusefs mount <tempdir> <uri>`, waits for the mount to appear, and appends `<tempdir>/tools` to the PATH of every program (not peers: refused) | a stand-in mounter script; a network whose neuron runs a tool by name; the trace shows its answer |
| P1 | teardown: SIGTERM the mounter, wait, remove the directory, on success, failure and signal | the same test asserts the directory is gone and no mounter survives |
| P2 | `--mount-root DIR` puts the mount where the caller names, so resources are reachable by path | a neuron `cat`s a resource; `may.read` covers it |
| P3 | the refusal paths: no mounter binary, a mount that never appears, `--peers` together with `--mount` | three tests, each a clear stderr line and a non-zero exit |

## Decisions, taken

1. **Shape A** (a run flag and `PATH`, no SPEC change), built: `run --mount URI`
   with `--mount-root` and `--mcpfs`; decision record 0027.
2. No reserved environment name; tools ride `PATH`, resources are reached by a
   path the caller names.
3. Every mount point must be fresh. With one URI, an existing `--mount-root` is
   refused before the mounter starts. With several, the root may already exist
   as a parent, but each `mcp-N` must be fresh; teardown removes only those fresh
   children and leaves the parent and its unrelated contents alone.
4. Teardown is bounded for each engine-owned helper, including each `fusermount3`:
   an initial wait of at most 2 seconds (zero for the mounter, which gets SIGTERM
   as soon as unmount finishes), then 2 seconds after SIGTERM, then 2 seconds
   after SIGKILL to reap the child and see its process group disappear. A helper
   stopped and reaped by escalation is cleaned up; one still live or unreaped is
   reported as `mount cleanup failed` and the run exits 1 rather than hanging or
   claiming success. A failed unmount is also reported. On a non-FUSE host running
   the stand-in lifecycle, an absent `fusermount3` remains a no-op.
