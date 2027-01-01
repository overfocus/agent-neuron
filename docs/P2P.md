# P2P: one graph, several referees

**Status: planning note (2026-11-09); P0, P0.5, P1 and P2 built; P3, P4 and P5 planned.** The destination
and the placement rule below are accepted — [decision 0013](decisions/0013-p2p.md)
is the decision of record. P0 (one call on a peer, `run --peers`) and P0.5 (a
whole network as one neuron on a peer, `peer --network`) are built and gated, and so are P1 (cancel and `serve` over the wire) and P2 (placement by node path); the build order's gates give the counts of their day.
This note reads the Rust engine's own seams, names the three things "P2P" could
mean here, picks one, and puts a build order down with the contract cost of each
step.

## What "P2P" could mean, and which one this is

| | Shape | Keeps SPEC 6.2? | New contract | Cost |
|---|---|---|---|---|
| **A** | One referee per run; other hosts execute calls it dispatches | yes, unchanged | none at first | a hub: the referee is the single point of failure and the owner of the trace |
| **B** | Every peer runs the graph it hosts; a signal crosses a peer edge | per peer; a merged trace needs a rule | a wire format, placement, id scheme, cut routing, quiescence | the real work |
| **C** | Two engines, each with its own network file, wired at the boundary | each run, unchanged | none: this is already legal | one shim per boundary, and no rule spans the two runs |

**C is what the protocol already says.** SPEC 2.6: "A boundary that must hold
against the holder of the inside is not a composed neuron: it is an `http`
neuron to that party's own engine, which keeps its inside and its accounting to
itself." The engine has the client half (`http.rs`) and neither half of the
server side for injections: today the far side needs a small program that is
both an HTTP endpoint and a level 1 neuron. So C is real, ships this week, and
buys nothing but composition — threshold, staleness and budgets stop at the
boundary.

**This note plans B, built through A.** A is not a detour: the engine's host
boundary *is* the distribution boundary, so A is what B's first step looks like
from the inside (below). B is the one that matches the family's pitch — no
central controller, the graph is the referee — and the one the ground layer
(decision 0012) already assumes: a trail is shared state by construction.

## What the engine already gives you (the seam)

The Rust engine is a single-threaded decision core with every external
executor reporting into one queue. That is exactly the shape a peer executor
needs.

- **One queue, stamped at read time.** `Host` / `Post` / `Ev` (`host.rs:347`,
  `host.rs:66`) collect `L0Done`, `L1Line`, `L1Down`, `HttpDone`, `Desk`;
  `Engine::host_step` (`engine.rs:1173`) is the only consumer and advances
  `self.now` to the read's stamp. A remote call is one new `Ev` variant and one
  thread — the same shape `http.rs:85` and the desk's accept loop already use.
- **One reporting point.** `Engine::emit` (`engine.rs:686`) is where the trace,
  the live stream and the observer all see an event, and where sealing drops
  inner ones (`inst != 0`). A multi-peer trace becomes "emit also stamps the
  origin", one function.
- **Call lifecycle is already remote-shaped.** `Work` (`engine.rs:166`) carries
  `st`, `timeout`, budget reservation, effect marking, and `done` waits for the
  *program* to be gone, not for the reply (6.2 rule 6). A peer-held call has
  those fields already; `cancel` (5.4) is the only one that needs a wire.
- **Ids are opaque by rule.** "Ids (signal ids, trace ids) are opaque strings:
  compare them, never parse them" (TRACE.md), and the header names the scheme
  (`IDS_SIGNAL`/`IDS_TRACE`, `trace.rs:24`). A `peer-numbered` scheme is an
  addition the v1 reader already tolerates — no format break.
- **The ground is almost mergeable.** `GroundState.places` is `place ->
  (value, last write)` and `effective()` ages by `exp(-evaporate * (t-at))`
  (`engine.rs:42-76`). A deposit is additive and ageing is a pure function of
  time, so a folded list of `(place, v, at, origin)` merges commutatively. The
  current single pair per place *absorbs* the past on every write, which is the
  one thing to change before a trail can span peers.
- **The transport inventory, honestly.** `TcpListener` exists once, bound to
  `127.0.0.1` for the desk (`desk.rs:470`). `TcpStream` exists as a client
  (`http.rs`). `Cargo.toml` has no dependencies: no TLS, no crypto, no async.
  Whatever the wire is, it is hand-rolled TCP plus the JSON layer, like the
  MCP server and the desk.

## What breaks, and cannot be waved away

1. **The total order.** SPEC 6.2 promises one list two engines agree on. Across
   peers there is no single clock. The honest replacement: a hybrid logical
   clock (physical ms + counter, ~30 lines) per event on the wire, 6.2 holds
   *within* a peer, and a merged trace orders by `(stamp, peer)` — deterministic
   given the stamps, not equal to any single-engine order. Conformance is
   untouched (it never opens a socket); a merged trace is a new reading, and
   the merge rule has to be written down.
2. **Staleness.** 5.4 cuts *running* work, and running work lives on exactly one
   peer. Arrival-order dropping handles held and queued work for free; a running
   call needs a `cut {scope, key, value}` message to every peer. `ScopeKey` is
   `(instance, node)` (`engine.rs:82`) — instance ids are per-engine run numbers,
   so they need a peer namespace before they can be routed.
3. **Budgets.** `pools` is `trace -> Units`, reserved and committed inside one
   engine (`engine.rs:480` region). Two options: the trace's owner arbitrates
   every reservation (a round trip per call, and an owner per trace — not a
   controller per network), or the pool is split into declared per-peer shares
   at the plant (no coordination, weaker guarantee: one peer can starve while
   another sits on units). Recommend shares first, owner later.
4. **Quiescence.** "The run is over" (6.2 rule 6) becomes distributed
   termination detection: every peer must know that every other peer has nothing
   open, which is exactly issue #30 item 4. This is the keystone again — and it
   is a real algorithm (Dijkstra–Scholten over the signal traffic, or a
   heartbeat-and-view exchange), not a flag.
5. **Partition versus death.** A peer that stops answering may be dead or
   cut off. An effect call on it is `unknown` (11.3) either way, never retried;
   a peer that returns must not resurrect committed work. Call ids and the `re`
   discipline make that checkable per call.
6. **Security, with no TLS.** The desk's fence is loopback-only and dies with the
   run (`desk.rs:2`); a P2P run leaves the loopback by definition. Two choices:
   trust the network you run on (tailnet/VPN) with a per-peer pre-shared MAC as
   defence in depth — a hand-rolled SHA-256/HMAC, ~150 lines, known-vector tests
   — or no authentication at all, which is not defensible even on a lab. If
   humans must answer from another machine, the desk leaves loopback and 0008's
   rule list needs a new decision, separate from this note.
7. **Field budget (SPEC 2.8).** A placement field says neither how neurons
   connect nor how one decides — it is a third class, and the budget's question
   ("connect, or decide?") has no room for it without an argument. Avoid it:
   placement rides a side file passed at run time, the way `--grants` does
   (decision 0010). The network file stays the house rules; deployment stays
   the deployer's.

## The wire (first sketch, not fixed)

Newline-delimited JSON over TCP, one request/response per line, the MCP
server's framing without the JSON-RPC envelope. Versioned `v` like the
level 1 protocol; an old peer refuses a version it would misread. Version 1 is
one call at a time per connection. **Version 2** (decision 0030, step 4, built) is
many: the driver offers `v: 2`; a worker answers `v: 2` with its `maxInflight` (its
`--at-once`; a worker without it states none, and the driver sends everything), and the driver then holds one connection to the peer for
all its calls, never more than a stated `maxInflight` open, the rest waiting in arrival
order. A call cut while it waits in that queue is answered at once as never run; its trace differs from a
local `--at-once` wait (a `drop` with phase `waiting`): the engine sees a started call that was cut, so the
`cancel` and `term` notes are there. A forward crosses as `calls` lines of at most 1,024 targets; with a stated
`maxInflight`, only the places free when the link sends are filled, so a later forward's calls go out in groups of
the places that freed together, not as one line. Calls carry a wire id and are answered in any order; `cancel` names the id on
that connection. A peer that refuses the version ("this peer speaks wire version 1")
or answers `v: 1` is driven the old way, one call to a connection; a version 2
worker still takes a version 1 driver. A connection that dies fails the calls open
on it as a dead wire does today (`unknown` for an effect that may have begun), and
the next call opens another.

| Message | Direction | Carries |
|---|---|---|
| `hello` | both | peer name, `v`, the network tree's digest (FNV-1a over the file text: agreement, not authentication), the neurons it hosts; the worker's answer says `longest`, the longest call it runs in ms (decision 0042), and `confines: true` when it holds what it runs to its `may` (`peer --confine`, decision 0047); `claims` says that a program it runs may say what it used (SPEC 10.4), and a call that may is not sent to a worker without it; a `done` then carries `used` |
| `call` | driver to host | signal id, trace id, node id, hops, payload, replaces key, timeout, cost, `effect` (as built: `id`, `node`, `argv`, `cwd`, `env`, `input`, `timeout`, `may`, `claims`) |
| `holds` *(v2)* | driver to host, and back | before a confined run starts anything: the programs meant for this peer, each `node`, `program`, `cwd` and `may`; the answer is `ok`, or `error` with the first it cannot hold (decision 0047) |
| `calls` *(v2)* | driver to host | one `input` and a list of targets (`id`, `node`, `argv`, `cwd`, `env`, `timeout`, `may`, `claims`): the calls of one forward to many neurons on this peer; each is answered by its own `done` |
| `signals` *(v2)* | driver to a serve host | one `common` (the signal's fields but `re`, `as`, `args`) and a list of `{re, as, args}`: the signals of one forward to the entries of a shared process |
| `answer` / `quiet` / `error` | host to driver | payload, `to` resolved by the driver, replaces key; or the 6.1 code and message prefix |
| `cancel` | driver to host | signal id, the reason (stale, timeout) |
| `cut` | driver to all | scope, key, value — a newer input cut running work here |
| `deposit` | any to all | place, amount, at (the ground, replicated) |
| `settled` | host to driver | nothing open for this peer on this trace |

Caps match the local ones: 1 MiB payload, 1 MiB line, 256-byte keys. Auth: a
pre-shared secret per peer, a monotonic counter and a MAC per line, or an
explicit trust mode that says so in stderr.

**Two ways to carry it.** TCP to an `address`, with the token; or the input and output of a command, `through`, with `peer --stdio` at the other end and no token
([decision 0052](decisions/0052-machines.md)). The lines are the same. The worker's hello also says `engine`, its version.

## Build order

Each step states what it proves and which existing gate it must not move.

| Step | Scope | Proves | Gate |
|---|---|---|---|
| **P0** *(built 2026-11-09)* | `--peers <file>` flag; the peers file names addresses, tokens and neuron ids; a `peers` module; one loopback peer that runs a single `run` neuron | the seam: a call dispatched over TCP settles through the host queue and lands in the trace as a local one | `tests/peers.rs` (6 tests, all green); `cargo test` 98; `conform` 224/0/0 on five identical runs and `py/probes` 10/0/0, unchanged; a peer run's trace equals the local run's event for event, the wall-clock `t` zeroed |
| **P0.5** *(built 2026-11-09)* | a peer hosts a whole network as one neuron: `peer --network <file>` runs the file per call, injected at its `entry`, answered by its `exit`; placement may name a `network` node, and the driver plants no instance for it | the composition claim: a network is one neuron to another network, and a graph hosted by a peer can itself be spread (`peer --network f --peers g`) | `tests/peers.rs` (10 tests): a peer graph equals a local composed neuron event for event, a failing graph is the same `inner` error (sealed), a graph spread over two engines answers as a local one, a network node on a program peer is refused at the handshake |
| **P1** *(started 2026-11-09; **built 2026-11-09**: ~~a peer-hosted `serve` with slots and restarts~~, ~~budget reserve/commit~~)* | the full call lifecycle: ~~cancel~~ *(built: the peer stops the program and answers, so a cut writes the local notes and is not held for the grace)*, ~~`effect` on a dead peer is `unknown`~~ *(pinned)*; **a peer-hosted `serve` built** (`peer --serve`, the wire's `serve_start`/`ready`+`maxInflight`/`line`/`down`, the relay never holds its host, an unanswered start fails by the node's deadline per 0014's finding-5 cap; slots, `maxInflight`, a restart, a cancel and a crash mid-call act over the wire, event lists equal the local runs', commits `1d373f5`..`4191af4`); budget `reserve`/`commit` under the wire pinned by 0014's regression test (`2b571cd`); open: a cancel a hosted graph's engine reads, the graph boundary's `replaces` and composed `cost` | A is complete: one referee, many hosts | peers tests (26); `cargo test` 123; conform 224/0/0 unchanged, every 6.1 code exercised across the wire, conformance untouched |
| **P2** *(built 2026-11-09, re-scoped)* | **the routing half was already true under A** — the driver holds the graph, so a forward to a peer-hosted node is just another dispatch, and a cut reaches the peer that holds the work (the demo's west → east link proves it). What P2 became: **placement is a node path**, so a hosted graph places a composed node of its own — composition nests | that a graph can place a graph, and from outside it is still one neuron | `tests/peers.rs` (13): three engines, `outer → review(east) → audit(north)`, identical to the local run event for event; the demo runs four peers deep. Peer-numbered ids and a merged trace stay parked: they are B's, and no engine holds nothing today |
| **P1.5** *(built 2026-12-17, decision 0030 step 4)* | wire version 2: many calls on one connection, `maxInflight` from the hello, `cancel` by id, a v1 peer driven as before, a shared serve on a peer as one process and one connection, and a forward to many neurons on one peer as one `calls` (or `signals`) line | a thousand neurons on a peer are one connection; a mesh sidecar needs one stream per pair of machines | `tests/peers.rs` (70): the 60 earlier tests unchanged, and ten for v2; the multicast trace equals the local run's event for event; conform unchanged (no fixture, no format minor) |
| **P1.6** *(built 2026-12-17, decision 0032)* | placement by counted entry (`d`) and by range (`d-0..d-249`), the most specific key winning; a shared serve placed apart is one process for each place | a thousand copies over four peers are four keys and four connections; a shared counted serve split over peers is the local run's trace | `tests/peers.rs` (76): the old refusal of a shared file placed apart is replaced by seven tests (entry, range and mixed keys; each refusal; a split counted entry and a split shared serve equal the local run event for event; 1,000 copies over four peers); conform unchanged |
| **P3** | the ground over the wire: deposits as a folded list, `deposit` gossip, `select` draws read the merged trail | the colony layer on shared state; the P2P answer to 0012's open half | a two-peer colony fixture-shaped test: the same seeded draws as one engine when the deposits are unioned |
| **P4** | quiescence: termination detection over the traffic, `settled`/view exchange, the run's end across peers | issue #30 item 4, distributed | a run that ends only when every peer has nothing open; a partitioned peer keeps it open and then fails honestly |
| **P5** | the contract commit: decision 0013, SPEC section for placement and the wire's normative parts, TRACE.md's merged reading, a `peers` fixture area with a scripted peer | the change is the protocol's, not one engine's | the engine (three when this was written, one since decision 0023), fixtures 224 + the new area, five-run identity |

Sizing, honestly: P0 is a day, P1 a day or two, P2 and P3 are the real build
each, P4 is research (the algorithm is known; making it deterministic for
fixtures is not), P5 is a contract pass like 0012's.

A graph hosted by `peer --network` stays planted between calls, and its `serve` programs keep running
from one call to the next (`tests/peers.rs`). So a hosted graph called many times a second (each side of
a battle, called once a tick) wants `serve` programs: a `run` program pays a process start and the 100 ms
settle every call. A battle prototype measured about 6 ticks a second with `run` strategies and about 285
with the same strategies as `serve` programs, with the same results (issue #108).

## Placement keys (decision 0032)

The peers file's `placement` is `{key: peer name}`. A key is one of:

| Key | Places |
|---|---|
| `audit`, `review/wrap` | the node at that path (P2) |
| `d` | every copy of the counted entry `d` (SPEC 2.11) |
| `d-0..d-249` | copies 0 to 249 of `d`, inclusive; both ends copies of one entry |
| `d-3` | one copy |

The most specific key wins: a copy over a range over the entry. Two ranges of one entry that share a copy
are refused. A range that is reversed or spans two entries is refused when the file is read; one out of the
entry's count, or over something not counted, when it is read against the network. The copies on one peer are
one `calls` (or `signals`) line per forward on one connection (wire 2). The entries of a shared `serve` file
(SPEC 2.10) placed on one peer are one process there, so a shared file on several places is one process for
each place.

## Confining what a peer runs (decision 0047)

`peer --confine <file>` holds every program the peer starts to the `may` its call or start carries, with that machine's own
`tools`; one that carries none has the baseline of SPEC 2.9 alone. It does so whether or not the run asked. With `--network` it holds
the hosted file's programs to that file's own `may`s, and does not start if it cannot. `run --confine --peers` asks every peer it uses
first and is refused if one does not confine, cannot hold a program, or does not answer; each later connection is checked again by its hello.

This is the peer's word, not proof. The `may` comes with the call, so **whoever has the token still chooses what a program may touch**;
a ceiling in the peer's own file is not built.

A path is resolved once, when the peer first sees it, and kept for the peer's life, so a link a program puts in a folder's place moves no later grant. A
folder you move by changing a link (`current` to a new release) needs the peer started again. A confined run has all its paths looked at before it
starts; a run that does not ask has each looked at with its first call. Two graph peers that both confine cannot place neurons on each other: each asks the
other before it starts.

## Fixtures never open sockets

CONFORMANCE fixtures script programs and people on the virtual clock and start
nothing. A peer is therefore scripted on the virtual host like a program: the
fixture's script answers `call` messages, and `cut`/`settled` are scripted
facts. That is how B's non-local behavior gets pinned at all, and why P2 comes
before P5.

## What this deliberately does not build

No discovery (peers are named in the peers file; the file is the house rules),
no membership gossip, no consensus, no TLS, no DHT, no moving a live `serve`
between peers (a restart is local), no composed *node* split across peers: a
composed instance is placed whole, and its inside is one engine's. The inside can
still be peer-to-peer in the other sense — a peer started with `--network <f>
--peers <g>` runs `f` as instance 0, so `f`'s own nodes may be placed (P0.5) —
but a `network` node *within* an outer network is one peer's.

A `network` node the peers file places on a graph peer is not read by the driver (decision 0038): its
file is the peer's, so the driver needs no copy of it, does not fold it (2.7), and takes the node's
declared `may` and `effect` as the statement of it, not a check of what the peer runs. The handshake
still refuses it if the peer is in program mode. `check <file> --peers <g>` skips placed nodes the
same way; without `--peers`, a composed file that is not there is a warning, not an error. One limit: `check`
walks each file once, so a file two paths reach is placed by the first path it was reached by, where `run` judges
each path (a placement written for one path to a shared file may then pass `check` and still refuse a run).

## Decisions wanted

1. **Destination B, seam A.** Accepted (Kevin, 2026-11-09): peer execution under
   one referee first, partitioned referees as the target.
2. **Placement in a side file (`--peers`), not a SPEC field.** Accepted (Kevin,
   2026-11-09): keeps 2.8's budget whole until the shape is known; `check` gains
   a warning rule (a command that is not found is a warning only where that neuron
   is hosted).
3. **The clock rule:** a hybrid logical clock per peer and a merged trace ordered
   by `(stamp, peer)` — accepting that a multi-peer trace is deterministic but
   not equal to a single-engine one.
4. **Budgets:** declared per-peer shares first, an owner per trace later.
5. **Security posture:** pre-shared MAC per peer inside a trusted network, no
   TLS, desk stays on loopback in v1 (remote humans are a separate decision).
