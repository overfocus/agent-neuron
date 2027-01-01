# cpp-engine: a second engine, in C++

`neuron-engine-cpp` is an engine for the agent-neuron specification written in C++23 from
[docs/SPEC.md](../docs/SPEC.md) and [docs/CONFORMANCE.md](../docs/CONFORMANCE.md), not ported
from the Rust engine. It is built with [FTLC](https://rysana.com/ftlc), and any C++23 compiler
builds it too. It uses the C++ standard library alone, so a build fetches nothing.

What it is for: [decision 0023](../docs/decisions/0023-one-engine.md) left one engine, and
CONFORMANCE section 8 says what that costs: a fixture and the engine can be wrong together, and
only "an engine written by someone else from the text" can show that the text stands alone. This
is a start on that second engine.

**Status: experimental.** It is not part of `npm run check` or CI (CI has no FTLC), and the Rust
engine stays the reference.

## Build and run

```sh
curl -fsSL https://ftlc.sh | bash        # FTLC into ~/.ftlc/bin (no sudo); read the script first
npm run cpp:build                        # → cpp-engine/build/neuron-engine-cpp
npm run cpp:conform                      # the fixtures, then the probes
CXX=g++ cpp-engine/build.sh              # the same build with another compiler, warnings as errors
```

The engine's commands:

```sh
neuron-engine-cpp conform <dir> [--only <text>]   # CONFORMANCE 8: pass/fail/pending per fixture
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
  `start` is not retried. The entry may lower `times` and `maxInflight`, never state `wait`.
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
- A level 0 junk failure's message is `not JSON: ` and what the program printed, as the Rust
  engine writes it (the SPEC's table says only that it starts `not JSON`).
- **Events:** the event order of 6.2, the process notes of 6.3, `finished` events (7.2) and the
  live-stream check (CONFORMANCE 3.6).

`check` reads the JSON strictly (SPEC 2: no repeated name, no `01`, UTF-8) and applies the schema's
rules and those of 2.7 that these kinds need, the format's minor (2.1.1) included.

**404 of the 553 fixtures pass, and none of those it runs fails; so do 6 of the 10 probes.** The other 149 use something it
does not run yet. The engine says so, `unsupported: <feature>`, and never passes such a fixture,
not even one that expects a refusal: a refusal must be for the fixture's reason. It looks for
unsupported features in the whole file before it checks a rule, so a refusal can't pass for a
reason that only looks right. The summary on stderr counts the failures by feature, which makes
it the to-do list:

| Feature | Fixtures |
|---|---|
| `claims` | 1 |
| budgets (`budget`, `cost`, an injection's budget) | 85 |
| the ground and its journal | 44 |
| `human` neurons | 11 |
| observers | 7 |
| a level 0 reply with `to`, which CONFORMANCE 5.2 does not have | 1 |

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
