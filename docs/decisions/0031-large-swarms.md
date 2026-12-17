# Decision record 0031: large swarms, as a shape the engine knows (2026-12-16)

**Status: decided** (Kevin, 2026-12-16: "yes to both", accepting this record and the start of step 1).
Step 1 is built (v0.13.0). Step 2, `count` and `group`, is built (v0.14.0; Kevin, 2026-12-16: "build count and
group"). Step 4, tallies, is built (Kevin, 2026-12-16: "yes build step 4"), ahead of step 3. Step 5's first half, `share` (0030 step 3), is built (Kevin, 2026-12-16, authorized the
build); step 3 and the multicast half of step 5 (0030 step 4) wait for Kevin's go. Kevin, after the drone swarm reached 1,233 drones: "i think we should look at this
as a structural problem since we will want the engine to be able to support large swarms like this".
[Decision 0030](0030-many-calls-few-connections.md) made one call cheap (kept connections, step 1, in
v0.12.0). This record is about what is still paid *per drone*: in the network file, in the hub, in the
record, and for whoever watches.

## What the 1,233-drone show measured

agent-neuron-demos `swarm` (main 66d4d82, release engine v0.12.0, an 8-core laptop): a `control` source,
a `world` serve neuron, a `camera` and 1,233 drones, each an `http` neuron on one local host. Every
200 ms the world's answer goes to every drone, and each drone answers where it flew to.

| | per tick | over the 325 s show |
|---|---|---|
| drone calls | 1,234 | 1,543,734 |
| events recorded | about 3,700: for each drone an `answer`, the `signal` that answer becomes, and the world's `quiet` to it | 4.6 million, a 102 MB stream |
| input lines into `world` | 1,234, one per report, and as many `quiet` replies | 1.5 million |
| network file | 1,235 entries, nearly identical | 500 KB |
| `check` warnings | 1,234, the same one per drone | |

It flew well: every formation settled, no two drones nearer than 2 m, no call failed and no report lost.
But four costs grow with the number of drones, and each was met by a workaround outside the engine:

1. **No join.** A tick's 1,234 reports reach `world` as 1,234 separate inputs, each answered with a
   `quiet`. The world counts them itself to know when a tick is whole. `threshold` (5.2) groups by trace,
   and a tick's reports do share the tick's trace, but it cannot serve: it holds *every* input of the
   neuron, so the tick from `control` would wait with the reports (and the reports wait on the world's
   answer to that tick: a deadlock), and a group short of one sender is dropped whole at `within`.
   SPEC Appendix B already lists the missing piece: "a join for the items of one `each` answer".
2. **The record copies.** A drone's report is recorded twice, as its `answer` and as the `signal` it
   becomes, with the payload in both; the world's `quiet` to each report is a third event. This is
   0030 step 2 ("the trace refers, it does not copy"), not yet built.
3. **Alike neurons are declared one by one.** 1,233 entries that differ only in a number; 1,234 links
   to them and 1,234 back. A network of that size is generated, not written, and `check` repeats itself
   per drone.
4. **Watching a big run means reading all of it.** The stream is every event or nothing. The demo's own
   harness held all 4.6 million in memory (its one-second stalls, fixed in the demos by not reading
   them), and agent-neuron-viz needed its bridge to sample one drone in *k* (branch `feat/view-pane`)
   to draw the run at all.

And the 1,234 calls a tick to one host, each its own HTTP request, are 0030 steps 3 and 4
(`share`, multicast per peer): decided, not yet built.

## The proposal

Five steps, each its own contract commit, each useful without the others. Field budget: three new
fields in the network file (`gather`, `count`, `group` on a link end) and one event field.

### 1. Gather: a neuron's fan-out answers back to it as one input

- An option on the neuron that fans out: `"gather": true`, with the existing `within` (run, serve, http).
  When one emission of this neuron (an answer forwarded to many, or the forwards of one `each` answer)
  comes back to it on the same trace, from the neurons it went to, those returns are held and delivered as
  **one call**, shaped as a threshold call is: `{"payload", "inputs", "from"}`, inputs in arrival order,
  `from` who sent each (SPEC 3.1, 5.5).
- *As built, changed from the proposal:* `gather` is `true` and reuses `within`, not an object of its own;
  the call's value is threshold's shape with `from` added, not a new array of pairs, so a neuron that
  reads threshold calls reads gathered ones; the returns of one gather do not make each other stale (the
  keyed items of an `each` answer to one neuron would otherwise reach it as the last one only); it sits on
  the entry that names a neuron's file, as `within` does; it is not on a `network` neuron (whose own forwards come from
  inside it) and not in a neuron's own file (SPEC 2.10); and it does not combine with a `threshold` above 1.
  Format minor 0.13.
- It is delivered when every neuron the emission went to has returned or ended its call without
  returning (quiet, error, drop), or at `within`, with what has come. A return after that is dropped,
  reason `late` (phase `waiting`), and recorded; nothing is lost silently.
- Inputs that are not returns of an emission (the tick from `control`) are not held: unlike
  `threshold`, gather sorts by *what the input answers*, not by who the neuron is.
- One call of the world per tick instead of 1,234, and one `quiet` instead of 1,234. The demo's world no
  longer counts reports to know a tick is whole. It is also the join Appendix B lists for `each`.

### 2. The record refers (0030 step 2, brought forward)

- As decided in 0030: a call's events carry the signal's `id`, not its `to` and payload again. Also: an
  answer forwarded to its links is one event, not an `answer` and then a `signal` with the same payload.
  The trace goes from three events a drone a tick to one, and from 102 MB to about a third.
- TRACE gains a minor (`trace` 1 to 1.1, decision 0029); `examples/trace/replay.mjs` reads both.

### 3. Many alike neurons as one entry: `count`, and a group as a link end

- An entry may say `"count": <n>` (at most 100,000): it declares *n* neurons, `<id>-0` ... `<id>-<n-1>`,
  each a copy of the entry. Where the entry has `args` (decision 0022 S4) or a URL, `{i}` in them is the
  copy's number.
- A link end may name the entry's id with `"group": true` (`{ "from": "world", "to": "drone", "group":
  true }`): one link for every copy. The copies are ordinary neurons everywhere else: in routing,
  the trace and describe; `describe_network` gives each, and the entry they came from.
- `check` reports a problem of a counted entry once, with the count.
- The swarm's network file is ten lines, whatever its size.
- *As built:* SPEC 2.11, format minor 0.14. `count` is on `run`, `serve` and `http` entries, inline or
  naming a neuron's file (where it sits on the entry, as the network's), not on `source`, `human` or
  `network`. `{i}` is replaced in the command (an entry's `args` included) and the URL. One end of a
  group link names a counted entry, the other one neuron; two counted ends are refused, not decided. The
  file is checked as written and expanded where it is loaded (`net::load`), so `check` says an entry's
  problem once ("for each of its N copies") and nothing past loading knows of `count`. `describe` gives
  each copy with `copyOf`; the trace header lists every copy, as before, with no new field. One file
  declares at most 100,000 copies in all (the record's cap was per entry; ten entries of 100,000 took
  1.4 GB to load). A peers file can already place one copy by its id; placing the entry is later.

### 4. A stream for watching: `--stream-every <ms>`

- Beside the full stream, an engine flag that writes, every *ms*, one `tally` event per link and per
  neuron that had traffic: counts by event type, by error code and drop reason, and call times (least,
  median, most). Small whatever the run's size. A viewer of a big run reads tallies and samples what it
  draws; the trace stays whole for whoever needs it.
- SPEC 9 (observers) gains the event; TRACE gains it as an observer-only event (not in the trace).
- agent-neuron-viz's bridge sampling then becomes the engine's job, or goes.
- *As built, changed from the proposal:* the flag is `--tally <path>` with `--tally-every <ms>` (a second
  unless said), not `--stream-every`: the tallies go to a stream of their own, so `--stream` stays the
  trace event for event (9.1) and a watcher reads the small stream alone. Windows are of the run's clock
  (`t`), so the same events give the same tallies. A counted entry's copies are tallied as the entry, with
  `copies` (how many had traffic): the swarm's tallies are a few lines a window whatever its size. A call's
  time runs from its signal's `t` to its end's (an answer, quiet, error, unknown or drop). SPEC 9.2, and
  optional: an engine MAY offer it. No format version moves.
  The 1,233-drone KFTCDA.COM show (59 s) wrote 540 tally lines, 77 KB, beside a stream of 732,000 events,
  232 MB; the flight was the same (every report on time, closest pass 2.63 m).

### 5. One request for many entries (0030 steps 3 and 4, unchanged)

- *As built:* `share` is built, SPEC 2.10 and 3.2, format minor 0.15; its record is 0030 step 3.
- `share` for one process holding many entries, and multicast per peer: the world's view to 1,233
  drones on one host or one peer crosses once. Gather (step 1) is their return path: many answers back
  as one input.

## What it costs

- Gather is new routing (a hold keyed by emission, not by trace and sender) and a new drop reason. It
  needs fixtures: all return; one is quiet; one fails; one is late; two emissions on one trace stay
  apart; an `each` gathered.
- `count` and `group` touch loading, `check`, describe and the schema, not routing: the copies are
  expanded when the file is read.
- The record change is the one decided in 0030, plus folding an answer's forward into its event.
- `--stream-every` is an observer flag; nothing in a run's meaning changes.

## Acceptance

At 1,233 drones, the same show, on the engine with steps 1 to 4:

- the world's calls a tick: 1 (from 1,234); its `quiet`s: 1;
- events recorded a tick: about 1,240 (from about 3,700);
- the network file under 2 KB, `check` printing each warning once;
- agent-neuron-viz drawing the run from tallies and the trace, with no sampling of its own;
- still: every formation settled, no pair under 2 m, no call failed, no report lost.

## Build order

1. Gather (the largest gain, and the join Appendix B has waited for).
2. `count` and `group` (manageability: the swarm is then a file one can read).
3. The record refers (0030 step 2).
4. `--stream-every`.
5. 0030 steps 3 and 4, as decided there.

## Not decided here

- Gathering across traces, or by a key instead of an emission.
- A gather that delivers in batches before everything has come (streaming).
- Placing copies of a counted entry on different peers (built: [decision 0032](0032-copies-across-peers.md)).
