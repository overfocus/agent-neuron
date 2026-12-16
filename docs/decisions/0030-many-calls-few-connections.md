# Decision record 0030: many calls, few connections (2026-12-16)

**Status: proposed (2026-12-16), not built.** Kevin asked what a network of a thousand drones flying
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

### 1. The http client keeps its connections (no SPEC change)

- Per origin (scheme, host, port), the engine keeps idle HTTP/1.1 connections and reuses them; at most 16
  open per origin, more calls wait in arrival order. A fixed set of client threads, not one per call.
- A cancel closes the connection it was on (HTTP/1.1 cannot cancel one request on a shared connection); the
  pool opens another. A connection the server closed is retried once, for a request not yet sent.
- SPEC 3.3 says nothing about connections; this is the engine's business. The conformance fixtures cannot
  see it. A test in `tests/http.rs` counts accepted connections on a local server: 1,000 calls, at most 16.
- Expected: the prototype at 1,000 drones stops failing; what remains is the engine's per-call work, which
  this record's acceptance measures.

### 2. The trace refers, it does not copy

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
