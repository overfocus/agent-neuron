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

Flat networks of `source` and `run` neurons on the virtual clock of CONFORMANCE 4: routing (4),
the hops check, `threshold` and `within` (5.2, 5.3), staleness with the cut (5.4), every level 0
failure of 6.1 and the timeout, the event order of 6.2, the process notes of 6.3 with the kill
grace, `finished` events (7.2) and the live-stream check (CONFORMANCE 3.6). `check` reads the
JSON strictly (SPEC 2: no repeated name, no `01`, UTF-8) and applies the schema's rules and those
of 2.7 that these kinds need, the format's minor (2.1.1) included.

**95 of the 548 fixtures pass, and none of those it runs fails.** The other 453 use something it
does not run yet. The engine says so, `unsupported: <feature>`, and never passes such a fixture,
not even one that expects a refusal: a refusal must be for the fixture's reason. It looks for
unsupported features in the whole file before it checks a rule, so a refusal can't pass for a
reason that only looks right. The summary on stderr counts the failures by feature, which makes
it the to-do list:

| Feature | Fixtures |
|---|---|
| composed neurons (`network`, a script under `outer/inner`) | 76 |
| budgets (`budget`, `cost`, an injection's budget) | 69 |
| level 1 (`serve`, `starts`) | 112 |
| a neuron's own file (`neuron`) | 52 |
| the ground and its journal | 41 |
| `each`, `count`, `gather`, `maxInflight`, `retry`, `effect` and the smaller options | 81 |
| `human` neurons | 15 |
| observers | 7 |

These figures are from the first build and move as features land.

## Layout

| File | What |
|---|---|
| `src/json.cpp` | RFC 8259, strictly, as SPEC 2 reads it; objects keep the order they were written in |
| `src/network.cpp` | loading and checking a network file |
| `src/sim.cpp` | the virtual run: wake-ups, routing, holds, calls, staleness, notes |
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
