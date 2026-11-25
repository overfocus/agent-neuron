# Decision record 0025: the trace carries `at` (2026-11-25)

**Status: decided 2026-11-25 by Kevin ("the coordinates and sizing should be able to allow depth to the
scene") and built.**

## The problem

Decision 0011 made `at` a descriptive field: a network file may say where each neuron sits, `[x, y, z]`, and it
is there for people and drawing tools. It also said the trace would not carry it, because "the trace records
what happened, and `at` never makes anything happen".

That is right about routing and wrong about drawing. The stage (agent-neuron-stage) draws a run from its trace
and nothing else: its own rule is that it never reads a network file, so a trace without `at` is a cast with no
blocking. Every character stands in the same plane, at a spacing the drawing tool invents. Depth - a nearer,
larger figure and a farther, smaller one - is a property of placement, and placement was the one thing a trace
withheld.

## The decision

1. **A trace's neuron shape carries `at` when the network file gives it one**: three numbers `[x, y, z]`, in
   the same unit and the same shape as the network file's. `trace::neuron_value` writes it, so the trace and
   `describe_network` describe one neuron one way (`rust-engine/src/trace.rs`).
2. **It stays descriptive.** No engine acts on it: routing, timing, events and what a program receives are
   unchanged, exactly as decision 0011 says. The trace's own header fields are untouched and `version` stays
   `1`: an added member is additive, and TRACE.md's compatibility rule already says a reader ignores a field it
   does not know.
3. **A neuron without `at` has no member.** Nothing is invented for it.

## What it costs

- TRACE.md's neuron block gains one optional line; the Rust writer gains the member and a shared number
  helper; `describe_network` stops adding `at` itself and reads the one shape.
- One real-process test (`rust-engine/tests/real.rs`, `trace_carries_a_neurons_at`) pins a neuron with `at`
  and a neuron without.

## Not decided here

- What a drawing tool does with it. The stage treats `x` as the floor position, `z` as depth (maxcot scales a
  member by `1 / (1 + z * 0.25)` and raises it by `z * unit * 0.12`), and ignores `y`; another tool may choose
  otherwise.
- Any other descriptive field on the trace. Each still needs its own record.
- A per-neuron size. A figure's size follows the camera and its `z`; a deliberate `body.size` on a character is
  a stage decision, not a trace field.
