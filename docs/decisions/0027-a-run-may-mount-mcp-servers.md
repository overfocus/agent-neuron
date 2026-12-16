# Decision record 0027: a run may mount MCP servers (2026-12-05)

**Status: decided (Kevin, 2026-12-05) and built.** Kevin asked agent-neuron to
support [mcpfs](https://github.com/openai/mcpfs) three ways — mountable as a
server, reachable over HTTP, and usable from inside a run — and this record is
the third: the run mounts a server, every neuron calls its tools like commands.
The shape (a run flag and `PATH`, no network field) is the one recommended in
[docs/MCP-MOUNTS.md](../MCP-MOUNTS.md), which carries the reasoning and the
alternatives.

## The problem

A neuron is any program, and programs that want an agent's tools need an MCP
client: a JSON-RPC transport, a session, a schema. mcpfs removes that need — an
MCP server becomes a directory whose tools are executable scripts — but
something has to start the mount, keep it alive exactly as long as the run, and
tell the programs where it is. The engine already owns the run's lifetime and
starts every program; it is the only component that can.

The SPEC blocks the obvious delivery: a program's environment is `PATH` and the
`env` names only (2.4). So either a new environment name is added by contract,
or the mount is delivered through `PATH`, which is already passed.

## The decision

1. **The command line declares the mounts.** `neuron-engine run FILE --mount URI`
   may repeat; `--mount-root DIR` names the mount point (one URI: the
   directory itself; several: `DIR/mcp-N`; default: a fresh directory under the
   engine's temp directory); `--mcpfs PATH` names the mounter (default
   `mcpfs-fusefs`, found on `PATH`). Every mount point must be fresh: with one
   URI an existing root is refused before the mounter starts; with several the
   root may exist as a parent, but every `mcp-N` must be fresh. Absent, a run is
   exactly what it was.
2. **`PATH` is the delivery.** Each mount's `tools/` directory is prepended to
   every program's `PATH`, and a bare program name resolves on that PATH before
   the spawn, since the child's environment is not what an exec searches. No
   network field, no new environment name, no exception to SPEC 2.4: the map
   does not know a mount exists, and the same map runs unmounted.
3. **The engine owns the mount's life.** It starts the mounter, waits up to 10
   seconds for the mount to show a listing, and on the run's normal end and its
   failure unmounts (`fusermount3 -u`), stops the mounter's process group and
   removes each fresh mount directory, never a caller's existing parent or its
   unrelated contents. A signal stops the mounter through the live-group
   registry, like every other group the engine started.
4. **Refusals, before anything runs.** `--mount` with `--peers` (a placed neuron
   executes on another machine and cannot see this host's mount); `--mount`
   with `--confine` (a confined program would need the mount root in every
   neuron's `may.read`, which this version does not add); a mounter that cannot
   start; a mount that never appears; a mounter that exits first. Each is one
   clear line on stderr and a non-zero exit.
5. **Tools only.** The mount's `resources/` are reachable by path when the
   caller names `--mount-root`; no reserved path is invented for them, because
   an invented path is a convention every engine would have to learn.
6. **Linux mounts; the lifecycle does not care.** mcpfs mounts on Linux (FUSE or
   virtio-fs). The engine starts whatever mounter it is given, so the lifecycle
   and the delivery are tested anywhere with a stand-in mounter; a real mount is
   documented and not part of this repository's gate.

## What it costs

- `rust-engine/src/mounts.rs`: start, wait, teardown (~130 lines).
- `rust-engine/src/host.rs`: the extra `PATH` directories, bare-name resolution
  on them, and two registry functions made visible.
- `rust-engine/src/main.rs`: three flags, their refusals, and teardown on every
  exit path of `run`.
- `rust-engine/tests/mounts.rs`: a stand-in mounter; a neuron that runs a
  mounted tool by name; the mount gone afterwards; the two refusals.
- `docs/MCP-MOUNTS.md` (the reasoning), this record, the `run` usage line.

## What it deliberately does not do

- A network field or a map-level declaration of mounts. The map stays portable;
  a host's mounts are the host's (like `cwd` and the commands themselves).
- A reserved environment name for the mount root. `PATH` covers tools; a
  resource path is the caller's to name.
- Peers and confinement. Both are refused with a reason rather than half-served.
- Windows. The engine is Unix-only (process groups, signals), and mcpfs is
  Linux-only.
