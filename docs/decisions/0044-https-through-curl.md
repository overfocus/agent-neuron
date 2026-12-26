# Decision record 0044: `https` through the system's `curl` (2026-12-25)

**Status: decided (Kevin, 2026-12-25): A, the system's `curl`**, for `http` neurons and the MCP neuron together, with a warning
for a key sent over plain `http`. Not built yet.

## The problem

The engine refuses `https`: it uses the standard library only, and that has no TLS. [Decision 0009](0009-rust-engine.md) left it
until "a dependency policy ever exists". Nobody had met the gap, since `http` neurons were pointed at local servers.
The MCP neuron ([decision 0043](0043-a-neuron-that-calls-an-mcp-server.md)) meets it at once: a hosted MCP server is on `https`,
and the way round it today is a bridge program on stdio.

## The options

| | A. The system's `curl` | B. A TLS crate | C. Stay as we are |
|---|---|---|---|
| Dependencies of the build | none | a crate and its tree, fetched | none |
| Who mends a hole in the crypto | the operating system | we do, with a release | the bridge's author |
| Certificates | checked, against the system's roots | roots to ship or to find | the bridge's business |
| `https` for `http` neurons and MCP | yes | yes | MCP only, by a bridge |
| Peers over TLS | no | possible | no |
| Per call | a process, and a new TLS connection | a kept connection | a bridge process |

**Recommendation: A.** The engine already does this for the other thing it has no crypto for: approvals are signed and
checked by `ssh-keygen` ([decision 0040](0040-approvals-across-machines.md)). The rule "standard library only" stays whole.

TLS between peers is not a reason to choose B now. What peers lack is a way to know each other
([decision 0038](0038-a-placed-network-node-is-not-read.md)), and encryption without that settles little. If that is taken up,
the crate question is reopened there.

## What was measured

`curl` 8.7.1 on macOS, 2026-12-25, against a local server and public test hosts:

| Question | Found |
|---|---|
| Can the key stay off the command line? | Yes. With `-K -` the address, the headers and a body of 1 MB all went in on standard input. |
| Does a stream arrive as it is sent? | Yes, with `-N`: events sent 0.4 s apart arrived 0.4 s apart. |
| Is a bad certificate refused? | Yes: expired, wrong host and self-signed, each exit 60. |
| Does the user's `~/.curlrc` change a call? | Yes, unless `-q` is the first argument. |
| What does the process cost? | About 9 ms a call on plain HTTP. The TLS handshake comes on top and was not measured. |
| Does `curl` say whether the request was sent? | Its exit code does. Its `size_request` does not: it was 0 even for a request that arrived. |

## The shape

- **`http://` is as it was**: the engine's own client, with its kept connections. `https://` goes to `curl`, one process a call.
- **The command** is fixed: `curl -q -K - -sS -N --proto =https`, and everything about the call is on standard input. No `-L`:
  a redirect is not followed, as today (SPEC 3.3), and there is no option to skip the certificate check.
- **How a call ends** (SPEC 11.3). `error` says that it did not happen, so it needs a reason to be believed:

| `curl` ends with | It means | The call |
|---|---|---|
| 1, 2, 3, 5, 6, 7, 35, 60, 77 | refused, not found, not connected, no TLS, a bad certificate: the request never went out | `error`, never sent |
| any other failure (18, 28, 52, 56, ...) | it may have been sent | lost: for an effect, `unknown` |
| 0 | there is a response, with its status | as for `http` today |

  The first row is a list of what is known, and a code that is not on it counts as lost.
- **Before the run**: a network that names an `https` URL needs `curl`. Without it the run is refused at the start, with the reason.
- **A cancel** ends the process. It is in the engine's hands as every program is (`host::spawn_group`).

## What it costs

- One module that writes the configuration and reads the ending, used by `http.rs` and `mcp_neuron.rs`.
- SPEC Appendix C (`https` is no longer refused) and the lines that say so in the README and CONTRIBUTING. No field, no format minor,
  no fixture: the fixtures cannot reach an `http` call, so its tests are the engine's, with a local server and a certificate
  of the test's own.
- To be found out while building: which `curl` is old enough to lack something here, `run --confine` (a confined neuron goes through the
  engine's proxy, and the child would have to), and how a body with bytes that need escaping is written.

## What it does not do

- Keys for `http` neurons: 3.3 has no authentication, and this adds none. The MCP neuron has its `--bearer-env`.
- Serving `https`: the desk, `mcp --listen` and `peer` stay on plain connections.
- Client certificates, and a private root that the system does not trust.

## Decisions, taken

1. `curl`, and no TLS crate.
2. `http` neurons and the MCP neuron at once: one module, and one rule to explain.
3. A key over plain `http://` to another machine is readable on the way. With `--bearer-env` and a plain address that is not this
   machine, the MCP neuron warns and goes on. It does not refuse, since private container networks use such addresses.
