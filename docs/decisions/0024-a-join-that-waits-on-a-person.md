# Decision record 0024: a join that waits on a person (2026-11-19)

**Status: decided 2026-11-19 by Kevin ("fix the engine card timeout"). Built on `feat/day-long-join`.**

## What happened

The first end-to-end feature run in agent-neuron-kftcda (portfolio issue #36, 2026-11-18) passed every
gate and then lost its result: the second desk card, the person's sign-off, timed out after an hour
unanswered. Two things combined:

1. **The join could not wait longer than an hour.** A `human` neuron's `timeout` may be a day
   (decision 0008), but the neuron that joins the person's answer with the run's summary
   (`threshold: 2`) holds the summary under `within`, and `within` was capped at an hour. A day-long
   card feeding an hour-long hold is an hour-long card. The SPEC table gave `within` no cap at all; the
   engine and the schema capped it at an hour.
2. **Nobody knew the second card was there.** The desk prints its address once per run (`desk: <url>`).
   A host watching the stderr sees the first card's arrival and nothing for the next one.

## The decision

- `within` is at most 86400000 ms (a day), the same as a `human` timeout: a held input may be waiting
  on a person. SPEC 2.4, the schema (`withinMs`), the engine's check and a conformance fixture
  (`human/a-join-may-wait-a-day-on-a-person`) say so. The default stays 10000.
- Every desk item announces itself on the run's stderr as it opens:
  `desk item: {item, neuron, title?, timeout}`, beside the existing `desk answer:` and
  `desk refused:` lines. It is a host's line, not a trace event; the trace is unchanged.

Nothing else changes: other kinds' `timeout` stays capped at an hour.
