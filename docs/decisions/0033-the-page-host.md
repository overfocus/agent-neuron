# Decision record 0033: the page host (2026-12-17)

**Status: decided** (Kevin, 2026-12-17: "The real engine", for a colony a visitor can feed in a web page). Built:
`Engine::paged` and the `Programs` trait (`rust-engine/src/engine.rs`), the WebAssembly build
(`rust-engine/web/`), its JavaScript (`rust-engine/web/page.mjs`) and `npm run demo:page`. No change to the
network file, the SPEC's rules or a fixture.

## The problem

A network can only be watched in a web page as a recording. The engine runs on a machine and its programs are
processes, so a page that lets a visitor change something (put food down for the colony, say) would have to fake
the engine in JavaScript or call a server. Neither is agent-neuron running.

## What

1. **A third host, the scripted one asked.** The engine has two hosts: the real one (processes, the clock) and the
   scripted one of the fixtures, whose programs are plans written down in advance and whose clock is the heap's.
   The page host is the scripted host with its script asked for: when a call starts, the engine asks the page's
   `Programs` what it does, and the answer is a call entry of CONFORMANCE 5.1 (`{after, reply}`, `onCancel` as
   ever); a `serve` program's start is a start entry. Everything else is the scripted host's own code: the order of
   6.2, staleness, thresholds, the ground and its draw, timeouts, restarts.
2. **Stepped by its caller.** `advance(t)` fires every wake-up due before `t` ms of the run and stops the clock at
   `t`; `page_inject` injects now (a live producer's injection, SPEC 4.1), so an injection made at `t` goes before
   a wake-up due at `t`, as an injection does at a tie (CONFORMANCE 4.1). Like a live run (decision 0020) the page
   host is never over and keeps no events: each goes to the stream.
3. **What it runs.** `source`, `run` and `serve` neurons, counted entries and the ground. It refuses `http` (as the
   scripted host does), `human`, composed files and shared processes: none of them is a program it can ask.
4. **WebAssembly.** The library builds for `wasm32-unknown-unknown`: off unix, what only processes need (process
   groups, signals, file descriptors) is left out and fails as a refused system call would; the page host makes
   none. `rust-engine/web/` is a crate of its own, a `cdylib` with no dependency but the engine and no bindings:
   two imports (`start`, `call`) and a handful of exports, about 180 KB gzipped. `page.mjs` wraps them for a page
   or Node 22: a program that throws answers `{error}`, and a program may not call back into the page while it
   answers (the engine is busy).
5. **Bounded memory.** A page runs until it is closed, so the page host lets go of what decision 0020 keeps: the
   work records themselves. Records are named by their place in the list; the front of the list goes once it is
   done and every trace of it is forgotten, and a record let go reads as what it was by then (done, emptied). A
   write to one would be a bug, so `page_stats` counts them, and the tests assert none. The page keeps no list of
   its injections either. What is held is what the open traces need: a colony of 240 ants making 1,400 calls a
   second holds about 6,000 records, and 17 MB of memory, after half an hour as after two minutes. The real host's
   live runs keep every record as before.

## Why

The scripted host already is an engine on a virtual clock that asks nothing of the operating system; it only lacked
a way to learn a program's answer at the time of the call. Asking for the entry keeps the engine one engine: a
page's network is checked, routed and timed by the same code as a fixture's, and the test below holds it to that.
Stepping from outside matches how a page lives (a frame at a time) and keeps the engine free of any clock.

## What it costs

- A `Programs` field and seven public methods on the engine (`paged`, `advance`, `page_inject`, with `page_now`,
  `page_next`, `page_settled` and `page_stats` to read it; `refusal` was made public too), and one branch each
  where the scripted host reads its script.
- The work list became a type of its own (`Works`), with an offset for the records let go.
- `#[cfg(unix)]` on the code that needs processes, and stand-ins for eight system calls off unix.
- A second crate to build (`npm run engine:page`, which needs `rustup target add wasm32-unknown-unknown`). It is not
  part of `npm run check`.
- A program asked is a program trusted: an answer that is not a call entry is a harness failure, and the engine
  stops (on WebAssembly, the module traps).

## Acceptance

`rust-engine/tests/page.rs`: every fixture the page host can host (266: no observer, no refusal, no person, no
composed file, no shared process) is run by the scripted host and by the page host whose programs play the same
script, and the events are the same, event for event. One fixture is left out by name, and why: its scripted run
is over at a kill and never restarts the process that crashed, while the page host is never over and restarts it.
`a_page_that_runs_for_ever_holds_only_what_its_open_traces_need` makes 40,000 calls and holds no more records at
the end than after the first hundred ticks, with none let go ever written to (it fails with the letting go turned
off: all 40,000 held). agent-neuron-demos' `test/city.test.mjs` runs the colony for half an hour of its time and
asserts the module's memory is the same at ten minutes and at thirty.
`npm run demo:page` runs a ground-routed network of `serve` and `run` neurons in Node on the WebAssembly build.
