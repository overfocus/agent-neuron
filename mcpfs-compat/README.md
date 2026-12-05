# mcpfs-compat

A compatibility harness for [mcpfs](https://github.com/openai/mcpfs) and
`neuron-engine mcp`. mcpfs exposes an MCP server as a filesystem; its FUSE and
virtio-fs adapters are Linux-only, but the crate that does discovery and the
file semantics, `mcpfs-vfs`, builds anywhere. This drives that crate against
the engine, so everything a mount depends on except the mount itself is
exercised: the catalog, the inode tree, resource files with their size and
MIME type, and a tool call.

It is a separate crate on purpose: the engine keeps its one-package
`Cargo.lock` (standard library only), and this harness is the only thing here
that fetches dependencies.

## Run it

```sh
cargo build --release
cargo run --release -- ../rust-engine/target/release/neuron-engine   # stdio
cargo run --release -- http://127.0.0.1:8787/mcp                      # Streamable HTTP
```

For the HTTP form, start the server in another terminal:

```sh
../rust-engine/target/release/neuron-engine mcp --listen 127.0.0.1:8787
```

The harness prints the mount root, the SPEC's size as the listing advertises
it and as the read returns it, the `user.mcp.uri` attribute, and a
`check_network` call on a temporary network. Exit code 0 is a pass.

## What it pins

- `resources/` and `tools/` exist; the mount root also has mcpfs's `search`.
- `resources/spec/SPEC.md` reads as the SPEC, and the listing's `size` equals
  the bytes read (a mount stats before it opens).
- `user.mcp.uri` is the resource's `spec://` URI.
- `tools/check_network` is an executable script node, and a call through the
  VFS returns the tool's JSON with no errors on a valid network.

## The pin

`mcpfs-vfs` has no release; the dependency pins the initial public commit
(`48b359f`, 2026-12-01). A mount is Linux-only and is not part of this
repository's gate; [docs/MCPFS.md](../docs/MCPFS.md) has the mount recipes and
says what is verified where.
