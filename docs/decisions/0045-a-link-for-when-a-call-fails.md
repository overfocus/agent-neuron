# Decision record 0045: a link for when a call fails (2026-12-26)

**Status: decided (Kevin, 2026-12-28): B, a link with `"on": "failure"`, as the design; not built.** The engine, the SPEC and the
schema do not change yet. It is built together with the first network that needs it.

## Where the question comes from

A call that fails forwards nothing (SPEC 6.1). Its `error` is in the trace, where a person or an observer can read it, and no
neuron hears of it. So a network file cannot say "if the reviewer times out, ask the other one", or "if nobody answers by
tonight, ask someone else".

[Decision 0041](0041-how-the-calls-ended.md) met one half of this and built nothing. Its question was whether the neuron that
**sent** the work should be told how it ended. This one is whether a failure can start work at **another** neuron. 0041's
experiment measured learning from failures and says nothing about recovering from them, but its bar still counts:

> Reopen B when a real network has to act differently on the *kind* of failure [...] and cannot learn it any other way.

## What works today

| Way | What it covers | What it does not |
|---|---|---|
| `retry` (2.4) | the same program again | anyone else |
| The program answers its own failure | errors it can catch, and a deadline of its own | a crash, a hang, a refused budget; a `human` neuron, which has no program |
| `gather` with an echo (5.5) | whatever ends a call with nothing sent back | why it ended; it needs an echo, a `within` longer than the call, and a sender that can choose who to send to |
| `network` around the neuron | nothing more: the outer call fails, code `inner` | |
| An observer that injects | refused by section 9: remove it and the answers change | |

Our own networks use the second way. A reviewer that fails in agent-neuron-aidlc still votes, `approve: false` with `failed`,
and one in agent-neuron-openfactory still votes, as absent. Both know better than an engine could what a missing vote means.

**The gap is the `human` neuron.** When nobody answers in agent-neuron-aidlc, its runner prints "nobody answered in time" and the
network does nothing more. A person who is away cannot answer "I am away". By the SPEC a `gather` with an echo could pass the
question on; that has not been tried.

## Evidence: the story demo (2026-12-27)

A choose-your-own-adventure (`demos/story` in agent-neuron-demos) was built partly to try this. Three writers are asked
at once and the story gathers what they send, with an echo beside them. On the engine (v0.22.0):

| What failed | What the network did | Enough? |
|---|---|---|
| One writer of three hung | the gather closed at its `timeout`, and the reader chose from two | yes, with no echo |
| All three hung | the echo came back alone, and the story asked the reader what to do | yes |
| All three hung, no echo | nothing started, and the run ended without a word to the reader | no: the echo is needed |
| A reader in a group never voted | the gather closed at that reader's `timeout`, and the votes there were counted | yes, with no echo |
| **The budget was spent** | **the same as three hung writers** | **no** |

The last row is 0041's bar, met in a small way. A hung writer is worth asking again and a spent budget is not, and the echo
cannot say which it was. So the page offers "Ask the writers again" when that can only be refused, and tells the reader
to look in the terminal, where the demo's runner has read the `error` event. The program could count its own calls, but only by
keeping a second copy of a limit the engine already holds.

It asks for less than B, though. The neuron that needs to know is the one that **sent** the work, so 0041's `outcomes` (E below)
would do as well, and so would a `failure` link back to the sender.

## Evidence: the kanban demo (2026-12-27)

A board (`demos/kanban` in agent-neuron-demos) has to move a stuck card to "Blocked" and ask a person. No neuron is told that a
card is stuck, so an observer reads the run and injects it through a source, `watch`. That works, and it fails the test of section 9:
remove the observer and the answers change. It is the first network of ours that could not do its job inside its own file.

| What the observer passes on | Would B carry it? |
|---|---|
| An `error`: a worker, the checks or a reviewer out of time or out of budget | yes, `failure` |
| An `unknown` from shipping | yes, `unknown` |
| A vote that `expired`: the reviewers never agreed | no, a drop is not a failure |
| A card that ran out of `hops` | no |
| A person who turned the question down (`quiet`) | no, that is an answer |

- **It needs more than the sender's view.** Workers are reached through another neuron and reviewers answer the tallies, so a gather
  at the board would not see how either ended. Here B does what E cannot.
- **B would not retire the observer.** Three of the five rows stay. The injection also starts a new trace with a new budget and new
  hops, which "try again, with new effort" depends on, and a failure link keeps the old ones.

## Options

**A. Build nothing.** The table above stands, and the echo is the answer for a network that needs one.

**B. A link that carries failures.** A fifth link field, `on`:

```json
"links": [
  { "from": "ask", "to": "owner" },
  { "from": "owner", "to": "apply" },
  { "from": "owner", "to": "deputy", "on": "failure" },
  { "from": "deputy", "to": "apply" }
]
```

The way a failure goes is in the file, so `check` can follow it, a drawing can show it and the trace records it as a signal.

**C. An option on the neuron**, `"onFailure": "deputy"`. It says the same, but it is a way from one neuron to another that is not
in `links`, where every reader and drawing looks for them.

**D. Send failures along the ordinary links.** No field, but every program in every network would have to tell a failure from
an answer. It breaks what runs today.

**E. `outcomes` on a gathered call**, 0041's B. It tells the sender and nobody else.

## Why B, with its first user

It passes the test of 2.8. Whether a failed call starts another is how neurons connect, a hung or absent neuron cannot say it
for itself, and the engine reads that the call failed, never what anyone said. It is the class `retry` was admitted in.

**No network we have would be finished by it.** The story demo cannot act rightly on a failure for want of its code, and it still
plays. The kanban demo is the stronger case, since it had to leave its own file to hear of failures, but B would replace only part of
its observer. So neither is a reason to build B now. The likely first user is handing on an
approval that nobody answered, which belongs to the approvals of [decision 0040](0040-approvals-across-machines.md). Build the
two together. If the echo turns out to do that job well enough, this record should end as A.

### The rules it would add

**What it carries**

- `on` is `"failure"` or `"unknown"`. A link without it carries answers, exactly as today.
- **`failure`** fires on an `error` of 6.1, with any code, once the call is over: an attempt that a `retry` follows does not fire it.
- **`unknown`** fires on an `unknown` (11.3), and `failure` never does. After an `unknown` the effect may have happened, so a
  fallback that does the work again could do it twice. A file has to ask for that by name.
- **One `unknown` attempt makes the whole call `unknown` here.** With `retry` on an effect neuron, the first attempt may be
  `unknown` and the last an `error`. The effect may still have happened, so the `unknown` link fires and the `failure` link does not.
- **A drop is not a failure.** Work that went stale, expired or ran out of hops fires neither.

**The signal**

- Its payload says what failed and what the call was given:

  ```json
  { "failed": { "neuron": "owner", "code": "timeout", "attempts": 1 }, "input": { "...": "the call's payload" } }
  ```

  A threshold or gathered call adds its `inputs`.
- **The error's message is left out.** It can hold a program's stderr, which may hold a secret and would then reach other
  programs. It stays in the trace, as now.
- It is an ordinary signal: `from` the neuron that failed, on the same trace, with the hops and key an answer's forward would
  have had. Its `cause` is the input's id, since there is no answer to name. Budget, `maxHops` and staleness apply to it.
- The `error` event is still written. A failure that was handled is still a failure in the trace.

**What stays the same**

- Reply `to` (3.2) and the ground's draw (4.5) choose among answer links only. A program cannot send itself down a failure link.
- A neuron whose only links are `on` links still has no outgoing link for its answers, so they are still results of the run.
- A cycle through an `on` link is a cycle, and needs a `maxHops` in it.
- The same pair may be linked once for answers and once for each value of `on`.

**Where it meets the rest**

- **Composed neurons.** A failure inside that a fallback made good is not `inner`, if `exit` replies: that is already step 2 of
  2.6. A fallback for `exit` itself cannot reply for it, so `check` should warn.
- **`threshold`.** A failure signal counts as that sender's input. A tally with failure links from its three checkers therefore
  acts on two *outcomes*, not two votes, and its program has to look. The guide should say so loudly.
- **`gather`.** A failure link back to the sender counts as a return. That gives 0041's sender the code, with no echo.

## What it would touch

- **SPEC** 2.1.1 (minor 0.17), 2.5, 2.7, 2.8, 4.4, 5.4, 5.5, 6.1, 6.2, 7.1, 11.3, and the schema. An older engine refuses the file and says why.
- **The engine**: the end of a call, the check, and a call placed on a peer. How a lost peer's failures behave has to be tried.
- **Fixtures**: each code; `retry` first; `unknown` apart from `failure`; each kind of drop firing nothing; keys and staleness;
  a refused budget; `threshold`; `gather`; a composed neuron; a neuron with only `on` links; each refusal.
- **Drawings**: the viewer, Studio and the desk page, which would show a person the failed question.

## What it does not do

- **It does not choose by code.** One link takes every failure, and the neuron it leads to reads `code`. A list of codes on a
  link can be added if networks need it.
- **It does not survive the engine.** If the run itself dies, no link fires.
- **It does not undo anything.** Work that was half done stays half done.

## Decisions, taken

1. **B is the design, and it is not built now.** It is built with the first network that needs it, most likely the one that hands on
   an approval nobody answered. If an echo does that job well enough, this ends as A.
2. **`unknown` is a value of its own.** Otherwise a fallback could repeat an effect.
3. **The error's message is left out of the payload.** The code is enough to act on.
4. **A failure counts towards a `threshold`**, as any signal does, so a tally can learn that a voter is gone. Its program has to tell
   a vote from a failure, and the guide has to say so. This is the least certain of the four: look at it again when it is built.
