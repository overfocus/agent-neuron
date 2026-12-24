# Decision record 0041: telling a neuron how the calls it caused ended (2026-12-24)

**Status: decided (Kevin, 2026-12-24): A, do not build it.** The engine and the schema do not change. The pattern
that does the job today is written down as an informative note in SPEC 5.5, pinned by the fixture
`gather/an-echo-gathered-alone-says-which-call-failed`. The experiment is the `mosan` demo in
[agent-neuron-demos](https://github.com/overfocus/agent-neuron-demos) (`npm run demo mosan`).

## Where the question comes from

MOSAN, the multi-objective state-action network
([Sagnelli et al., Mach. Learn.: Sci. Technol. 7 055009, 2026](https://iopscience.iop.org/article/10.1088/2632-2153/ae9fb7);
[code](https://github.com/Docdomee/MOSAN)), is a loop of language-model agents that runs machine-learning
experiments. Its memory is a graph: a node is a state, an edge an action, and an edge keeps a vector of what the
action did (accuracy, overfitting, speed, latency, memory) and a Q-vector beside it. A lens, a set of
weights, ranks past actions as advice to the agent that picks the next one.

What would the engine need for it? Most of it is there:

| MOSAN | Here |
|---|---|
| Phases in order, a debate only when stuck | links; a level 1 reply that names `to` (3.2) |
| 15 steps a cycle, one kept for the summary | `budget`, with the decider a composed neuron whose `cost` is 14 (10.5) |
| A person's directives | a `human` neuron, or an injection |
| The graph, its Q-values and lenses, temporary nodes from other datasets | one `serve` neuron that owns its file |
| Training runs | `run` neurons. A `timeout` is at most an hour (2.4): a longer job has to be started and asked after |

Q-values, matching states and weighing objectives are how one neuron decides, so they are a program's (2.8). The
`ground` cannot hold them and should not learn to: it is one decaying sum per place, with no next state.

One thing looked missing. **A failed call forwards nothing (6.1).** Its `error` is in the trace, and the neuron
that sent the work never hears of it, so a memory on the path would learn from its successes only. An observer
sees the error, but one that fed it back would change the run's answers, which section 9 rules out.

## The proposal that was tested

An option beside `gather` that adds to the gathered call how each target call ended:

```json
{"payload": …, "inputs": […], "from": […],
 "sent": {"trial": 7},
 "outcomes": [{"neuron": "trial", "end": "error", "code": "timeout", "ms": 1000}]}
```

One entry per target call, `sent` the payload that caused them, never the error's text, and a call even when
nothing came back.

## The experiment

A decider picks one of six invented actions each round. The most tempting one fails 80% of the time; failures
crash or hang to the time limit. Its memory uses MOSAN's vector update, and it hears of failures in three ways:

- **silent**: from the answers that come back, and no others;
- **guess**: it takes a try it has not heard from for 1.5 times the time limit for a failure;
- **told**: it hears how every try ended, as `outcomes` would tell it.

The rule for reading it was fixed before the first run: MOSAN is a reason to change the engine only if `told`
beats `guess`, the best a program does alone, by 10% or more of worth per try in the default setting and in at
least half of the sweep.

500 seeds a setting, 60 tries unless said, on a virtual clock (`npm run demo mosan -- --sweep-only`). Worth is
100 x (share of the error removed - 0.005 x minutes), per try; ± is 95% of the paired difference:

| Setting | silent | guess | told | told over guess |
|---|---|---|---|---|
| default | 5.64 | 5.72 | 5.72 | 0.1% ±0.5% |
| half the failures | 10.14 | 10.01 | 9.93 | -0.7% ±0.4% |
| 1.25x the failures | 5.33 | 5.32 | 5.29 | -0.5% ±0.4% |
| one try at a time | 5.64 | 5.75 | 5.73 | -0.4% ±0.4% |
| 200 tries | 5.77 | 6.23 | 6.13 | -1.7% ±0.8% |
| 2 machines, tries wait | 5.65 | 5.72 | 5.71 | -0.1% ±0.7% |
| plain mean, not Q | 5.66 | 5.98 | 6.02 | 0.7% ±0.9% |
| plain mean, 2 machines | 5.66 | 5.99 | 6.01 | 0.4% ±0.9% |

**The rule is not met in any of the 8 settings.** There was room to meet it: a random pick is worth 4.96 and the
best action 7.62. Even `silent` is at most 8% behind `guess`. This is an invented world with six actions and three
states; it says nothing of MOSAN's own results, and a world where failures are rarer or dearer could differ.

## What the experiment turned up: `gather` already says it

A gather closes when every target call has ended, failed ones included (5.5). So link the work and an **echo**
neuron (`"run": ["cat"]`) side by side, and gather both:

```
decider (gather) -> trial -> decider
                 -> echo  -> decider
```

When the trial fails, the gathered call has the echo and no trial: that try failed, and the echo's payload says
which. By 5.5 it holds for whatever ends a call with nothing forwarded, on an
`http` or a composed target too, with no wrapper around the program; crashes and hangs of a `run` neuron are
what was tried. On the engine (v0.20.4) the decider heard of 14 failures of 14 this way,
crashes and hangs, where the other two heard of none. The pattern costs one small process a try and a `within` longer
than the slowest try.

What it still cannot say:

- **why** the call ended: a crash, a time limit, a refused budget and an answer of quiet look alike;
- **how long** the call itself ran: the decider's own clock includes any wait under `maxInflight`.

## Options

**A. Build nothing; write the pattern down.** A failed call is heard of by gathering it with an echo.

**B. Build `outcomes`.** It adds the code and the time, and saves the echo. It is a sixteenth option (2.8) and a
format minor, and needs an answer to which input a call answers when nothing came back.

**C. An observer that injects failures.** Refused: section 9's test.

## Decision

**A**, as recommended. The measured gain from B is nil here, and the pattern gives a neuron the part that mattered. Reopen B when
a real network has to act differently on the *kind* of failure (try again after a time limit, stop on a refused
budget) and cannot learn it any other way.

The pattern goes into the SPEC as a note under 5.5, not into the docs only, so that a fixture holds every engine to
what it rests on: a gather closes when a failed call has ended.
