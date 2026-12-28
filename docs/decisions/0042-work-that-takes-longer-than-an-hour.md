# Decision record 0042: work that takes longer than an hour (2026-12-25)

**Status: decided (Kevin, 2026-12-25): C, named `silence`, with the caps of the table below; `human` stays at a day.**
Built on `feat/silence`. The rules are in SPEC 2.4 and 3.2, and the fixtures in `spec/fixtures/silence/`. The text below is the
proposal as it was decided on; "What the build changed", at the end, says where the engine departs from it.

## Where the question comes from

A neuron can live for as long as its run does, and a live run (decision 0020) has no end of its own. One **call**
cannot: `timeout` is at most an hour (SPEC 2.4) on every kind but `human`.

| What | Longest today |
|---|---|
| A `serve` neuron's process | no limit |
| A live run | no limit |
| A `human` neuron's wait | a day (decision 0008) |
| A held input, `within` | a day (decision 0024) |
| **A call of a `run`, `serve`, `http` or `network` neuron** | **an hour** |

Three cases have met it:

- **A priority queue** (the `queue` demo, on a branch of agent-neuron-demos). It holds a call open for each waiting
  job and answers them in its own order. The engine (v0.20.4) held 100,000 open calls and lost none, but no job may
  wait more than an hour.
- **Training runs** (decision 0041): "a longer job has to be started and asked after".
- **A gate that waited on a person** (decision 0024) lost its result to the hour. That was mended for people and for
  joins; every other kind was left as it was.

I found no record of why an hour was chosen.

## Why not only raise the number

On a `serve` neuron `timeout` is four limits in one (SPEC 3.2):

1. how long a call may run;
2. how long the program may take to say `ready`;
3. how long a `ping` may go unanswered before the process is a hang;
4. how long a cancelled call may keep its slot before the process is a hang.

The first is about the work, the other three about whether the process is alive. A day for the first is a day for
the others: a process that hangs at its start holds the run's start up for a day.

There is a second gap. The engine pings a neuron **only when nothing is running**, so a process that hangs in the
middle of a call is noticed at that call's `timeout` and not before. At 30 seconds that is no trouble. At a day it is.

The SPEC already names the first half of this as open (appendix B, "Share, later": "a process-wide limit and a
call's limit apart").

## Options

**A. Raise the cap and change nothing else.** One number, no new field. A long call is then possible, and a hung one
is noticed as late as the longest call may be.

**B. A neuron says it is still working.** A new message, `{"type": "working", "re": 7}`, starts the call's `timeout`
again, so that `timeout` is the longest silence and a call has no limit of its own.

- It can say that one call is alive, which a ping cannot.
- It is a new message for every program to learn, and needs a form for "all my calls", or a queue of 100,000 jobs
  sends 100,000 of them each time.
- It takes a limit away from the network's author: a program could keep its call open for ever, where today the file
  says how long it may take. That needs a second, overall limit to put right.
- Nothing in the file says that a program relies on it. An engine that does not know the message ignores it (3.2), and
  the call times out there with no word of why.
- A composed neuron would need a rule for passing it outward.

**C. An option for the process, and `timeout` for the work alone.** A sixteenth option, `silence`, on `serve`: the
longest the *process* may leave the engine without an answer. It takes over limits 2, 3 and 4 above, and a neuron
that has it is pinged while it works too. `timeout` keeps limit 1, and its cap goes up.

```json
{ "id": "queue", "serve": ["node", "queue.mjs"], "timeout": 604800000, "silence": 30000 }
```

A job may wait a week, and a queue that hangs is found within 30 seconds of the next ping.

- No new message: `ping` and `pong` are there (3.2), and one pong speaks for every open call.
- It is asked for in the file. Without it nothing changes, and no program is pinged at a time it was told it would not be.
- It is a field, so it has a minor (0.16), and an older engine refuses the file and says why (2.1.1).
- `timeout` still says the most a call may take, so a composed neuron needs no new rule: the outer `timeout` covers
  the whole call, and a hang inside is found inside.
- It asks one thing of the program: to answer a ping while it works. A program that blocks on its work cannot, and
  should leave the option out or do the work beside its reading loop.
- It says that the process is alive, not that each call is getting anywhere. A program that loses a call and goes on
  answering pings is found at `timeout`.

## Recommendation: C

It adds one option and no message, uses what the engine does already, and leaves `timeout` meaning what it means. The
queue demo's two programs were each sent a ping with a call open and answered it as they stand, so the queue would
need a change to its network file and none to its code.

By 2.8 a new option must be the engine's to apply and not a program's. A hung program cannot report that it hangs.

### The rules it would add

- **`silence`**: integer ms, at least 1 and at most 3600000, on `serve`. Without it the neuron behaves exactly as today.
- With it, a start has failed (3.2) when the program has not said `ready` within `silence`, and the process has hung
  (6.1) when a `ping`, or the cancel of a call, has gone unanswered for `silence`. What follows either does not change:
  after a hang every running call fails (`crash`, or `unknown` on an effect neuron), and the process is killed and
  restarted.
- With it, the engine pings the neuron on every tick, busy or not. A tick is skipped while a ping is unanswered, as now.
- It is a fact about the program, so in a neuron's file (2.10) an entry may lower it and not raise it, and the
  entries of one shared process must agree on it. They could then differ in `timeout`, which may wait.

### The caps

| Kind | Now | Proposed |
|---|---|---|
| `serve` with `silence` | an hour | a week (604800000) |
| `serve` without it | an hour | an hour |
| `network` | an hour | a week: what it holds has limits of its own |
| `run`, `http` | an hour | a day: nothing can ask them whether they are alive |
| `within` | a day | a week, or a join or a gather could not wait for the calls above |
| `human` | a day | a day |

A week and not no limit: a file should say when to give up. A week is also below 2147483647 ms, the longest a
JavaScript timer can wait, which matters to a host built on one. The defaults do not change: 30 seconds for
`timeout`, 10 for `within`.

## What it touches

- **SPEC** 2.1.1, 2.4, 2.8, 2.10, 3.2, 6.1 and appendix B, and the schema.
- **The engine**: the four timers of a `serve` neuron, and the check. The fixture `level1/a-busy-neuron-is-not-pinged`
  stays true, as it has no `silence`.
- **Peers.** A peer cuts the `timeout` it is sent down to an hour without a word, and kills the call 5 seconds after
  that. The caps have to go up there too, and a driver must not give a longer call to a peer that would cut it: the
  peer has to say what it can hold, and the driver refuse the placement if it cannot. How a ping to a busy neuron
  placed on a peer behaves has to be tried.
- **Fixtures**, for engines other than ours: a busy neuron with `silence` is pinged; no pong while busy fails every
  open call; a late `ready` and an unanswered cancel are measured by `silence`; a call outlasts an hour; each new cap
  and each refusal; an entry that lowers `silence` and one that raises it; shared entries that disagree.
- **The queue demo**: its network file, and the first of its three limits in the README.

## What it does not do

- **It does not save work from a restart of the engine.** Open calls end with the run. The journal keeps the ground
  (decision 0035), not running calls. Issue #30 holds that question.
- **It does not save a queue's backlog when the queue crashes.** Every open call fails, as today.
- **It does not report progress.** Nobody is told how far a call has come. If a real network needs that, B's message
  can be added beside this, for reporting and not for liveness.

## The decision

1. **C**, over raising the cap alone (A) and a message for each call (B).
2. The name is **`silence`**.
3. The caps are those of the table. `run` and `http` have a day.
4. `human` stays at a day until someone needs longer.

## What the build changed

- **Any message is a sign of life, not only the `pong`.** A ping goes into the same pipe as the program's work, so a
  program with a long backlog to read answers late without being hung. While a ping is unanswered, each message the process
  writes starts the wait again. It takes from B what was good in it: a program that cannot read while it works
  can write `{"type":"working"}` between two steps, and the engine, which does not know that `type`, takes it as life.
- **A longer call is refused when it is sent to an old peer, not when the network is placed.** What a peer can hold is
  known only once it has answered the hello, and a peer may be away when the run starts. A worker now says `longest` in
  its hello; to one that does not, a call of more than an hour is not sent. It fails at once, never started, and the
  message has both numbers.
- **A `serve` placed on a peer needed nothing.** Its caller counts the time of its calls, and pings cross as lines do.
- **A call that waits for a peer that is away** waits as long as the neuron's `silence`, where it was its `timeout`.
