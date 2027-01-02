# cpp-engine: a second engine, in C++

`neuron-engine-cpp` is an engine for the agent-neuron specification written in C++23 from
[docs/SPEC.md](../docs/SPEC.md) and [docs/CONFORMANCE.md](../docs/CONFORMANCE.md), not ported
from the Rust engine. It is built with [FTLC](https://rysana.com/ftlc), and any C++23 compiler
builds it too. It uses the C++ standard library alone, so a build fetches nothing.

What it is for: [decision 0023](../docs/decisions/0023-one-engine.md) left one engine, and
CONFORMANCE section 8 says what that costs: a fixture and the engine can be wrong together, and
only "an engine written by someone else from the text" can show that the text stands alone. This
is a start on that second engine.

**Status: decided, [decision 0053](../docs/decisions/0053-a-second-engine.md).** The Rust engine
stays the reference. This one runs only on the scripted host, for good. CI builds it with g++ and
runs the fixtures and probes in its `cpp-engine` job, which allows a failure for a feature it does
not run yet and fails on any other. It is not part of `npm run check`.

## Build and run

```sh
curl -fsSL https://ftlc.sh | bash        # FTLC into ~/.ftlc/bin (no sudo); read the script first
npm run cpp:build                        # → cpp-engine/build/neuron-engine-cpp
npm run cpp:conform                      # the fixtures, then the probes, as CI runs them
CXX=g++ cpp-engine/build.sh              # the same build with another compiler, warnings as errors
```

The engine's commands:

```sh
neuron-engine-cpp conform <dir> [--only <text>]   # CONFORMANCE 8: pass/fail/pending per fixture
    [--allow-unsupported]                         # exit 0 when every failure is `unsupported` (CI)
neuron-engine-cpp check <file>                    # validates a network file (the rules below)
neuron-engine-cpp --version
```

## What it runs so far

Flat networks of `source`, `run` and `serve` neurons on the virtual clock of CONFORMANCE 4:

- **Routing and holds:** routing (4), the hops check, `threshold` and `within` (5.2, 5.3), and
  staleness with the cut (5.4).
- **Level 0** (3.1): every failure of 6.1, the timeout, and the kill grace.
- **Level 1** (3.2): the start-up and time zero (CONFORMANCE 4.2), the refusals of a bad first
  start, `re` and the slots of `maxInflight`, the queue, `cancel` and the slot a cancelled call
  keeps, pings and pongs, hangs, crashes, restarts with their backoff and the failed neuron, junk
  lines, lines over 1 MiB, protocol errors, and a reply's `to` and `replaces`.
- **`silence`** (2.4, 3.2): it stands for `timeout` for the ready, a ping and a cancel; a neuron
  with it is pinged while it works, and any message it writes while a ping is unanswered puts the
  hang off; its `timeout` may then be a week.
- **A neuron's own file** (2.10): the file and the entry each checked by their own rules, the side
  each field belongs to, the entry narrowing `timeout`, `silence`, `env` and `may`, `args`
  appended to the command, and the neuron file's minors. `may` is checked, never enforced: a
  virtual run starts no programs.
- **A shared process** (2.10, `share`): the entries that name one `serve` file that says it are
  one process under the first of them, with one script, one `maxInflight` and one restart; each
  call keeps its own entry for its events and its links, and carries its `as` and `args`. The
  entries must agree on `timeout`, `silence`, `env` and `may`, each member of `may` compared as
  a set, a member left out as `[]`.
- **Many alike neurons** (2.11, `count` and `group`): a counted entry is its copies, `{i}` in
  the command and in `args` replaced; a group link is one link per copy, or paired copy to copy
  between two counted entries; a reply's `to` may name the entry, every copy the neuron links
  to. The copies of a counted entry on a shared file are one process.
- **`maxInflight`** (2.4, 6.2 rule 9): a `run` call holds a place until its program is gone; a
  call that finds none waits, in one arrival order for every neuron; a place given back in a step
  is free at its end, when the call that has waited longest starts.
- **`retry`** (2.4, 6.2 rule 10, 6.3): each failed attempt is its `error` and a `retry` note, and
  the next is waiting work, due `wait` ms later, dropped if it goes stale; a failure of code
  `start` or `budget` is not retried. The entry may lower `times` and `maxInflight`, never state `wait`.
- **`effect`** (11.1 to 11.3): a started effect call that fails is `unknown`, not `error`, except
  with code `start` or `neuron` and for a program that could not be started. Staleness never cuts
  it: it is marked, runs to its end, and its answer is recorded with `"forwarded": false` and not
  forwarded. Under `retry` an `unknown` is retried, a marked attempt never. Waiting work (held,
  queued, waiting for a place) is dropped as usual.
- **`gather`** (5.5): each forward of a gathering neuron is an emission; what its target calls
  send back is held, and when the last of them has ended (or at `within`) it is one call, whose
  value is `{payload, inputs, from}`. A return after that is dropped, `late`. As in the Rust
  engine, a threshold call is a target call when its crossing input is the forward.
- **`each`** (2.4, 4.4): the answer must be an array (else code `output`, `not an array`, and no
  answer is reported), and each item is a forward of its own, in the array's order, to its
  `itemsTo` entry (level 1) or the reply's `to`. The items of one answer are one emission: none
  makes another stale, and one gather waits for all of them.
- **Composed neurons** (2.6, 11.5): a `network` neuron's file is checked as a network with
  `entry` and `exit`, no source and an exit without links; its `may` must cover what its inside
  may touch, and it states `effect` exactly when its file has an effect neuron; a cycle of
  composed files is refused. Each composed neuron is one shared instance on the run's one clock,
  its `serve` programs started with the others. A call is a new root signal of its own inner
  trace at `entry`; the first reply of `exit` is the call's, with its `replaces`, and cancels the
  rest silently; with nothing left and no reply the call is quiet, or an `inner` error. Staleness
  inside is scoped to one call; an outer cut or timeout cancels the inside. Once an effect inside
  has started the call is not cut by staleness, its failures are `unknown`, and effect calls
  still running after `exit` replied keep the outer trace open. Nothing inside is reported.
- **Budgets** (10, 6.3, 7.2): `budget` and `cost` are checked (whole amounts from 0 to 2^53 - 1,
  every neuron but a source costed under a budget, in its units only). Each trace has its own
  pool, which an injection may lower and never raise. A call reserves its cost when it starts,
  and a queued or waiting call only then; one the pool cannot cover in every unit is refused,
  code `budget`, naming the first unit short, and is never retried. It commits when its program is
  over, just before its outcome or after the notes of its cut, with the `ms` from its reserve.
  `finished` says `exhausted` after a refusal at its level and carries `remaining`. A composed
  call's inner pool is its `cost`, each unit at the lower of the cost and the inner budget, or the
  inner budget alone; a refusal inside is an inner failure.
- **`claims`** (10.4, 10.5): what a believed program says it used replaces the reservation,
  `measured`; a claim that is not valid is none, a unit it leaves out stands as reserved, and a
  claim over the reservation comes out of the pool, which then owes and reads as 0. A killed or
  over-long level 0 program, a crashed level 1 process and a protocol error claim nothing; a cut
  call's late reply may. A composed call commits what its inside measured, when every call
  inside is over and none that cost something was an estimate.
- **The ground** (4.5): `ground` is checked by the schema's rules (a composed file has none, and
  `deposit.by` names one declared neuron). A reply of the outer network whose payload has the
  deposit's fields writes one place, the old value aged to the reply's instant first, and is one
  `ground` event right after its answer; a sum that is not finite writes nothing. With `select`,
  each forward whose reply names no `to` spends one word of the pinned generator and goes along
  the one link the weights pick, or nowhere at a total of 0; with `each`, once per item.
- **Teams** (2.12): a team's list and every file it names are read when the network is
  checked. A helper is a `run` neuron of its own file that says only `neuron`, `cost` and
  `claims`, and the team covers the helpers' `may`, states `effect` exactly when one has it, and
  with a `cost` has every helper cost something in its units. Each call judges its plan first:
  a refused one fails with code `plan` before any reserve, and is not retried. An accepted plan
  runs as a composed neuron's inside, an instance of its own per call, its budget the team's
  cost; its helpers keep their files' options and go by their names on the list
  (`team/search`), so a helper's `maxInflight` counts every call of the team. The places of
  `maxInflight` are now one count for the whole run, with one arrival order.
- **People and endpoints** (3.3, 3.4): `human` and `http` neurons are checked by the options
  SPEC 2.4 gives each kind, inline, in their own files, and as a team's helpers. A person is
  scripted as CONFORMANCE 5.5 says: asked when the call starts, answering with a text, with
  nothing, or never, and a question withdrawn at a timeout or a cut has no process to stop, so
  only its `cancel` note follows. An `http` neuron is checked but never called: the scripted
  host does not run one (CONFORMANCE 9), so a run that reaches one is unsupported.
- **Observers** (SPEC 8.5, 9; CONFORMANCE 6): a scripted observer is shown the outer network's
  events with an id, and `finished`, never a note. Each rule fires once, on the first event whose
  fields include every field of its `when`, and injects into its source `after` ms later, with an
  `inject` note naming the event just before the injected signal; until then the injection is
  still to come, so the run is not over. A fixture with an observer runs twice, with it and
  without it, and the runner makes CONFORMANCE 6's checks: which list belongs to which run, the
  same events before the first injection, and, when `independent`, nothing but the injected
  traces added.
- **A carried ground and its journal** (4.5.1, 4.5.2): a fixture's `journal` is checked whole
  (the house first and only first, its version, `net` and `evaporate` agreeing, every line of a
  known kind with its members), and the last `ground` line of each place is its entry, dated on
  this run's clock and never after its start. The run appends its `run` line at time zero and a
  `ground` line for each write, which `expectJournal` compares. No file is read or written: the
  virtual run keeps the lines in memory.
- Three messages and notes follow the Rust engine where the texts leave room: a level 0 junk
  failure is `not JSON: ` and what the program printed (the SPEC's table says only that it starts
  `not JSON`), a level 1 one is `junk on stdout: ` and the line, and a level 1 `crash` reply
  (CONFORMANCE 5.2: the process exits with status 1) terminates what remains of its group, with a
  `term` note, as `claims/a-crash-commits-the-reservation` pins.
- **Events:** the event order of 6.2, the process notes of 6.3, `finished` events (7.2) and the
  live-stream check (CONFORMANCE 3.6).

`check` reads the JSON strictly (SPEC 2: no repeated name, no `01`, UTF-8) and applies the schema's
rules and those of 2.7 that these kinds need, the format's minor (2.1.1) included.

**All 584 fixtures pass, and so do all 10 probes**, built with FTLC and with g++. A fixture that
used something the engine did not run would fail as `unsupported: <feature>`, never pass, not
even one that expects a refusal: a refusal must be for the fixture's reason. The engine looks for
unsupported features in the whole file before it checks a rule, so a refusal can't pass for a
reason that only looks right, and the summary on stderr counts such failures by feature. There
are none now.

These figures move as features land.

## Layout

| File | What |
|---|---|
| `src/json.cpp` | RFC 8259, strictly, as SPEC 2 reads it; objects keep the order they were written in |
| `src/network.cpp` | loading and checking a network file |
| `src/sim.cpp` | the virtual run: one clock, the outer network and one instance per composed neuron; wake-ups, routing, holds, level 0 calls, level 1 processes, staleness, notes |
| `src/conform.cpp` | the fixture runner: discovery, normalisation, comparison, the report |
| `probe/probe.cpp` | what FTLC gives a Linux engine: headers, processes, raw kernel calls (Landlock, seccomp), sockets, threads, the C++ library |
| `build.sh` | the build: FTLC on `PATH` or in `~/.ftlc/bin`, or `CXX` |

## FTLC, as the probe found it (FTLC 0.5.10, x86-64 Linux)

- One static binary, built in a fraction of a second: the whole engine builds in about the time
  `g++` takes for one file.
- Everything the probe checked works: fork and exec with pipes, `posix_spawn`, `poll`, signals,
  process groups, `socketpair`, raw `syscall()` (Landlock, seccomp, `pidfd_open`), threads,
  exceptions, `std::filesystem`, `std::regex` (ECMAScript), `std::format`, `/proc`.
- A header FTLC lacks is read as empty, without an error: `<linux/seccomp.h>`, `<linux/filter.h>`,
  `<linux/audit.h>`, `<linux/fs.h>`, `<sys/pidfd.h>` and `<sys/statfs.h>` among them. Confinement
  code must define the kernel's numbers itself, as the Rust hold does, and never rely on those headers.
- No DNS on Linux: `getaddrinfo` takes numeric addresses, `localhost` and `/etc/hosts` names. Peers
  and `http` neurons that name a host will need an answer to that.
- No zlib: `.gz` traces would need a writer of the engine's own, as the Rust engine has.
