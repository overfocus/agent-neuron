# Decision record 0032: the copies of an entry across peers (2026-12-17)

**Status: decided** (Kevin, 2026-12-17: "yes i want the fundamental support in the engine"). Built in the
engine, the peers file and SPEC 2.10, with no change to the network file.

Decision 0031 made a counted entry one line for any number of neurons, and 0030 made a shared `serve` file
one process. Placing them on peers was left over: a counted entry's copies could be placed only one key
each (a thousand keys for a thousand copies), and the entries of a shared file had to sit on one place,
which the engine refused ("share one process and are placed apart"). A swarm too big for one machine needs
both.

## What

1. **Placement by entry and by range.** In the peers file's `placement` (version 0, still no new field):
   - `"d": "b"` places every copy of the counted entry `d`;
   - `"d-0..d-249": "b"` places a span of its copies, inclusive, both ends copies of the same entry;
   - `"d-3": "b"` places one copy, as before; a node path (`review/wrap`, P2) as before; a counted entry
     inside a composed file takes the same keys with its path (`review/d`, `review/d-0..d-9`).
2. **Overlap: the most specific wins.** One copy over a range over the entry. Two ranges of one entry that
   share a copy are refused (neither is more specific). A range that is reversed, spans two entries, is out of
   the entry's count, or is over something not counted is refused with a message that says which; the first two
   when the peers file is read, the others at the plant, against the network.
3. **A shared serve is one process for each place.** The entries (and copies) of one shared file that are
   placed on the same peer are one process there; those placed on this machine are one process here. Each
   process carries only its place's entries: its `maxInflight`, its restart and its crash are its own. The
   `hello` and the process's notes (`restart`, `term`, `kill`) name the first entry at that place. The
   refusal is gone. A forward to the copies on one peer is still one `calls` or `signals` line (wire 2).

## Why

The placement is the deployer's, not the network's (P2P note 7), so it belongs in the peers file, and the
network file gains no field (no format minor). Ranges keep a thousand-copy placement at four keys. The
per-place process is the smallest rule that keeps a shared file's one state per entry (`as`) whole: an
entry's state never leaves its place.

## What it costs

- A placement key now has three readings (path, entry, range); `..` is not in an id, so a range is never
  mistaken for a path.
- A shared file placed on three places starts three processes, so its program's start-up is paid three times
  and it must not assume it is alone (a program keeping state for each `as` already does not).
- The one refusal test of the old rule (`entries_that_share_a_process_are_not_placed_apart`) is replaced by
  the tests below.

## Acceptance

`tests/peers.rs`: placement by entry, by range and mixed with the overlap rule; each refusal; a counted
entry split over two peers equals the local run event for event; a shared counted serve split over two peers,
or between a peer and this machine, is one process for each place and one connection to each peer, and its
trace equals the local shared run's; 1,000 counted neurons over four peers by four range keys use four
connections and every call is answered; a crash on one place of a split shared serve fails and restarts
that place's process only.
