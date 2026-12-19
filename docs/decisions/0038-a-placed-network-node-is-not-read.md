# Decision record 0038: a network node placed on a graph peer (2026-12-19)

**Status: decided (Kevin, 2026-12-19): every recommendation.** Issue #107. Building on `docs/decision-0038`.

## The need

A drone battle prototype (private, local) runs an arena network whose sides are each one `network` node
(`red`, `blue`), placed by the peers file on that side's own engine (`peer --network <side>.network.json`),
the way `demos/companies` places its pilot office. Each side wants to keep its strategy, its graph, to
itself.

Today the driver reads the file of every `network` node before placement is known:
`runner::load_network_tree` (`rust-engine/src/runner.rs:63`) loads every composed file the network names
and then runs the folds of SPEC 2.7 on them (`runner.rs:120-133`: `net::may_fold_error`,
`net::effect_fold_error`). Placement comes later, from `--peers`. So:

- With no `red.network.json` beside the arena's network, the run refuses: `cannot read`.
- With a placeholder there (one neuron running `false`), the battle is identical to the one with the real
  file: the placed node's graph is never run from the driver's copy.
- The folds then check the placeholder: the arena's `may` must cover the placeholder's inside, and the
  arena's `effect` must match whether the placeholder has an effect neuron. A placeholder can satisfy both
  while the real graph on the peer does something else. The check is of nothing real.

`load_network_tree` is called by `run` (`run.rs:123`), `peer --network` (`peers.rs:298`, a hosted graph
that is itself spread), MCP runs (`mcp.rs:1597`) and conformance (`runner.rs:139`).

## What SPEC already says

SPEC 2.6: sealing is between neurons, not against whoever holds the file. "A boundary that must hold
against the holder of the inside (one run by another party, say) is not a composed neuron: it is an `http`
neuron (3.3) to that party's own engine." And P2P.md's security posture is a pre-shared token per peer
inside a trusted network: peers were built for one operator across machines, not for parties who do not
trust each other.

So the battle uses a placed `network` node for something SPEC 2.6 sends elsewhere. That matters for the
choice: whatever the driver checks, it cannot check what another party's engine really runs. The arena's
real protections are the token, the node's `timeout`, and what the world program accepts as orders.

## The questions

### 1. What the driver does with a placed network node's file

- **A. Do not read it.** Pass the placement into `load_network_tree`. A `network` node placed on a peer is
  not loaded and not folded; the driver takes the node's own declared `may` and `effect` as its statement
  of the node, and the handshake already refuses a `network` node whose peer is not in graph mode (P0.5).
  Smallest change; the placeholder file goes away. The node's declarations are the arena's statement of
  what it allows, not a check of what the peer does.
- **B. Ask the peer.** As A, and the peer's `hello` reply adds the folded `may` and `effect` of the graph it
  hosts; the driver checks the node's declarations cover them and refuses the run if not. A wire minor (an
  optional field on `hello`). The peer reports on itself, so it is a declaration by the party that owns the
  graph, still not a proof.
- **C. No engine change.** Keep reading the file; document that a placed node needs a stand-in file whose
  `may` and `effect` match what the node declares, and that a party who must keep its graph private is
  reached as SPEC 2.6 says (another party's own engine), not as a placed composed neuron.

**Recommend A**, with B as a later step if a tournament between parties wants each side to state its
reach. A removes a file that is never run and a check that checks nothing; B adds a wire field whose answer
the driver still has to take on trust. C keeps a check that looks real and is not.

### 2. Where a placed node is known

The placement is in the peers file, so A needs `load_network_tree` to take it (or a set of placed node
ids) from every caller that has `--peers`: `run`, `peer --network f --peers g`, and MCP runs with peers.
Conformance and runs without `--peers` are unchanged: every `network` node is read, as today.

**Recommend: placement is an argument to `load_network_tree`**, empty where there is no peers file.

### 3. `neuron-engine check` without a peers file

`check arena.network.json` knows nothing of placement, so under A it would still want each side's file.

- **Read it if it is there, warn if it is not** ("not found: if 'red' is placed on a peer, its file is the
  peer's"), instead of an error.
- **Take `--peers` on `check` too**, and skip placed nodes as `run` does.

**Recommend: both**: `check --peers` matches `run`, and without it a missing composed file is a warning
that names the reason.

### 4. SPEC text and tests

- SPEC 2.6 (or P2P.md P0.5, informative) states that a `network` node placed on a graph peer is not read by
  the driver, and that its declared `may` and `effect` stand for it.
- Fixtures never open sockets, so the tests are in `tests/peers.rs`: a run whose placed node has no file
  beside it goes, and answers as the peer's graph; a placed node whose peer is in program mode is still
  refused at the handshake; a run without `--peers` still refuses a missing file.

**Recommend: P2P.md text (informative) plus one sentence in SPEC 2.6**, since what a run reads before it
starts is part of the contract of `run --peers`.

## What it does not decide

- Trust between parties: TLS, per-party identity, and what a run between parties who do not trust each
  other needs (P2P.md's posture) stay open.
- Whether `demos/companies` drops its copy of the pilot office's file: its own change, after this.

## Kevin's answers

Kevin, 2026-12-19: question 1, A (a placed network node's file is not read; its declared `may` and
`effect` stand for it; B stays a later step); questions 2 to 4 as recommended.
