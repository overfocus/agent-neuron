# Decision record 0026: what crosses a link (2026-12-05)

**Status: decided (Kevin, 2026-12-05), and built.** Kevin, asked where an
infrastructure map's route details should live: "i actually am intrigued by the
idea of allowing links to be defined in the SPEC", and chose the descriptive
field on links over a side file — with a decision record and the engine.

## The problem

Decision 0011 gave a neuron `at`, and decision 0025 carried it into the trace,
so a tool can draw a network before any traffic: each neuron's box where the
author put it. A link is still only `from` and `to`. An arrow can be drawn, and
nothing can be written on it.

An infrastructure map needs that text. A network can already say what a
deployment is — a composed neuron per group or environment, a `source` for the
range called internet, an `http` neuron for a host outside, a `run` neuron per
machine (the mapping agent-neuron-infra is built on) — and the drawing wants
`tcp 443` on each edge, the way the source diagram has it. Without a link field
that text lives in a side file keyed by `from -> to` (the `--grants` pattern,
decision 0010): a second place to keep in step with the file, absent from
`describe_network`, and absent from the trace, which is the one artifact a
drawing tool may read (the stage's rule is that it never reads a network file).

The field-budget question is easy here. `label` does not say how a neuron
decides, and it does not change how neurons connect: it says what to write on
the arrow. It is descriptive in the class decision 0011 opened, the same class
`at` is in, and the same argument decides it.

## The decision

1. **A link may carry `label`**: a string of at least one character, a literal
   like every other value (SPEC 2), for people and tools. A link without one
   has no `label` member anywhere.
2. **It is descriptive, and only descriptive.** No engine acts on it: routing,
   timing, events and what a program receives are unchanged, exactly as `at`
   (decision 0011). A `label` is not a route an engine dials or checks. A link
   says who may message whom (SPEC 2.5); it does not claim a transport, and the
   engine still speaks to neurons, never to hosts.
3. **It reaches the two surfaces that draw a network**: the trace's link entry
   when the file gives one, and `describe_network` — both write through
   `trace::link_value`, so the two never describe one link two ways.
   `version` stays `1`: TRACE.md's compatibility rule already says a reader
   ignores a member it does not know (decision 0025 is the precedent).
4. **The field budget is spent**: a link is now `from`, `to` and `label`, three,
   replacing "2 per link" in SPEC 2.8, CONTRIBUTING and this record's own count.
5. **No structure in this version.** A label is free text, not
   `{protocol, port}`. Reading it as a real connection is a profile's business,
   not the protocol's: agent-neuron-infra gives it the grammar
   `protocol/port` (and `a:b -> c:d` for a mapping, as an ingress has), the way
   a drawing tool decides what `at` means. Structure no engine uses is
   vocabulary every engine carries and none acts on; if a later tool needs to
   compare ports without parsing, that is a new record with that tool's
   evidence.

## What it costs

- `spec/network.schema.json`: one property on `$defs.link`; the link stays
  closed.
- SPEC 2.5 (the field and its descriptive rule), 2.8 (3 per link, and the
  descriptive class names three), 7.1 (the trace's link entry).
- `rust-engine/src/net.rs`: `Link` gains `label: Option<String>`; `link()`
  accepts the key and refuses a non-string or an empty one, as it refuses an
  unknown field today.
- `rust-engine/src/trace.rs`: `link_value` writes it when set;
  `describe_network` (`mcp.rs`) reads the one shape.
- docs/TRACE.md: one optional line in the links block. CONTRIBUTING.md: the
  budget sentence and the descriptive-class sentence.
- One fixture (`spec/fixtures/descriptive/link-label-changes-nothing`) and one
  process test (`rust-engine/tests/real.rs`, `trace_carries_a_links_label`).

## Not decided here

- The label grammar. `protocol/port` is agent-neuron-infra's; a label that does
  not parse is still a valid label and still changes nothing.
- Whether a label ever becomes a checked claim (a probe comparing the label
  with what it found). That is a tool reading a trace, not an engine.
- A prose `description` on links, `strength` as a written field, and any other
  descriptive field: each needs its own record.
