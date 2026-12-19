# Decision record 0035: the journal, for the brain (2026-12-18)

**Status: decided (Kevin, 2026-12-18).** Questions 1 to 4 were answered as recommended, and 5 to 8
on the go "go with the recommendations"; the answers are at the end. Built so far: J0 and J1
(`feat/journal-j0-j1`, 2026-12-18); SPEC 4.5.1 took the line reading, the extra refusals (the members each
line kind needs), the definition of a run's start instant and the trace sentence from the draft in section 5,
and its `carried` is written when a run carried at least one place. J2 (the journal file, `feat/journal-j2`) is built too, with these departures: a hosted file may declare its own `ground`
(decision 0020 question 4, answered here; the driver's copy declares none), a deposit by a hosted file's `exit` neuron
is written like any other reply's, and MCP's `run_network` offers no journal. The rest follows section 7. This record revisits
[decision 0015](0015-durable-run-state.md) (the journal, decided 2026-11-10, built on `feat/durable-state` and
never merged) for one user: the brain. The record itself changes no engine code and no fixture.

## The brain, and what it asks of a run that ends

Kevin is making the brain a top-level concern: a body of markdown notes held in many vaults, each vault an
ordinary neuron run by one peer. A question fans out with `gather` (SPEC 5.5) and comes back merged. A write
is a signal to the one vault that owns the note, which applies it or refuses it: one owner, refusals and not
merges, no central controller. The ground (SPEC 4.5) is the salience trail: a read deposits on the notes it
used, deposits evaporate, and well-used notes rank first.

The notes outlive every run (they are files on their owner's disk). The trail does not. "The state lives for
the run; carrying it between runs is durable state" ([SPEC 4.5](../SPEC.md), lines 959-960), and the engine's
own list of gaps says it: "an open hold, the grants and the trail die with the run"
([rust-engine/README.md](../../rust-engine/README.md):906). A brain whose salience resets each time its owner
restarts a peer has no memory of use. This record says what the journal must be for the trail to last across
days, and what of 0015 still stands.

Checked on main `6b9ea94` (v0.18.2 plus #72), 460 fixtures.

## 1. What the brain needs from durable state

0015 gave four state classes one shape. For the brain they are not equal:

| State class (0015) | Does the brain need it? |
|---|---|
| Ground trail | **Yes. It is the whole first need.** Salience that lasts is a trail that survives the run. |
| Open holds (a `human` item waiting) | Not at first. Only when a vault's owner wants to approve a proposed write by hand (a write to a `human` neuron). Issue #30's case still needs it. |
| Grants (who may answer what at the desk, 0010) | No. A vault's program decides whether it applies a write; that is the owner's rule, not the desk's. Grants follow holds. |
| Accepted answers | No. A write's durable record is the note itself, on the owner's disk. The journal must never copy note text. |

What the trail needs that 0015 did not give it:

**a. A place per note.** SPEC 4.5 says "a place is a neuron id" ([SPEC.md](../SPEC.md):950). The engine
writes any string: `deposit.on`'s value becomes the place unread (`rust-engine/src/engine.rs`:4726-4729,
4747), and only the draw restricts itself to ids, reading the places named by link targets (:4788-4790). No
fixture pins either reading. A note's path is therefore already a place, in the engine if not in the text.
Options:

1. **A place is a string; the draw reads the places that are link targets' ids.** SPEC text catches up with
   the engine, one fixture pins a deposit on a place that is no neuron. No new field.
2. **Keyed places (0028 option C):** strength per (place, key) and a top-*k* select. 0028 said "C later,
   only on evidence" ([0028](0028-a-feed-per-neuron.md):88). A note path already carries what a key would, and
   the brain ranks inside a vault's program, not by the engine's draw.

**Recommendation: 1.** C stays where 0028 left it.

**b. More than one place per answer.** "A reply deposits at most one place" (SPEC.md:969), and the deposit
reads the whole answer as one object (`engine.rs`:4554, 4722-4725), so an `each` answer (an array) deposits
nothing. A read that used five notes can mark one. Options: (1) with `each`, every item is checked for a
deposit, as every item already draws its own link (SPEC 4.4: "With the draw of 4.5 each item draws its own
link"); (2) a recorder neuron after the vault, called once per item, whose reply deposits (life's workaround
for record neurons, [0034](0034-where-each-item-goes.md)). **Recommendation: 1, as a record of its own**
(a SPEC 4.5 change with fixtures, independent of the journal). The first brain demo can deposit one note per
answer and does not wait for it.

**c. A way to read the trail.** No program can read the ground ([0012](0012-the-ground.md):85, "Reading the
ground from a program", not decided). The draw reads it, but the brain ranks notes inside a vault, not links.
Options:

1. **The vault's program reads its own journal.** The journal is a file beside the run on the owner's machine;
   a line per deposit with a wall-clock `at` (below) lets any program age a value with one line of arithmetic.
   This makes the line format an interface programs rely on, which is a reason for SPEC text (section 5).
2. **The engine hands a program the ground**: a level 1 signal field carrying the values of named places, or a
   query message. A protocol change, its own record.
3. **Rank vaults, not notes**: place = vault id, and `select` routes a question to the warm vaults. Works today
   but contradicts `gather`'s fan-out to every vault, and ranks nothing inside one.

**Recommendation: 1 for the first slice; 2 only if a program other than the owner's must read the trail.**

**d. Evaporation across the time between runs.** SPEC 4.5's clock is run time: `at` is ms since the run's
start. The branch carried an entry by setting its `at` to 0 at the load, "the value stands as of the restart and
ages from it" (0015's "Where it stands" on `feat/durable-state`, `8b005e8`): a trail
frozen while no run is up. For a brain restarted days later, that keeps a note's salience from a month ago at
full strength. Options:

1. **Freeze while off** (the branch). Simple; wrong for salience.
2. **Wall-clock anchor.** Every journal line's `at` is wall-clock ms since the epoch; a run's start is a wall
   instant. A carried entry's `at` on the new run's clock is `at_wall − start_wall`, a negative number, and 4.5's
   formula `v·exp(−evaporate·(t − at)/1000)` needs no change: the gap ages it. An entry whose `at` would be
   after the start (a clock set back) is read as 0: a trail never grows younger.
3. A rate for the gap apart from the in-run rate. A second field, for a want not yet shown.

**Recommendation: 2.** The cost is one rate for minutes and for weeks: a brain picks a small one
(`evaporate` 1e-6 a second is a half-life of about eight days), and a colony keeps its fast one and no journal.
The same anchor is what the P2P ground needs (section 4), since two peers' runs never start together.

**e. A journal that lives for months.** Append-only grows with every read. Only the last line per place
matters (each write stores the aged value plus the amount, 4.5). **Recommendation: compaction at load**: the
engine reads the file, writes the house line, one line per place and the new run's line to a temporary file,
and renames it over the old one. Nothing is pruned (a tiny value still weighs a draw); pruning is an open
question.

## 2. 0015's decided answers, after 0023 to 0034

| 0015 answer | Holds? | What replaces it |
|---|---|---|
| 1. One folded-deposit model `(place, v, at, origin)` for all four classes | **The shape holds; the order does not.** The fold by origin is needed only when another writer's entries sit beside ours, which is the P2P ground (P3), not the brain's first slice. Holds, grants and answers ship when a user needs them, each on its own gate. | Ship the ground class first, one entry per place as today; the origin fold comes with P3. |
| 2. `--journal` is opt-in, a side surface like `--grants` and `--peers` | **Holds.** A run without it is byte-identical. | It must also be on `peer --network` (the vault owner's engine is a hosted instance, one engine for the worker's life since decision 0020, `rust-engine/src/peers.rs`:330-338), and `--replant` re-reads it. The page host (0033) has no files: not offered there. |
| 3. Identity is the peers' tree agreement, reused | **Does not hold: there is nothing to reuse.** See section 3. | The journal's own check, defined once; the wire takes it later. |
| 4. Write-through, not checkpoints | **Holds**, with what it means said: one `write` per line, no `fsync`. The journal survives the process, not the power cut. | Plus compaction at load (1e) and an exclusive lock on the file (section 4). |
| 5. Re-injection at sources and the desk only; no select over history | **Holds.** The brain reads through its vaults' programs, never by replaying the past into the graph. | — |
| (scope) Nothing touches the SPEC; P5 deferred | **Recommended reversed** for the ground (section 5). | SPEC 4.5.1, drafted below. |

What else moved since 0015:

- **0023 (one engine).** 0015's gates name `py/probes` and three engines; one engine now checks the fixtures, so
  a fixture and the engine can be wrong together. The carried ground's fixtures must be written by hand from the
  text below and reviewed as such.
- **0029 (release identity).** The journal adds no network field, so no format minor. SPEC and CONFORMANCE
  edits change the contract digest, which is the point.
- **0030 (wire v2), 0032 (copies across peers).** `deposit` is still a planned row of the wire table
  ([P2P.md](../P2P.md):134). A counted copy's place is its id (`d-3`), a string like any other.
- **0031 (gather, count).** `gather` is the brain's read; it does not touch the ground. A counted vault entry
  journals as one engine.
- **0033 (page host).** Runs the ground, keeps no files. A page that wants a carried trail hands it in from
  JavaScript, later.
- **0034 (itemsTo).** Does not change 1b: deposits still read the whole answer.
- **0025 (the trace carries `at`).** A neuron's `at` is a position, a deposit's `at` an instant. The branch's
  digest hashed the neuron's `at` (below), so moving a neuron in a drawing tool would have refused its journal.

## 3. Identity: what a journal is checked against

**What exists.** The peers' `hello` carries `type`, `v`, `peer` and `token`, nothing else, on the driver's side
([peers.rs](../../rust-engine/src/peers.rs):933-938) and in the worker's answer (:1902-1909); the worker
checks shape, version and token (:1884-1900). It carried no more at `290652e`, the tree
[DURABLE-STATE.md](../DURABLE-STATE.md) was measured on: its citation of a tree agreement "at `peers.rs:165`,
re-keyed at `:213`, `hello` at `:685`" (DURABLE-STATE.md:96-102) points at a worker loading its own hosted
file (`:165`), that file re-keyed under the boundary node (`:213`), and a `hello` of the same four fields
(`:685`): loading, not agreement.
The FNV-1a digest of [decision 0013](0013-p2p.md):58-59 and [P2P.md](../P2P.md):134 was never built. The
branch's `journal.rs` wrote a new FNV-1a digest of its own over a text of the loaded tree and called it the
peers' agreement, reused. It was neither.

That digest also fails on its own terms. It hashes each neuron's `description` and `at`, so editing prose
refuses the journal, and it predates `may`, `maxInflight`, `each`, `retry`, `gather`, `count`, `share`,
`group` and `label`, so those can change under a journal unnoticed. And for a brain, any whole-tree digest is
the wrong unit: the network grows as vaults join, and a vault's journal would be refused every time a
neighbour is added.

Options:

1. **A whole-tree digest** (the branch, or 0013's). Too strict for a growing network, and the wire has none to
   share.
2. **What the stored values mean: the network's `name` and the ground's `evaporate`.** The house line states
   both, in the clear. A journal from another network (another `name`) is refused; so is one written under
   another rate, since every stored value was aged at that rate. A hold, when holds come, is checked line by line
   against the neuron it names (the branch already refuses a hold whose `human` neuron is gone).
3. **No check**, the deployer's care. A foreign journal would silently seed a trail.

**Recommendation: 2.** It is agreement, not authentication, the posture 0013 chose for its digest: two
networks a deployer names alike are taken as one. `--journal` requires a `name` (optional in SPEC 2.1). No hash
is needed; if one is wanted later, `contract.rs`:71 already has SHA-256, std-only. When the wire gains an
agreement check (P3), it should take this one: peers in a brain run different files, so they can only agree
on the ground's rate, not on a tree.

## 4. One journal per engine, never one for many

In the P2P model as built (A: one referee, peers execute), the ground lives in the engine that holds the graph.
A vault run by its owner as `peer --network vault.json` is an engine of its own, with its own ground (the file
is that engine's instance 0), so its notes' deposits land there.

Options:

1. **Each engine that owns a ground keeps its own journal.** The vault owner's engine journals its notes'
   salience; an asking driver journals only its own ground (which vaults answered well, if it routes by the
   draw). Fits one owner: every entry has one writer and one file.
2. **The referee keeps every vault's trail.** A central store of the very kind MULTIPLAYER.md and 0015 refuse,
   and the owner no longer holds the salience of their own notes.

**Recommendation: 1**, with three rules:

- **One writer per file.** The engine takes an exclusive lock on the journal for the run (`File::try_lock`,
  std since Rust 1.89; the OS releases it when the process dies) and refuses a file another engine holds.
- **The house line names a journal `id`**, random at creation (16 bytes from `/dev/urandom`, hex). It is the
  `origin` of every entry this journal writes.
- **A journal stores only its own origin's entries.** When P3 replicates deposits (`deposit`: place, v, at,
  origin, with the wall-clock `at` of 1d), a peer folds another origin's entries beside its own for reads (the
  P0 fold: sum the aged entries of a place) and never writes them to its journal. At a reconnect each peer sends
  its own entries again. Nothing is ever merged in storage: each entry has one owner and one file, and a read is
  a sum. What a peer offline for a week contributes is nothing until it returns; a cache of others' entries is an
  open question, and would be a second file, never the journal.

## 5. The SPEC and the contract

0015 kept the journal off the SPEC (DURABLE-STATE's P5, deferred) so that P1 changed no contract. For a
top-level feature that stops being right: a vault's program reads the journal (1c), other engines should carry
a trail the same way, and "what a carried entry does to a run" is routing, which CONTRIBUTING says is SPEC,
schema and fixtures together.

Options: (1) keep it a side surface (Appendix C only); (2) **SPEC text for what a carried ground does to a run
(normative, fixtures) and for the journal's lines (normative for an engine that offers a journal), with
`--journal` itself in Appendix C**; (3) also put the journal's path in the network file. (3) is placement,
the deployer's (P2P note 7), and costs a field.

**Recommendation: 2.** The draft, for SPEC.md after 4.5:

> ### 4.5.1 A carried ground (normative)
>
> A run MAY start with a carried ground: places and their entries written by earlier runs, given to the engine
> before the plant (this engine: `--journal`, Appendix C; a fixture: its `journal`, CONFORMANCE 2). Without one
> this section does not apply.
>
> - **Entries.** A carried entry is `(place, v, at)` with `at` on this run's clock: an instant before the run's
>   start is negative. An `at` after the start is read as 0. Carried entries are the state of 4.5 at the start
>   of the run: a write ages and adds to them, a read and the draw read them, exactly as entries this run wrote.
> - **Before anything.** The entries are in place before the first event. A carried ground emits no event and
>   leaves the generator alone: the seed stays a function of the network file.
> - **Refusal.** The engine refuses to start (CONFORMANCE 4.3) when it is given a carried ground and the
>   network declares no `ground`, or has no `name`, or when the ground was written under another `name` or
>   another `evaporate`.
> - **A place is a string.** A deposit writes the place its payload names, whether or not a neuron has that id;
>   the draw reads only the places named by the ids of the replying neuron's link targets.
>
> ### 4.5.2 The journal (normative for an engine that offers one)
>
> A journal is a file of JSON lines, one object each, append-only between loads.
>
> - The first line is the house: `{"k":"house","v":1,"id":S,"net":N,"evaporate":E}`: the format version, the
>   journal's id (its origin), the network's `name` and the ground's `evaporate`. An engine refuses a `v` it does
>   not know, and a house that does not match the network (4.5.1).
> - Each run appends `{"k":"run","start":W}`, its start in wall-clock ms since the epoch, before any other line.
> - Each write of 4.5 appends `{"k":"ground","place":P,"v":V,"at":W}`: the value stored and the write's wall
>   instant, `start + t`. A program reading the journal ages a place's last line to now by 4.5's formula.
> - A kind the engine does not know refuses the load; a new kind raises `v`.
> - At a load the engine MAY rewrite the file as the house, the last `ground` line of each place and the new
>   `run` line, replacing it whole (never a half-written file).
> - An engine never writes a line of another journal's origin, and never writes the journal while another
>   engine holds it.

CONFORMANCE gains two `fixture.json` fields: `journal`, an array of journal lines given to the run as its
carried ground, read with the run's start at wall instant 0 (so a line's `at` is already on the run's clock);
and `expectJournal`, the lines the run appends, compared in order like events (absent: not compared). The
runner hands the lines in and collects them in memory: fixtures still never touch a real file.

The fixtures, under `spec/fixtures/journal/`:

| Fixture | Pins |
|---|---|
| `a-carried-entry-ages-from-before-the-start` | an entry at −86,400,000 ms; the first deposit's `ground` event `v` is it aged a day plus the amount |
| `a-carried-entry-weighs-the-draw` | with `select`, a carried place takes the seeded draw a cold run would not |
| `a-carried-dead-trail-forwards-nothing` | a carried negative value leaves the only link at weight 0 |
| `a-carried-at-after-the-start-reads-as-zero` | a clock set back: no entry grows younger |
| `a-deposit-on-a-place-that-is-no-neuron` | 4.5.1's last bullet; also needed without a journal |
| `a-deposit-appends-one-journal-line` | `expectJournal`: a `run` line, then one `ground` line per write, `at` equal to `t` |
| `the-carry-leaves-the-generator-alone` | the draws' words are the seed's, with and without a carry |
| `refuses-a-journal-for-a-network-without-ground` | |
| `refuses-a-journal-for-a-network-without-a-name` | |
| `refuses-a-journal-of-another-name` | |
| `refuses-a-journal-of-another-evaporate` | |
| `refuses-a-journal-of-an-unknown-version` | |
| `refuses-a-journal-line-of-an-unknown-kind` | |

Mutants (`rust-engine/mutants/mutants.json`): the negative `at` clamped to 0, the clamp dropped, the
evaporate check dropped. TRACE.md: whether the header says a run carried a ground (an additive member, `carried`:
the number of places) is open; without it a draw that reads a carried place cannot be explained from the trace
alone.

## 6. The fate of `feat/durable-state`

Measured on 2026-12-18: the branch is 4 commits on `1bc201a` (2026-11-10), 335 behind main. `git merge-tree
main feat/durable-state` conflicts in 3 of its 8 files: `engine.rs` 4 hunks (147 lines), `main.rs` 4 (46),
`run.rs` 1 (15). In a scratch worktree (since removed; the branch untouched), the conflicts resolved by taking
both sides gave 5 type errors on the first pass, and rustc stops there: `json::Value::Float` now holds a
`FiniteFloat` (the overflow fix), `traces` is a map (decision 0020's live runs), and the loaded tree's files are
keyed by `PathBuf`. Later passes (borrows, the tests) were not reached.

The diff against what this record needs:

| Branch piece | Keep? |
|---|---|
| `journal.rs`: the line writer (mutex, said-once failure), the load loop, the replay of `ground:deposit` lines | **Mine**: the shape, renamed to 4.5.2's lines |
| P0: `GroundEntry`, `places: HashMap<String, Vec<GroundEntry>>`, `folded()` | **Mine for P3**, not the first slice |
| `tree_digest` / `net_text` (FNV-1a over the tree) | **Drop** (section 3) |
| the carried `at` set to 0 | **Drop** (1d) |
| origin = the network's `name` | **Drop**: origin is the journal's id |
| hold arm and release lines, `Wake::JournalRearm`, the desk re-arm, `tests/journal.rs`'s killed-mid-hold test | **Mine later**, for holds (J4) |
| grant and answer lines | **Drop**: grants reload is J5, after the grants file settles (issue #98); answers are not carried |
| `--journal` on `run` only | **Extend** to `peer --network` |

**Recommendation: restart on main, mining the pieces marked.** A rebase would carry three dropped designs
through nine conflicts and a type migration, then remove them. Keep the branch, unmerged, as the reference
until J3 merges; then delete it (Kevin's call).

## 7. Build order

Each step merges on its own, with `npm run check` green and conform unchanged except for its own fixtures.

| Step | Scope | Gate |
|---|---|---|
| **J0 — a place is a string** | SPEC 4.5's text and one fixture; no engine change expected | `a-deposit-on-a-place-that-is-no-neuron` passes; the mutation check |
| **J1 — the carried ground** | SPEC 4.5.1, CONFORMANCE's `journal` field, the engine's load (negative `at`, the clamp, the refusals); no file yet | the fixtures above but `a-deposit-appends-one-journal-line`; three new mutants die; five identical conform runs |
| **J2 — the journal file** | SPEC 4.5.2, `expectJournal`, `--journal` on `run` and `peer --network`, house line and id, lock, write-through, compaction at load, `--replant` re-reads; Appendix C bullet | the remaining fixture; `tests/journal.rs`: two real runs, the second starting from a journal whose `run` line was moved a day back, carry the aged trail; a second engine on a held journal is refused; a killed run's journal reloads; compaction keeps one line per place |
| **J3 — the brain demo carries salience** | agent-neuron-demos: two vaults of made-up notes, each `peer --network vault.json --journal`, a `gather` question twice, the vault program ranking by its own journal; a row in DEMOS.md | the second run's ranking differs from the first's in the way the carried, aged trail says; `npm test` in the demos repo |
| J4 — holds | the branch's hold lines and re-arm, ported | issue #30's case: a killed run re-arms its hold with key and owner |
| J5 — grants as journal state | after issue #98 settles the grants file | desk tests |
| J6 — the ground over the wire (P2P P3) | `deposit` messages, the origin fold (the branch's P0), reads summed over origins, re-sent at reconnect | P2P.md's two-peer colony gate |
| J7 — quiescence reads the journal (P2P P4) | open holds counted from the journal | P2P.md's P4 gate |

**The smallest first slice is J0 to J3**: the ground class alone, one entry per place, no origins, no holds.
Separately and in any order, the per-item deposit of 1b (its own record) lets a read mark several notes.

## What this deliberately does not build

Merges of any kind, or two writers on one file; a cache of other peers' entries; a database or daemon; `fsync`;
note text in the journal; select over history (0015 answer 5); keyed places and a top-*k* draw (0028 C); a
program-facing ground read in the protocol (1c option 2); a journal in the page host; pruning; encryption or
signing of the journal (agreement, not authentication).

## Answered (Kevin, 2026-12-18)

1. Evaporation across the gap between runs (1d): **age by the wall clock.**
2. A journal written under another `evaporate`: **refuse it.**
3. **SPEC text now**: the drafts of 4.5.1 and 4.5.2 and their fixtures go in with J1 and J2.
4. The first slice's read path: **the vault's program reads its own journal.**
5. Per-item deposits with `each` (1b): **option 1, as a record of its own** (a SPEC 4.5 change with
   fixtures), opened after the first brain demo (J3), which deposits one note per answer and does not
   wait for it.
6. The trace header says a run carried a ground: **yes, an additive `carried` member** (the number of
   carried places), so a draw that reads a carried place can be explained from the trace alone. It
   goes into TRACE.md with J1.
7. `--journal` requires the network's `name`: **yes** (section 3, option 2).
8. `feat/durable-state`: **kept unmerged as the reference until J3 merges, then deleted.**
