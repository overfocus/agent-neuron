# Contributing to agent-neuron

agent-neuron is an experiment: a universal wrapper (a "neuron") for any
program, and a network file format that wires neurons together. This file
says how to build it, how to test it, and the rules that keep the
specification and the code in step. Read the [README](README.md) first for
what the project is.

The repository holds a contract (the [specification](docs/SPEC.md), the schemas
and the fixtures) and one engine that runs it, in Rust. Until
[decision 0023](docs/decisions/0023-one-engine.md) it also held a TypeScript
library, a TypeScript reference engine and a Python engine; the commit before
that decision's build has them.

## Pull requests

Pull requests are welcome, from a one-line doc fix to a new engine. What makes one easy to merge:

- **One change per PR**, with the why in its description. A bug fix says what it observed, what it expected
  and how to reproduce it, the shape the [open issues](https://github.com/overfocus/agent-neuron/issues) use.
- **CI passes.** It runs the whole gate on Linux for every PR; `npm run check` is the same gate on your machine.
- **A test that fails before the change and passes after it**, for a behaviour change. In the engine that is
  a Rust test or a conformance fixture.
- **SPEC and fixtures move together.** A change to what a run does comes with the SPEC text that says so and
  the fixture that pins it, never an `expect` edited to make a test pass (see
  [The specification and the fixtures](#the-specification-and-the-fixtures)). For anything that changes the
  SPEC, open an issue first: a decision record (`docs/decisions/`) may come before the code.
- **Made-up data** in fixtures, examples and traces: no real names, emails or paths.
- **Small and standard.** The engine uses the Rust standard library only; a new dependency needs a reason and
  an issue first. The neuron interface stays small: an option before a method, a default that does nothing
  before a setting everyone must learn.

Not sure where to start? The README's [Come build it](README.md#come-build-it) lists ways in.

## Branches and releases

- **`dev` is the integration branch** and the default one. Branch from it, and open your pull request against it.
- **`main` is the released line.** It changes only by a pull request from `dev`, so a clone of `main` is what the
  last release was, or what the next is about to be.
  The `main-from-dev` check fails a pull request to `main` from anywhere else.
- Both take changes only through a pull request with CI green (`check` on Linux, and `mutants`; macOS is out for now), and
  neither can be force-pushed or deleted. This binds the maintainer too.
- The engine's tests use real processes and timing, so a job can fail on a busy runner for a reason that is not
  yours. Read the failing test first; if it has nothing to do with the change, re-run the failed job.

A release, for the maintainer:

1. A `chore: release v0.N.P` pull request to `dev` raises the versions and adds the `CHANGELOG.md` section and the
   `docs/VERSIONS.md` row ([decision 0029](docs/decisions/0029-release-identity.md)).
2. A pull request from `dev` to `main`, merged with a **merge commit** (the only method `main` allows: a squash
   would make the two branches diverge).
3. The tag `v0.N.P` on that merge commit of `main`.
4. From a clean checkout of that commit, on a Mac: `scripts/release.sh --draft <notes>` builds the four programs and puts them on GitHub as a draft, with the
   installer and their sums. The first line of the notes is the title. Try them, then publish the draft. `scripts/release.sh` alone only builds.

## Set-up

- A Rust toolchain (`cargo` on your PATH, for example from rustup). The engine
  uses the standard library only, so a build fetches nothing.
- Node 22 or later (`.nvmrc`) for `npm run` and for the demos, whose neuron
  programs and launchers are small Node scripts. There is nothing to install:
  `package.json` has no dependencies.
- Python 3 is optional: two variants of the alert storm and some of the
  engine's tests use it.

```sh
npm run check   # fmt, clippy, the engine's tests, a release build, the fixtures and the probes
```

`npm run check` is the whole gate. CI runs it on Linux for every pull request and every push to `main`
(`.github/workflows/check.yml`), with the mutation check. It has no Mac for now, so confinement (`tests/confine.rs`) is tested there on Linux alone:
run that test on a Mac after a change to `confine.rs`, `host.rs` or `proxy.rs`. On Linux it needs kernel 6.12. Before you open a pull request, formatting, lint and the tests
of what you changed are enough; there is no need to run on your machine what CI is about to.
After changing a line `rust-engine/mutants/mutants.json` names, or adding a rule, run `npm run mutants` too.

## Commands

```sh
npm run check          # the whole gate, in this order:
npm run engine:fmt     #   cargo fmt --check (max_width 140, rust-engine/rustfmt.toml)
npm run engine:clippy  #   cargo clippy --release --all-targets -- -D warnings
npm run engine:test    #   cargo test --release, one test at a time
npm run engine:page:check  # cargo check of the page host for wasm32 (skipped, with a line, without that rustup target)
npm run conform        #   builds, then neuron-engine conform spec/fixtures and conform spec/probes
npm run engine:page:test   # not part of check (needs the wasm32 target): builds the page host and runs rust-engine/web/page.test.mjs
npm run engine:build   # cargo build --release → rust-engine/target/release/neuron-engine
npm run demo:network   # builds, then runs the alert storm from its network file (about 7 s); `-- <network file>` for another
npm run demo:human     # builds, then runs a network with a human neuron: open the address it prints on stderr and answer
npm run demo:approval  # builds, then a signed approval, both sides on this machine; `-- --auto` answers by itself
npm run demo:team      # the team-decisions demo (builds a debug engine itself); `-- --headless` and `-- --headless --tie` need no browser
npm run demo:p2p       # builds, then four peer engines and a driver on this machine
npm run mutants        # the mutation check: every mutant in rust-engine/mutants/ must fail a fixture (about 3 min)
npm run cpp:conform    # the second engine (decision 0053): builds cpp-engine with FTLC, then the fixtures and probes; CXX=g++ for g++, as CI
```

The engine's own commands, with `neuron-engine` standing for
`rust-engine/target/release/neuron-engine`:

```sh
neuron-engine check <file> [--peers <json>] # validates a network file (schema and SPEC 2.7 findings, with line and column)
neuron-engine run <file> --inputs <jsonl | -> [--trace out.json[.gz]] [--stream path[.gz]] [--inspect <instance path>]... [--inspect-stream path[.gz]] [--result path | -]
                                           # runs it; prints the answers of neurons with no outgoing links
neuron-engine conform spec/fixtures [--only <text>]   # pass/fail/pending per fixture, non-zero exit on a failure (docs/CONFORMANCE.md)
neuron-engine mcp                          # the MCP server on stdio
neuron-engine mcp-neuron --tool <name>... (--url <url> | -- <command>)   # a neuron that calls an MCP server's tools
neuron-engine peer --listen <host:port> --token <hex>   # a peer engine
neuron-engine --version                    # the crate version and the commit the binary was built from
```

Every flag is in [rust-engine/README.md](rust-engine/README.md).

## Layout

| Area | Where | Tests |
|---|---|---|
| The specification, version 1.0 ([docs/SPEC.md](docs/SPEC.md)), its decisions (`docs/decisions/`) and the closed schemas (`spec/network.schema.json`, `spec/neuron.schema.json`, `spec/helpers.schema.json`) | `docs/`, `spec/` | the fixtures; `rust-engine/tests/check.rs` (`check` over the schema's rules and the examples) |
| The conformance fixtures, SPEC section 8 ([docs/CONFORMANCE.md](docs/CONFORMANCE.md)): one directory each, network file, scripted inputs and replies, expected events | `spec/fixtures/` | `neuron-engine conform spec/fixtures` |
| The probes: ten more fixtures, written while the Python engine was built from the text, kept apart from the contract | `spec/probes/` | `neuron-engine conform spec/probes` |
| The second engine ([decision 0053](docs/decisions/0053-a-second-engine.md)): C++23 written from the SPEC and CONFORMANCE, virtual runs only (`conform`, `check`), built with FTLC or g++ | `cpp-engine/` | the fixtures and probes, in CI's `cpp-engine` job: a failure for a feature it does not run yet is allowed, any other fails |
| The engine: `engine.rs` (the simulation: routing, threshold, staleness, levels 0 and 1, composed neurons, budgets, effects), `runner.rs` and `fixture.rs` (the conformance runner), `host.rs` and `run.rs` (real processes, `run`), `net.rs` and `check.rs` (loading and validating), `settings.rs`, `trace.rs`, `result.rs`, `http.rs`, `desk.rs` (the page for `human` neurons), `mcp.rs` (the server), `mcp_neuron.rs` (the client, a neuron), `peers.rs`, `confine.rs` and `proxy.rs`, `json.rs`, `gzip.rs` (the `.gz` of `--trace` and `--stream`: its own writer and reader, no dependency), `journal.rs` (a carried ground, the journal file; its compaction is a function of the text, which the page host calls too, decision 0036), `main.rs` (the CLI) | `rust-engine/src/` | `rust-engine/tests/` (real processes, ports and pages; helper programs in `tests/progs/`) |
| Example networks and their neuron programs: the alert storm and its variants, `diagnosis` (composed), `notify` (an effect) | `spec/examples/`, with the storm's shell detectors and data in `examples/alerts/` | run by hand, and by `npm run demo:network` |
| The demos (list in [docs/DEMOS.md](docs/DEMOS.md)) | `examples/network.mjs`, `examples/human/`, `examples/team/` with `examples/team-demo.mjs`, `examples/p2p/` | none: run by hand |
| The trace format ([docs/TRACE.md](docs/TRACE.md)): the replay module and five recordings of the deleted library's demos | `examples/trace/replay.mjs`, `examples/trace/read.mjs` (opens plain or `.gz` files), `traces/` | `examples/trace/read.test.mjs`, run by `rust-engine/tests/gzip.rs` |

## Principles

- **The neuron interface is most valuable the simpler it is.** Every new
  capability must keep a neuron's interface small: prefer an option on what
  exists over a new method, a field over a new type, and a default that does
  nothing over a setting everyone must learn. A feature that makes the
  simple case harder to write is the wrong shape.
- **The network file says how neurons connect, never how one decides.** JSON
  holds literals and references only; if a key has to read a payload to mean
  anything, it does not belong in the file (gates, filters, transforms and
  prompt templates are programs, and a filter is a small neuron). Values are
  literals: no `${}`, no conditions, no expressions. The schema
  (`spec/network.schema.json`) is closed. (One exception, decision 0012: the
  ground's deposit rule names the payload fields it records — the engine's own
  bookkeeping, as `replaces` keys the producer's inputs.) **Field budget**: a network file has
  10 top-level fields (`budget` is the ninth, `ground` the tenth — decision 0012), a neuron has `id`, `description`, one kind field and at
  most 17 options (`threshold`, `within`, `maxHops`, `timeout`, `env`, `cwd`, `cost`, `effect`, `may`, `maxInflight`, `each`, `retry`, `gather`, `count`, `share`, `silence`, `claims`; `effect` was
  the eighth and the last planned, decision 0016 reopened the budget for `may`, the ninth, decision 0021 spent one more on `maxInflight`, the tenth, and decision 0022 extended it for `each`, the eleventh, and `retry`, the twelfth, and decision 0031 spent two, on `gather`, the thirteenth, and `count`, the fourteenth, and decision 0030 spent one on `share`, the fifteenth, written in a `serve` neuron's own file, and decision 0042 spent one on `silence`, the sixteenth, and decision 0047 spent one on `claims`, the seventeenth), a link has `from`, `to`, `label` and `group` (the third spent by decision 0026, the fourth by decision 0031). A neuron has one kind field of seven: `neuron`, the seventh, names the neuron's own file (`spec/neuron.schema.json`, decision 0019), which holds what is true of the program wherever it runs, while the entry holds what is true only of this network. Test every proposed field with one question:
  *does it say how neurons connect, or how one decides?* Only the first kind
  gets in, and only with a decision record in `docs/decisions/` that says what
  it costs against the budget. Descriptive fields are a second, closed class:
  for people and tools, acted on by no engine. There are three, `description`,
  `at` (decision 0011) and a link's `label` (decision 0026); another needs its
  own record. A change to the file, the protocol or the
  routing is a change to `docs/SPEC.md`, the schema and the fixtures together.
- Every feature that adds or changes visible behaviour adds or updates a demo
  and its row in `docs/DEMOS.md`.
- The engine takes no dependency on one model provider: an agent inside a
  neuron is whatever program the network file names. It takes no crate either
  (standard library only), so a build never needs the network.
- Never put a real name, email or anything personal in a request to an
  outside service, a fixture or a log.

## Traces and privacy

Traces ([docs/TRACE.md](docs/TRACE.md)) record real runs, and the ones in
`traces/` are committed, so they are public. A committed trace must carry no
paths, emails, hostnames or user names, and fixtures and examples use made-up
agents and data. The test that checked the committed traces for these went
with the TypeScript library (decision 0023), so check a trace by reading it
before you commit one.

## The specification and the fixtures

The fixtures in `spec/fixtures/` are the contract. Any other engine is judged
by them.

- A change to the network file, the protocol or the routing is a change to
  [docs/SPEC.md](docs/SPEC.md), the schema (`spec/network.schema.json`) and the
  fixtures, in one commit.
- A fixture changes only in the same commit as the SPEC text it pins. Never edit
  an `expect` to make the engine pass.
- Fixtures are engine-independent: no real time, no ties the spec does not
  decide (a ping due at the instant of an injection), invented data.
- **Two engines check the fixtures.** Until decision 0023 three engines had
  to agree with each hand-written `expect`; decision 0053 brought back a second,
  `cpp-engine/`, which CI runs. A fixture the C++ engine fails for any reason
  but `unsupported` fails that job: the fixture or one of the engines is wrong.
  A fixture that uses what the C++ engine does not run yet is checked by the
  Rust engine alone, and there it and the fixture can be wrong together: write an
  `expect` by hand from the SPEC text, and review it as such.
- **The mutation check** (`npm run mutants`; in CI three jobs with a third of the list each, `--part 1/3`, and `mutants`, which passes when all three do) measures
  whether the fixtures pin the rules: each entry of
  `rust-engine/mutants/mutants.json` is the engine with one deliberate bug, and
  each must fail a fixture or a probe. A mutant that lives is a rule no fixture
  pins: add the fixture (with its SPEC text), not an exception. A new rule may
  add its mutant. A rule the scripted fixtures cannot reach (an `http` call) names an engine test in its
  entry (`"test": ["http", "<filter>"]`, a `cargo test --test` run), and a failing test is a catch. An edit whose text no longer occurs in the source stops the
  run, so the list is kept current with the code.
- A new engine rule gets a fixture.
- A new engine surface the text does not specify (a command, a flag, a server)
  gets a bullet in SPEC Appendix C, and a planned one a line in Appendix B: the
  README sends readers there as the full list. `cargo test` fails on a relative
  link or `#anchor` in tracked Markdown that does not resolve to a tracked file
  (`rust-engine/tests/layout.rs`). It reads git's list of tracked files, so `git
  add` a new or renamed document before the test can pass on links to it.
- The specification is 1.0. A change that makes a valid file invalid, or mean something else, is version 2 (SPEC's opening, decision 0048).
- A new field in the network file needs a decision record in `docs/decisions/`
  that says what it costs against the field budget. It takes the next format
  minor, 1.1 after 1.0 (SPEC 2.1.1, decisions 0029 and 0048): a row in SPEC's table, `HIGHEST` and the
  field's case in `rust-engine/src/format.rs`; `tests/format.rs` fails on a
  schema field with no minor.
- The engine's version (`rust-engine/Cargo.toml`) is the release's: it is in a
  trace's `library` and MCP's `serverInfo.version`, so a test reads
  `env!("CARGO_PKG_VERSION")`, never a literal. An edit to SPEC, CONFORMANCE,
  TRACE or either schema changes the contract digest `--version --contract`
  prints; `docs/VERSIONS.md` records the digest at each tag. The site shows the
  spec's and the engine's versions from these files: after a release, run
  `npm run versions` in `agent-neuron-site`.
- Run one fixture with `neuron-engine conform spec/fixtures --only <text>`.
  Format and command-line contract: [docs/CONFORMANCE.md](docs/CONFORMANCE.md).
- `docs/SPEC.md`, `docs/CONFORMANCE.md`, `docs/TRACE.md` and
  `spec/network.schema.json` are compiled into the engine (the MCP server
  serves them as `spec://` resources), so editing one changes the binary and
  `rust-engine/tests/mcp.rs` compares them.

## Things that are easy to get wrong

- Run cargo for the engine's tests one test at a time. `rust-engine/.cargo/config.toml`
  sets `RUST_TEST_THREADS=1`, but cargo reads that file only when it is started
  inside `rust-engine/`; `npm run engine:test` sets the variable itself for that
  reason. The tests start real processes and listen on real ports, with timing
  margins: on a loaded machine one can fail, so run a failing test again alone
  before you believe it.
- A level 0 call holds 3 threads here (stdout, stderr, the wait), 4 on a peer worker (with the thread of the call itself), and one more while its input is written: a machine that limits threads (about 2,048 a process on a macOS runner) limits the copies running at once, and a refused thread is an `exit 127:` error.
- Start every program through `host::spawn_group`. On macOS a pipe is not close-on-exec from the moment it is made, so
  two starts at once can leak one program's pipe into the other, and its call then waits for the other to exit (#116):
  `spawn_group` starts them one at a time there (past a start that hangs, after a second). Sockets have the same gap:
  end a connection with `shutdown`, not only by a drop.
- The engine is POSIX only (process groups): macOS or Linux. Confinement
  (`run --confine`) needs macOS, or Linux 6.12. `https` goes through the system's
  `curl` (`src/curl.rs`), since a std-only crate has no TLS: a run that needs it is refused without it.
- A program gets only `PATH` and the names in its `env`, so a Python neuron
  needs `python3` on `PATH`.
- `engine run` reads inputs with `at` relative to the start of the run, and the
  clock starts when every `serve` neuron is ready.
- `spec/examples/alerts.network.json` names its shell detectors and their data
  in `examples/alerts/` by relative path: move one and move the other.
- The alert storm runs real processes on the real clock, so its counts (flags,
  calls, cut) move with machine load; only the seven diagnoses are stable.
- `examples/team-demo.mjs` builds and runs the debug binary
  (`rust-engine/target/debug/neuron-engine`) and rebuilds it when a source file
  is newer; the other demos use the release binary.
- `--stream -` is not standard output: it writes a file named `-`. `--stream /dev/stdout` is, with the answers mixed in.
- A trace ends with a `finished` event per trace (SPEC 7.2); fixtures compare it only with `"finished": true`, as notes
  need `"notes": true`, so a fixture about something else does not change when the trace gains an event.
- The conformance runner checks the live stream (SPEC 9.1) against the events of every run it makes, so an engine
  change that reorders, drops or hands over its events fails every fixture. A neuron with `effect` is never cut by
  staleness and fails as `unknown`, not `error` (SPEC 11); a composed neuron states `effect` exactly when its file has an effect neuron (11.5).
- Other projects may copy `traces/` and `examples/trace/replay.mjs`, so a breaking format change bumps `version`
  (rules in `docs/TRACE.md`).

## Known limits

Open problems are GitHub issues.
