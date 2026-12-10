# agent-neuron through mcpfs

[mcpfs](https://github.com/openai/mcpfs) turns any MCP server into a read-only
filesystem: every tool is an executable script, every resource a file, and a
plain `cat`, `ls` or `grep` reaches them. The engine's `mcp` server is such a
server, so a mount gives an agent the engine as a directory — and, since a
neuron is any program, the same mount is usable inside a neuron without an MCP
client library.

mcpfs is a developer demo and mounts on Linux (FUSE, or virtio-fs in a guest).
This page says what the mount shows and how to make it; the compatibility it
relies on is exercised in this repository by
[`mcpfs-compat/`](../mcpfs-compat), which drives mcpfs's own `mcpfs-vfs` crate
against the server.

## What a mount shows

```
mcp/
  search                       the catalog search mcpfs provides
  tools/
    check_network              a script: --file PATH, or JSON on stdin
    describe_network
    run_network
    start_run
    poll_run
    read_trace
  resources/
    spec/
      SPEC.md                  spec://SPEC.md, with its size and text/markdown
      CONFORMANCE.md
      TRACE.md
      network.schema.json
    run/<job>                  a run's state, while it lives (run://{job})
    trace/<job>                a run's trace, once it has one (trace://{job})
```

`tools/<name> --help` prints the tool's description and schema, as mcpfs
generates it from `tools/list`; a call is a `tools/call`, so it goes through the
engine exactly as an MCP client's call does. `resources/spec/*` are the four
documents embedded at build, each listed with its `size` and `mimeType` so
`ls -l` is right before anything is opened.

## Mount it

The engine's server is stdio by default and Streamable HTTP on request:

```sh
neuron-engine mcp                       # stdio: one JSON-RPC line each way
neuron-engine mcp --listen 127.0.0.1:8787   # Streamable HTTP: POST /mcp
```

A local Linux mount, one server, stdio:

```sh
mkdir -p /tmp/neuron
mcpfs-fusefs mount /tmp/neuron stdio:// -- /path/to/neuron-engine mcp
ls /tmp/neuron/tools
/tmp/neuron/tools/check_network --file /path/to/workbox.network.json
cat /tmp/neuron/resources/spec/SPEC.md | head -40
fusermount3 -u -- /tmp/neuron
```

The same server over HTTP, which is what a mount on another machine (or in a
VM through virtio-fs) uses:

```sh
neuron-engine mcp --listen 127.0.0.1:8787 &
mkdir -p /tmp/neuron
mcpfs-fusefs mount /tmp/neuron http://127.0.0.1:8787/mcp
```

Several servers in one mount, with the engine as `neuron`:

```sh
mcpfs-fusefs mount /tmp/mcp \
  --server neuron stdio:// --command /path/to/neuron-engine mcp \
  --server docs https://developers.openai.com/mcp
```

For a guest, the host runs `mcpfs-virtiofs` on the HTTP or stdio form and the
guest mounts the virtio-fs tag; mcpfs's README has the QEMU options. Nothing
about the engine changes with the transport: same tools, same resources, same
session.

## The HTTP transport

`mcp --listen host:port` speaks the Streamable HTTP transport's subset that a
filesystem mount uses:

- one JSON-RPC frame per `POST /mcp` (or `POST /`), answered with
  `Content-Type: application/json`; a notification is `202 Accepted`;
- `Mcp-Session-Id` is 128 bits of fresh OS randomness, hex-encoded, minted at
  `initialize`. If that randomness is unavailable, initialization fails closed
  with `500 Internal Server Error` and no session. Every later POST needs the
  id: a missing id is `400 Bad Request`, an unknown or deleted one
  `404 Not Found`. Sessions coexist; `DELETE /mcp` requires a valid id and ends
  only that session (a new `initialize` opens a fresh one);
- `Host` must name the accepted connection's actual destination. On loopback,
  `localhost` names it too, and the port may be omitted for port 80. An
  `Origin`, when present, must be `http://<one-of-those-authorities>`; a
  browser or DNS-rebinding request from another origin is `403 Forbidden`.
  POST requires an `application/json` Content-Type (media-type parameters are
  allowed), else `415 Unsupported Media Type`. Duplicate Host, Origin,
  Content-Type, Mcp-Session-Id or Content-Length headers are `400 Bad Request`
  in either order;
- `GET` is `405 Method Not Allowed`: this server sends no unsolicited events,
  so a run's progress over HTTP is `poll_run` or the `run://{job}` resource,
  not a subscription stream (subscriptions exist on stdio, where the server can
  write them);
- bodies are capped at 8 MiB and connections are one request each, closed after
  the answer.

The session id separates clients; it is not general authentication. There is
no TLS, exactly as the engine's `http` neurons have none. Bind a loopback
address, or a network you trust, and put a proxy in front of anything else.

## Use it from inside a run

A mount can be the run's, not the shell's: `neuron-engine run` takes
`--mount URI` (repeatable) and puts each mount's `tools/` first on every
program's `PATH`, so a neuron calls a tool like any command with no MCP client
at all:

```sh
neuron-engine run net.json --inputs in.jsonl --mount https://host.example/mcp
# and in net.json:
#   {"id": "check", "run": ["check_network", "--file", "net.json"]}
```

The mount lives exactly as long as the run and is torn down after it;
`--mount-root` names the mount point (resources are reachable by path there),
`--mcpfs` names the mounter. `--mount` with `--peers` or `--confine` is refused
with a reason. The reasoning and the alternatives are
[docs/MCP-MOUNTS.md](MCP-MOUNTS.md) and [decision 0027](decisions/0027-a-run-may-mount-mcp-servers.md).

## What is not exposed

- **Skills.** mcpfs's `skills/` namespace follows the MCP Skills extension; the
  engine advertises none, so the mount has no `skills/` (mcpfs omits a namespace
  with no entries).
- **Prompts and sampling.** The server speaks the stable core subset: tools and
  resources only (see `rust-engine/src/mcp.rs`).
- **`conform`, the fixtures and human networks.** Deliberately unexposed: the
  desk is a person's page, not a tool result.

## Verified where

- `mcpfs-compat/` builds on macOS and runs mcpfs's discovery, resource reads
  (size, MIME, `user.mcp.uri`) and a `check_network` call through
  `mcpfs-vfs`, over stdio and over HTTP. Run it with
  `cargo run --release` in that directory, passing the engine path or an HTTP
  URL.
- The FUSE and virtio-fs adapters are Linux-only; a real mount is not part of
  this repository's gate. What the mount depends on — the catalog, the inode
  tree, the file semantics, the tool call — is what the harness exercises.
