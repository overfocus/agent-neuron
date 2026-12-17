# Decision record 0034: where each item of an answer goes (2026-12-17)

**Status: decided, B** (Kevin, 2026-12-17: "go with itemsTo for each item"). A is not built and stays open
for a later decision. Built in SPEC 3.2 and 4.4 and the engine; fixtures under `spec/fixtures/each/`.

agent-neuron-life's busy neurons answer with `each` (2.4): `goods`, `kin`, `health`, `registry`,
`council`, `herds` and each `crowd-k` say several things per call, one item each. Today every item goes to
every outgoing link (4.4), or to the one subset a level 1 reply names in `to` (3.2), the same for all of its
items. So `goods` saying "Ana now holds 3 bread" to `ledger` also calls every other neuron `goods` links to,
and each of those programs reads the item only to ignore it. Life asked for links that carry only certain
payload keys (its order of wants after the idle line). It works around the problem with one broadcast
"plan" item that each consumer takes its part of (life decision 0007). All of these neurons are level 1
(`serve`).

Two ways to send each item only where it is meant to go:

## A. A link that carries only some keys (`carries`)

A link may say `"carries": ["take", "plant"]`, a non-empty array of strings. A signal goes along that link
only if its payload is a JSON object with at least one of those keys. The payload is passed whole, not cut
down to those keys.

- **Every signal on the link:** an injection from a source (4.1), a forward (4.4), each item of an `each`
  answer, a reply that names the link in its `to` (the link stays silent; this is not an error), and the
  ground's draw (4.5, which weighs only the links that carry the payload).
- **A link that does not carry a signal is treated as not in its `to`.** The signal event's `to` lists only
  the targets it reaches. With a key, the targets left out receive a cut (5.4, "a key reaches every outgoing
  link"), as the unnamed links of a reply's `to` do now. If no link carries the signal, it forwards nothing,
  like a `to` of `[]`.
- **A group link (2.11)** carries for every copy alike.
- **Costs:**
  - It adds a fifth link field (2.8's budget is 4 per link) and format minor 0.16.
  - It is the first rule where the engine routes by what is *in* a payload. `ground.deposit` reads payload
    fields, but only to write a value, never to route. 2.8 asks of a field "does it say how neurons connect,
    or how one decides?" A filter on content is a small decider in the file.
  - `check` cannot know whether the keys are ever sent; a misspelled key silently carries nothing.
- **What it gives:** routing changes without touching a program, and it works for level 0 (`run`) programs
  too, which have no reply envelope.

## B. A `to` for each item (`itemsTo`)

A level 1 reply on a neuron with `each` may carry `"itemsTo"`, an array as long as the `payload` array.
Each entry is a `to` (an array of ids, with 3.2's rules, counted entries included) or `null`, which takes
the reply's `to` or, without one, every link (or the ground's draw).

- **Errors** are the `protocol` error of 3.2: a length that differs from the payload's, an entry that is
  neither an array nor `null`, an id that is not a link, or `itemsTo` on a neuron without `each`.
- **Staleness** (5.4): the forwards of one answer stay one emission. With a key, an outgoing link that no
  item reaches receives a cut, as an unnamed link does today.
- **Costs:**
  - It is an optional field of the level 1 reply, not of the network file: no format minor, and the
    protocol's `v` stays 1 (3.2, Versioning: an optional field does not bump it). An engine without it
    ignores the field (3.2: unknown fields are ignored), so a program
    that sends it to an older engine still works, with every item going to every link as today.
  - Level 0 programs cannot use it (no envelope). A `run` neuron that needs it becomes a `serve`.
  - The program has to know its links' ids, as a `to` already requires.
- **What it gives:** the program decides where each item goes, and it already knows, since it made the
  item. The engine reads no payload, and the network file gains nothing. It is the per-item form of the
  existing `to`, which Appendix B's "Fan-out, later" leaves open.

## Recommendation

**B.** It keeps 2.8's line: deciders are programs, and the file says how neurons connect. Every neuron that
needs it today is level 1. It costs no file field and no format minor, and it leaves A possible later, if a
network author ever needs routing by content without changing the program. A is the better choice only if
routing must change without touching programs, or must serve level 0 programs.

Both together are allowed (B's `to` for an item, then A's filter on each link it names), but neither needs
the other.

## What life adds (agent-neuron-life, 2026-12-17)

- Life prefers B too. Its biggest win: `goods` links to `ledger` and `home`, and every item calls both, though
  only a `used` item with `for: burn` matters to `home`. That is about 270–390 calls to `home` per 6 ticks in
  one city profile, and B removes them.
- Life's stand-in neuron (life decision 0007) answers one plan per hour with a `to` naming the consumers.
  With B it could route each act to the one neuron it is for: simpler, but about the same number of calls.
- **What neither option solves:** an answer of a neuron with no outgoing links is cut to a 2,000-character
  preview on the stream (TRACE.md). Life keeps record neurons (`doors`, `ledger`, `town-k`, `register`)
  after its `each` neurons only so that each item is written whole as a forward of its own. That costs one
  call per item (about 48 a tick for `doors` alone). Two possible fixes, for a later decision: an `each`
  neuron's items written as events of their own even with no links, or a per-run setting for the preview
  limit.

## Acceptance (for whichever is chosen)

- **For A, fixtures under `spec/fixtures/routing/`:**
  - a link that carries only `take` passes `{"take":…}` and not `{"use":…}`;
  - an `each` answer whose items go by key;
  - a reply's `to` that names a link that does not carry the payload;
  - a cut to a link left out by its filter;
  - the ground's draw over carrying links only;
  - a group link that carries;
  - `check` refusing `carries` that is empty or not strings, and in a file of version `"0.15"`.
- **For B, fixtures under `spec/fixtures/each/`:**
  - `itemsTo` sending items to different links, in link order for each item;
  - `null` entries taking the reply's `to`;
  - a counted entry named for one item;
  - each `protocol` error;
  - cuts to the links no item reached.
- **For either:** life's `goods`, `crowd-k` and `health` can drop the "plan" broadcast workaround from life's
  decision 0007, so that each consumer is called only with its own items.
