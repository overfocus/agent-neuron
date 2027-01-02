# Decision record 0053: a second engine (2027-01-02)

**Status: decided (Kevin, 2027-01-02): yes to the five recommendations at the end, and the record goes on `feat/cpp-engine`
with the engine. Built on that branch (the section "As built" at the end); the required checks of the rulesets are Kevin's.**

[Decision 0023](0023-one-engine.md) left one engine and said what that costs: "a fixture and the engine can be wrong together,
and nothing in the repository notices." Its "Not decided here" left "a second engine by anyone else" open. There is one now.
This record asks whether it stays, where, and how much the gate asks of it.

## What is true today

`cpp-engine/`, the program `neuron-engine-cpp`:

- **Written from the text.** C++23 written from `docs/SPEC.md` and `docs/CONFORMANCE.md`, not ported from the Rust engine. The
  Rust engine was read only to match its messages where a fixture compares a message's start, and to check the gaps below.
- **Virtual only.** It has `conform` and `check`, and runs networks on the scripted host of CONFORMANCE: it starts no
  programs, opens no ports, and has no confinement, peers, desk or MCP. An `http` neuron is checked, never called.
- **About 4,200 lines** (the Rust engine is about 33,300), the standard library alone, nothing fetched.
- **Passes all 560 fixtures and all 10 probes on `dev`** (2027-01-02, `5912426`). A fixture that needs what it does not run
  fails as `unsupported`, never passes, not even one that expects a refusal.
- **Builds with FTLC and with g++**, warnings as errors.

Measured on one Linux computer, 2027-01-02:

| | FTLC 0.5.10 | g++ |
|---|---|---|
| Build of the whole engine | 0.17 s | 11.7 s |
| `conform spec/fixtures` | 37 ms | |
| The Rust engine's `conform spec/fixtures` | | 142 ms |

## What it found

Building it against the fixtures found rules that no fixture pinned. Each was then checked against the Rust engine: the rule
was broken there on purpose, and every fixture still passed. Each became a fixture and a mutant in
`rust-engine/mutants/mutants.json`, in its own pull request into `dev`:

| PR | Rules | State |
|---|---|---|
| #157 | a busy neuron is not pinged (3.2) | merged |
| #159 | a neuron file's `silence` stands when the entry leaves it out (2.10) | merged |
| #160 | a fixture whose level 0 reply had a `to` that was never read (made `serve`) | merged |
| #164 | five of `each` and `effect` | merged |
| #169 | six of budgets (10.1, 10.4, 10.5) | open |
| #170 | four of the ground (4.5, 4.5.1) | open |
| #172 | eight of teams (2.12) | open |
| #173 | six of `human` neurons (2.3, 2.4, 2.12) | open |

31 new fixtures and one repaired. Most of those rules were guarded by nothing; a few only by a test of the Rust engine or a
probe, which a second engine never runs as part of the contract.

Found and not yet put to anyone:

- **SPEC 2.10** compares the `env` of entries that share a process "as a set" and does not say how `may` is compared. The Rust
  engine compares it as a list, the C++ engine as a set.
- **SPEC 5.5** does not say whether a gather waits for a threshold call made partly from its forward. Both engines wait only
  when the forward completed the threshold; no fixture says so.
- **CONFORMANCE 5.2** says a `crash` reply means "the process exits with status 1", and `claims/a-crash-commits-the-reservation`
  expects a `term` note after it.
- **Rules still unpinned:** four of composed files (2.6, 2.7) and two of observers, not yet checked against the Rust engine;
  and every refusal of an `http` neuron, which no fixture can pin, because the scripted host refuses such a network before it
  checks anything (CONFORMANCE 9).

## What it costs, said plainly

- **A contract step could have to be built twice**, the cost decision 0023 removed, if the gate asks it of the second engine.
- **FTLC is young.** It is at 0.5.10 and is stable only on x86-64 Linux. It installs by a script piped to a
  shell. The engine does not need it: any C++23 compiler builds it.
- **It is not a second reader of the text in the full sense.** It was written by an assistant working in this repository, with
  the Rust engine in reach. It reads the text more independently than a port would, and less than someone else would.
- **Its tests are the fixtures.** It has no tests of its own, and none for what the fixtures cannot reach.

## What it buys

The cross-check of decision 0023's first cost, back: a fixture has to be right for two engines, one of which never saw the
other's code. A gap in the contract shows up as one engine passing where the other fails, and the mutant run keeps it found.

## The choices

- **A. In this repository, by hand.** `cpp-engine/`, run with `npm run cpp:conform` when someone wants the cross-check. No
  gate. It rots quietly between runs.
- **B. In this repository, in CI, lenient.** A CI job builds it with g++ (no FTLC there) and runs the fixtures and probes. An
  `unsupported` failure is allowed, so a contract step never has to be built in C++ to merge; **any other failure fails the
  job.** A new fixture that the C++ engine runs and fails is then exactly the signal this is for: the fixture or one engine is
  wrong, and the pull request says which.
- **C. In this repository, in CI, strict.** Every fixture must pass. Every contract step is built twice.
- **D. A repository of its own**, which runs this repository's fixtures. The cross-check happens only when someone runs it.
- **E. Not kept.** The fixtures it found stay; the engine goes, as the three of decision 0023 went.

## Questions

1. **Keep the second engine?** Recommended: yes.
2. **Here, or in a repository of its own?** Recommended: here (A, B or C), where a contract change and the fixture that
   catches it are reviewed together.
3. **How much does the gate ask of it?** Recommended: B. It keeps a contract step buildable once and still turns every real
   disagreement into a failed check.
4. **Virtual only, for good?** Recommended: yes. Real processes, confinement, peers and the desk stay the Rust engine's. The
   second engine is there to read the contract, and the contract is what the scripted host runs.
5. **FTLC or any compiler?** Recommended: any C++23 compiler, with g++ in CI, and FTLC as the fast build by hand.

## The build, if decided

On `feat/cpp-engine`, rebased on `dev`:

- a `cpp-engine` job in `.github/workflows/check.yml` with g++, failing on any failure but `unsupported` (B), added to the
  required checks of the rulesets for `dev` and `main` only by Kevin;
- the layout table and the commands in `CONTRIBUTING.md`, and a line in the README;
- decision 0023's "Not decided here" pointing here;
- `cpp-engine/README.md`'s "experimental" changed to what is decided.

## As built (2027-01-02)

- `neuron-engine-cpp conform` has `--allow-unsupported`: its exit status is 0 when every failure is for a feature the engine
  does not run yet, and 1 when any other fails. Checked both ways by breaking the engine on purpose.
- `.github/workflows/check.yml` has a `cpp-engine` job: g++ on `ubuntu-latest` (13.3, as on the computer it was tried on),
  then the fixtures and probes with that flag. It is not yet a required check.
- `npm run cpp:conform` runs the same, with FTLC; `CXX=g++` for g++.
- `CONTRIBUTING.md` has the command and a row of the layout table, the README a line, decision 0023 a pointer here, and
  `cpp-engine/README.md` the status.
