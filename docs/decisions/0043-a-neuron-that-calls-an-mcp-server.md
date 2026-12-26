# Decision record 0043: a neuron that calls an MCP server (2026-12-25)

**Status: proposed.** Kevin asked on 2026-12-25 for the MCP neuron to be in the engine; the shape below (a command, not a
kind) is the recommendation, built on `feat/mcp-neuron`, and is his to confirm. It changes no network field, no protocol
message and no fixture.

## The problem

The whitepaper (7.1) proposed a neuron that wraps an MCP tool, and none was built. What exists goes past the case:

- `neuron-engine mcp` is a server: agents call the engine.
- `run --mount` ([decision 0027](0027-a-run-may-mount-mcp-servers.md)) puts a server's tools on every program's `PATH`.
  It needs Linux, and it gives the tools to every neuron of the run. A network in which one neuron may write and the
  others may not cannot use it.
- An `http` neuron sends no key and holds no session.

The case that asked: a gate in front of a memory server, where three checkers judge a claim and only one neuron may
write. Its author had begun an MCP client inside that neuron, and the next network would have begun another.

## The options

| | A. A command the engine ships | B. A kind, `mcp`, in the network file |
|---|---|---|
| In the file | `"serve": ["neuron-engine", "mcp-neuron", "--url", ..., "--tool", ...]` | `"mcp": {"url", "tools", ...}` |
| Costs | a command, a bullet in Appendix C | an eighth kind, fields for the address, the key and the tools, a format minor, the schema, `check`, peers, confinement, the viewers |
| `count`, `effect`, `silence`, `retry`, `may`, peers | work, as for any `serve` | each has to be said and built |
| Another engine | runs it if the program is there | has to implement MCP to be conformant |

**Recommendation: A.** The field budget's question (SPEC 2.8) is whether a field says how neurons connect. Which server a
program talks to does not: it is the program's business, as it is for every other program. The file still shows the server
and the tools, since they are arguments.

## What it does

- **Input** `{"tool", "arguments", "carry"}`, **answer** `{"tool", "result", "carry"}`. `carry` is any value, handed back
  unread. The neuron that asks can then be told what its question was about, and keeps no state between calls.
- **`--tool` is required, and is the whole list.** A tool that is not named is refused before anything is sent.
- **`ready` waits for the server.** The neuron opens the session and reads the server's list of tools first, so a run whose
  server is down, or lacks a tool, does not start (SPEC 3.2: readiness folds outward).
- **The server** is on stdio (after `--`) or on plain HTTP (Streamable HTTP, answers as JSON or as a stream).
- **The key** is named, never written: `--bearer-env NAME`, with NAME in the neuron's `env`. No other neuron has it.
- **How a call ends** is said so that `effect` can be believed (SPEC 11.3). An `error` says "it did not happen", so it is kept
  for what the tool or the server reports, and for what was never sent. When a request was sent and its outcome never
  came (a broken connection, a 5xx), the process ends: `crash`, and `unknown` for an effect. Nothing is sent
  twice, except a request the server refused because it had forgotten the session, which it did not act on.
- **A cancel** closes the wait, tells the server (`notifications/cancelled`) and replies `quiet`. The server may do
  the work all the same; MCP does not promise otherwise.

One change to the engine beside it: a first line that is an `error` without `re` (3.2: "the process itself failed") is
quoted in the refusal to start. It was a failed start before and still is, and the reason used to be lost.

## What it does not do

- **`https`.** The engine is std-only and has no TLS. A hosted server is reached through a program on stdio that speaks it.
- **OAuth, resources, prompts, sampling.** Tools only. A server that asks for something is told it is not offered.
- **More than one call at a time in one neuron.** `count` gives more, each with a session of its own.
- **Choosing a tool.** The asking neuron does; this one obeys, within its list.
- **Resuming a broken stream.** The call is lost, and said to be.
