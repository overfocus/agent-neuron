# Decision record 0039: inspecting the inside of a composed neuron (2026-12-20)

**Status: decided (Kevin, 2026-12-20).** Kevin asked for engine features that let a robot duel (a private
project) use the engine as much as it can; this one lets an operator watch a composed neuron's inside.

## The need

The duel's match network has each robot as a composed `network` neuron (`r0`, `r1`) whose inside is the
robot's parts: sensors, processors, actuators, a core. A builder page wants, live, what every part answered
each tick. SPEC 2.6 seals the inside: nothing in it appears in the outer trace or the live stream, and
`emit` in `engine.rs` drops every event of an instance other than 0. SPEC already says the sealing is between
neurons, not against whoever holds the file, and that "a separate inspection tool for the inside, keyed by
instance path, is an operator's tool and is not in version 0". This builds it.

## What is decided

- **A second stream, for the operator.** `run --inspect <instance path> --inspect-stream <path>`. `--inspect`
  is given once for each path, as `--mount` is (no comma list: one form). The path is SPEC 5.1's: ids joined by `/`. It names a composed neuron
  instance; the instances nested in it are included.
- **What a line is.** The event exactly as the engine builds it for the inner network, plus
  `"instance": "<path of the network the event belongs to>"`. Written as `--stream` is: flushed per event,
  gzip for `.gz`, failing open.
- **Sealing is unchanged.** The outer trace, `--stream`, tallies, the observer, printed answers and every
  neuron see what they saw. The inspection stream is not in the trace format and adds nothing to a trace.
  Without the flags `emit` does the same single comparison it did, and nothing is built or copied.
- **Refusals before the run starts.** A path that names no composed instance (including a plain neuron); a
  composed neuron placed on a peer (its inside runs elsewhere and is not planted here: inspect it on the
  peer, which is its own engine); one flag without the other; `--inspect-stream` naming the path of
  `--stream`, `--tally`, `--trace` or `--result`.
- **No change** to the network format, the trace format, the level 1 protocol or the peer wire. The release
  is a patch (v0.20.2).

## What it does not carry

The `exit` neuron's first reply is the composed neuron's reply (2.6 step 2): the engine makes no inner event
for it, and giving it an id would take one from the run's counter and move every later id of the outer trace.
Its payload is in the outer trace as the composed neuron's own answer. A watcher that needs the core's answer
reads that, or makes the core not the `exit`.

## Not decided here

An inspection over MCP, or of a hosted graph (`peer --network`); a way to ask for a window of the inside
rather than all of it.
