# Decision record 0030: many calls, few connections (2026-12-16)

**Status: decided (Kevin, 2026-12-16: "yes" to accepting it and starting step 1). Step 1 built; step 3
built (`share`, 2026-12-16, with 0031 step 5's first half, Kevin having authorized the build); step 4
built (2026-12-17, Kevin having authorized the build); step 2 deferred (Kevin, 2026-12-19: the record is compressed instead (`.gz`), about 4.8x by the engine's writer (system gzip gets 6.5x) on a 200-a-side battle, against an estimated 14 to 50% for step 2, which would change SPEC 7.2 and about 300 fixtures).** Kevin asked what a network of a thousand drones flying
programmed formations would need, then for a prototype (agent-neuron-demos `swarm`), then for solutions that
also serve the mesh sidecar (`agent-neuron-mesh/DESIGN.md`, local), with efficiency, manageability and scale
all counted.

## What the prototype measured

The `swarm` demo: a `control` source, a `world` serve neuron that keeps every drone's position, and *n*
drones, each an `http` neuron on one local radio host. Each tick (200 ms) the world's answer goes to every
drone and each drone answers where it flew to. Measured on an 8-core laptop, release engine at 974bbde:

| drones | drone calls a second | reports per tick | clock against schedule | failed calls | system CPU |
|---|---|---|---|---|---|
| 50 | 250 | 100% | 1.00x | 0 | low |
| 200 | 1,000 | 31% | 1.39x | 35,906 (timeouts, then `Can't assign requested address`) | 385 s in 84 s |
| 1,000 | 5,000 | 14% | 2.81x | 38,707 | 422 s in 95 s |

The drones' own work is small (a thousand distance checks each a tick). The limit is what each call costs the
engine:

1. **A thread and a new TCP connection per `http` call**, with `Connection: close` (`rust-engine/src/http.rs`).
   At 1,000 calls a second the machine runs out of local ports (TIME_WAIT), and the rest wait and time out.
2. **The peer wire has the same shape** (`peers.rs`: "one call at a time per connection", cancel by closing
   the socket). A thousand neurons placed on a peer would be a thousand connections, so through the mesh
   sidecar a thousand encrypted sessions or a pool the sidecar must invent.
3. **One process per `serve` entry.** A thousand drones as serve neurons would be a thousand node processes,
   about 30-40 MB each: more than the machine has. That is why the prototype used `http`.
4. **The trace copies a signal's `to` into every call's event.** The world's 1,000-id `to` went into each
   of 38,774 error events: 357 MB of a 368 MB stream.

## The decision (proposed)

One idea under four steps: **a connection, and a process, carry many calls; a call is a line on it, not a
thing of its own.** Level 1 already works this way on a pipe (calls tagged `re`, `cancel`, `ping`,
`maxInflight` in `ready`). The steps take that shape to sockets, to shared processes, and to the peer wire,
so the mesh sidecar carries one stream per pair of machines whatever the swarm's size.

### 1. The http client keeps its connections (no normative SPEC change; Appendix C, informative, records it)

- Per origin (host and port), the engine keeps HTTP/1.1 connections open between calls: a worker thread per
  kept connection, not one per call. A call goes to an idle worker when there is one and opens a new
  connection when there is not. **No call waits for a connection**: SPEC 2.4 says a call an engine holds back
  for a limit of its own has not started (its timeout does not run, it is never `unknown`), so a cap here
  would be a held state the engine must own, like `--at-once`. 16 a host was proposed; the review showed a
  call waiting behind it timing out unsent, so there is none. Reuse alone ends the port exhaustion.
- A connection is kept after a response whose end is known (a `Content-Length`, a 204 with no body, a chunked
  body read through its trailers) that did not say `Connection: close` and was HTTP/1.1. A cancel closes the
  connection it was on (HTTP/1.1 cannot cancel one request on a shared connection).
- **Before a kept connection is used it is looked at** (a non-blocking peek): one the server closed, or on
  which it sent something unasked (a 408, a late body), is dropped and a new one opened.
- **A resend only without `effect`.** A request on a kept connection that still failed before any byte of a
  response is sent once more on a new connection, only for a neuron with no `effect`: the server may have
  acted before it closed, and an effect neuron without `retry` is never started again (SPEC 11.3).
- SPEC 3.3 says nothing about connections; Appendix C records the engine's. Tests in `tests/http.rs`: three
  rounds of 100 calls on at most 100 connections; three in turn on one (chunked, through its trailers); a
  `Connection: close` or a dropped kept connection never fails a call; an effect call is sent once and is
  `unknown` when the server closed after acting; 65 slow calls at once all answer; a 204's late body never
  reaches the next call.
- **Measured** (the prototype, 1,000 drones, 5 ticks a second, 24 s): every drone reported every tick, the
  clock ran at 1.00x, no call failed, 121,000 calls on 156 connections, 5 s of system CPU (422 s before).
  The stream was 63 MB for 24 s, still over step 2's aim.

### 2. The trace refers, it does not copy

**Deferred (Kevin, 2026-12-19, issue #109): step 2 is not built; the record is compressed instead.** Building
it changes SPEC 7.2's event shapes and about 300 of the 486 conformance fixtures (the runner compares every
field of every event), for an estimated 14% to 50% of the record. Gzip alone shrank a real 200-a-side battle
stream from 1,454,612 bytes to 222,946 (6.5x) with no change to the contract. So a `--trace` or `--stream` path
ending in `.gz` is written gzip-compressed, the content unchanged (TRACE.md "Compressed files"); the engine's own
compressor makes it 301,000 bytes (4.8x, 35 ms for the stream), and every reader in the repository reads either.
The text below stays as the design if the record must shrink further.

- A call's events (`error`, `answer`, `quiet`, the call's notes) carry the signal's `id`, not its `to` and
  payload again; the `signal` event already has both. TRACE gains a minor (`trace` 1 to 1.1 in the contract,
  decision 0029), and `examples/trace/replay.mjs` reads both.
- The engine builds a forward's payload once and shares it among its deliveries.

### 3. One process for many entries (`share`)

- A neuron file may say `"share": true` (a `serve` file only). Every entry naming that file is then one
  process: each signal line names the entry in `"as": "<id>"`, and with its `args` in `"args"`; the program
  keeps a state per `as`. `maxInflight` in `ready` counts across them. One option and one line field;
  without `share` nothing changes.
- A thousand drones become one process holding a thousand small states. Restart, health (`ping`) and logs
  are per program, not per drone: one thing to watch.
- A fixture pins it: two entries on one shared file see one process (the program counts its `hello`s) and
  their own `as`.
- *As built, changed from the proposal:* SPEC 2.10 and 3.2, format minor 0.15 (the record said 0.13, which
  `gather` and `count` have taken since). It is the fifteenth option, so the budget of 14 becomes 15; it sits
  in the neuron's file only, never on an entry. **Where it is resolved: in the engine, not at load.** `count`
  is a macro (its copies differ only in a name and a number, so `net::load` writes them out and nothing after
  knows), but a shared process is a runtime fact (its slots, its restart, its crash belong to every entry
  and to none), and each entry must stay a neuron of its own in the events, the trace and its thresholds. So
  `load` only records on each entry the file's resolved path and its `args` (`Node.share`), `check` judges
  the entries as written, and `Engine::plant_net` gives each entry the node that runs its calls
  (`INode.serve`: itself, or the first entry of its instance that names the same file). Everything the
  engine keeps for a process (`serves`, slots, queue, ping, restart, graces) is keyed by that node, so the
  one process has one of each.
- *As built, what the record did not say:* (1) an entry's `args` are not appended to the one command; they
  ride on its signal lines in `args`, with `{i}` replaced for a copy. (2) `as` is the entry's id, a copy's
  own id; the `hello`'s `neuron` and the notes about the process (`restart`, `term`, `kill`, `junk`) name the
  first entry. (3) Entries must agree on `timeout`, `env` (as a set) and `may`, as laid over the file; `check`
  refuses the entry that differs from the first, naming both. Entries had to be placed together (a refusal at the plant);
  decision 0032 replaced that with one process for each place.
  The rest an entry may narrow (`retry`) or sets for itself (`threshold`, `within`, `gather`, `cost`,
  `maxHops`) is per call, so entries may differ. (4) A counted entry's file command with `{i}` is refused:
  the copies would be many processes. (5) Sharing is within one instance of a network: two instances of one
  composed file share nothing. (6) A reply's `to` names links of the entry the call was for, not of the
  first. (7) Fixtures: a call entry may say `as` and `args` (CONFORMANCE 5.1), and a shared process's script
  is under its first entry (CONFORMANCE 5), since a scripted program cannot count its `hello`s; "one process" is pinned
  instead by what only one process shows: one script serves both entries, a crash fails both calls, and
  `maxInflight` holds across them. The real-process tests count the program's `hello`s and its pid. (8)
  Not built: the peer wire's multicast and multiplexed calls (step 4), so a shared process on a peer is
  one `serve_start` on the wire and its calls cross as the neuron's calls do now.

### 4. The peer wire carries many calls (P1)

- A peer connection carries calls tagged with an id, several at once, answered in any order, with
  `cancel` as a message (P2P.md already lists `cancel` for P1). The worker states its `maxInflight` in its
  `hello` answer; the driver never has more open.
- A shared serve process (step 3) placed on a peer is one process there and one connection to it.
- **Multicast per peer.** A forward to many neurons placed on one peer crosses the wire once, with the list
  of targets, and the peer delivers it to each. The world's view to 1,000 drones on one machine is one
  11 KB line, not 11 MB.
- For the mesh: one encrypted session per pair of machines, whatever the number of neurons or calls. The
  sidecar needs no pool, no per-call handshake, and no knowledge of calls; backpressure is the peer's
  `maxInflight`.

- *As built (2026-12-17), changed from the proposal or not said in it:*
  (1) The version is offered in the `hello`'s `v` (2). A worker answers `v` 2 with `maxInflight`; a v1 worker
  refuses ("this peer speaks wire version 1") or answers `v` 1 and the driver goes on with that connection as the
  first call's. The version is the engine's: no neuron-file option, no format minor, no fixture, no SPEC text.
  (2) **One link thread per peer** holds the connection; the decision thread only queues (`Peers::flush` runs
  before the engine waits, and before a cancel or an abort, so the calls of one forward leave together and a
  cancel never overtakes its call). Calls past `maxInflight` wait in the link in arrival order; a cut call
  waiting there never ran (the worker's own answer for a call cut before it ran), and its timeout runs while it
  waits, as at a worker's `--at-once` gate today. (3) A worker states `maxInflight` only with `--at-once N` (then N); without it the hello states none and the driver sends everything, as before step 4. (A default of 64 was tried and dropped: a call waiting in the driver's queue spends its timeout, so 200 slow neurons timed out that main answered. 1,000 programs started at once on a loaded machine can read as `quiet` through the 100 ms settle of decision 0001; that is issue #100 and the settle is left alone.) (4) A
  dead connection fails its open calls (`exit 127`, `unknown` for an effect that began) and the next call
  reconnects; calls still waiting go on the new connection. (5) The kill grace's abort of a call forgets it on
  the driver; it does not close the shared connection (that would fail the others), so a worker that never
  answered a cancel keeps the program until its own backstop (timeout plus 5 s); the driver's count of open calls then undercounts that program, which matters only under `--at-once`, where the worker's own gate holds. (6) **Multicast** is grouping
  at the flush: consecutive calls to one peer with the same `input` cross as one `calls` line (up to 1,024
  targets per line, so 1,000 neurons are one line and 2,500 are three). With a stated `maxInflight` the link sends when places are free and takes every message already in first, so the places several answers free together go out as one line; the bound is the places free at that moment, not the whole forward, and a lone freed place sends a lone `call`. For a shared serve on a peer
  (version 2 on the serve connection too) the signals of one forward that share their fields cross as one
  `signals` line, as many as the process's `maxInflight` lets out at once; the worker writes each program its
  own ordinary signal line. Each delivery is its own call, id, outcome and trace events. (7) A shared serve was
  already one process and one connection (one `serve_start`); step 4 adds the test and the `signals` line.
  (8) Serve connections are version 2 only for `signals`; a calls link and a serve link are separate
  connections (one process, one connection each).
- **Measured** (release engine, loopback, 8-core laptop): 1,000 counted `cat` neurons, one forward, placed on one
  peer: one connection and one `calls` line (a tap counted both), 1,000 answers, no error, 0.54 s against 0.36 s
  for the same run local. The `swarm` demo's drones are `http` neurons, which cannot be placed on a peer, so the
  demo was not run on one without changing the demos repo; the acceptance's last sentence is measured with the
  counted `run` neurons and with a shared serve (`tests/peers.rs`).

## What it costs

- Steps 1 and 2: no new field. Step 2 is a trace minor.
- Step 3: one option (`share`) on the neuron file, at the next format minor (0.13), and two optional fields
  on a level 1 signal line.
- Step 4: a wire version (`wire` 1 to 2); a v1 peer is still spoken to as P0.
- Out of scope here, and its own record if wanted: a spatial ground (positions by place, read by
  neighbourhood), links that change during a run, and a join for the items of one `each`. The prototype
  works around all three with its `world` neuron.

## Acceptance

The `swarm` demo at 1,000 drones and 5 ticks a second on one laptop, drones as one shared serve process
(step 3) and again as `http` neurons (step 1): every drone reports every tick, the clock runs within 1.05x
of its schedule, no call fails, the stream stays under 50 MB a minute. The same run with the drones placed
on a peer over loopback (step 4) holds one connection.

## Build order

1, then 2, then 3 with 4. Step 1 is the smallest and unblocks the prototype; 3 and 4 share the `as` and
multicast ideas and the mesh sidecar waits for 4.
