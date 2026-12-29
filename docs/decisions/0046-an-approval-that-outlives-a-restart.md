# Decision record 0046: an approval that outlives a restart (2026-12-29)

**Status: decided (Kevin, 2026-12-29):** a wrapper keeps replies; an approval is used up by the effect it leads to; a run that cannot
keep to that does not start; unsigned page questions stay as they are. Steps 1 and 2 are built, and the rule for chains is in SPEC
Appendix F. Step 3, a real use, is not begun.

## Where the question comes from

A person answers hours later, and laptops restart in between. Approvals across machines are what this project is for
([decision 0040](0040-approvals-across-machines.md)), and [issue #30](https://github.com/overfocus/agent-neuron/issues/30) asks for a hold
that survives. T3 Code's workflows, the nearest thing elsewhere, checkpoint each finished step and wait for a person across a
restart ([its docs](https://github.com/pingdotgg/t3code/blob/main/docs/user/workflows.md), read 2026-12-29, not run).

Half of it is built. With `run --asks <folder> --run-file <file>` a signed question keeps its file and its `expires`, and an answer
that came while the engine was down is taken. The rest starts over.

## Measured (2026-12-29, engine v0.22.2, macOS)

`changes → review → lead (a person) → publish (an effect)`, with a script for the review. The engine is killed while the person is
asked, a signed answer is put in the folder while it is down, and the engine is started again. Three rounds, the same each time.

| Case | Times the review ran | What became of the answer |
|---|---|---|
| The page, no `--asks` | 2 | none could be given while the engine was down; asked again at a new address, with a new timeout |
| Signed, the review says the same words | 2 | taken |
| **Signed, the review words it differently** | 2 | **lost: a second question is asked, and nothing is published** |
| The same, with the review's reply kept by a small wrapper | 1 | taken |

And with two people in a row, `lead → owner → publish`, killed while the owner is asked (two rounds): **the lead is asked again**,
though the answer had led to nothing but the next question.

So there are three gaps:

1. **Work before the question is done again**, and paid for again.
2. **That work can change the question**, and then the answer fits nothing. A model seldom says the same thing twice, so this is the
   usual case and not the odd one. 0040 says so ("If an earlier step now gives something different, the question is different"), but
   not how often it would happen.
3. **An approval is used up when it is read**, not when something is done with it. In a chain of approvals, a restart goes back to
   the first one that had been answered.

The page is a smaller matter: it lives and dies with its engine, so nobody can have answered in between.

## Options for the work before the question (gaps 1 and 2)

**A. Nothing, and say how to split.** Work in one network, the question in a second one whose input is the finished work, as
agent-neuron-aidlc does. It works today. It puts a runner between the two, outside both files.

**B. A wrapper that keeps replies.** A program in front of the program: `["node", "keep.mjs", "<folder>", "--", "node", "review.mjs"]`.
It stores each good reply under a digest of the command and the input, and gives it back when the same input comes. No change to the engine
or the SPEC, and the file shows which neurons are kept. The last row of the table is this, in 12 lines.

**C. The engine keeps replies**, for every call of a run that has a run file. Nothing to remember in the network. But the engine has to
know which replies may be used again: not those of a `serve` program, whose memory a kept reply does not rebuild, and not those of an
effect. That is a new option on a neuron, or a rule that surprises.

**D. The engine saves its whole state and goes on.** Refused in [DURABLE-STATE.md](../DURABLE-STATE.md) (its shape B): queues, slots and
counters would become part of the contract.

**Proposed: B.** It passes the rule of SPEC 2.8, since a program can do it for itself. C is worth another look if people keep
forgetting the wrapper, and what they lose by it is money.

What B has to say plainly:

- **Never around an effect.** The wrapper cannot know whether a payment that was cut off went through.
- **One folder for one run.** Two equal inputs get one reply, which is right after a restart and wrong for a clock or a die.
- **Not for `serve`, `http` or a composed neuron.** It stands before a `run` program only.
- **The replies are on the disk as they were**, with whatever they hold. The folder is the run's own, not the shared one.
- **It does not keep the race.** Kept replies come at once, so a `threshold` or a `within` upstream can close in another order and
  give another question. Not measured.

## The rule for a chain of approvals (gap 3)

Today the run file notes an answer as used before it is handed on, and 0040's fourth decision asks again after a crash that follows. That
is right when the answer let something happen. Proposed instead:

> **An approval is used up when an effect it led to starts.** Until then a restarted run may take the same answer again.

- The run file gains the answer itself, and a line that says it is spent, on the disk before the effect starts.
- An effect that started and did not end is as today: the question is asked again, and the page says why.
- `expires` still counts for the time the answer was first taken. An answer that was in time stays in time.
- **It leans on `effect` being declared.** A `publish` that is not marked as an effect would run again on the old approval, where today a
  person is asked. So a run with a run file should refuse, or at least warn, when a person's answer can reach a program that is
  neither an effect nor said to be harmless. How to say that is the open part of this rule.

## What this would not give

- **Inputs.** A run started again begins from its inputs. With `--inputs -` whoever wrote them has to send them again.
- **The page.** A question that is not signed is asked anew, with a new address and a new timeout.
- **A run that starts itself.** Something else has to start the engine after a reboot.
- **Notifications**, and answering from a phone. 0040 leaves both out, and they need a record of their own.

## Order of work, if decided

Each step is useful alone and stops for a yes.

1. **The wrapper**, in `examples/approval`, with a test that kills the engine and answers while it is down: the case above that fails
   today. The guide says when to use it.
2. **The rule for chains**, in the run file and SPEC Appendix F. Tests: killed at the second person, the first is not asked again;
   killed after the effect started, the first is; an old run file is still read.
3. **A real use** in agent-neuron-aidlc or the workshop, before anything goes further.

## Step 1, as built

`examples/approval/keep.mjs`, with its tests in `rust-engine/tests/asks.rs`. What building it settled:

- **Only a reply that ended well is kept**, and it is on the disk, whole, before the engine hears it. A failure is tried again.
- **It is an example to copy**, not a part of the engine: a short Node program with nothing to install.
- **The failing case is a test too**: without the wrapper, another wording is another question, and nothing is published.

## Step 2, as built

In `asks.rs`, with the call that notes it in the engine's one place where every call starts. What building it settled:

- **No new option.** A harmless step between an approval and its effect is refused like any other. Marking it `effect` is the way
  out, and the approval is then used up there.
- **A person nothing follows is as before.** The answer leaves the run and may be piped into something, so it is used up as it goes.
  agent-neuron-aidlc's sign-off is such a run, and nothing changes for it.
- **It uses up too much rather than too little.** An effect takes every answer in the run that can lead to it, whatever its trace. In
  a run with many requests at once, a restart can ask somebody again who need not have been.
- **A kept answer is checked again** at the restart, signature and all. If its key has gone from the grants, the question is asked anew.
- **The run file keeps version 1.** An older file reads as it did. An older engine refuses a file with a `taken` line.
- **If the note cannot be written**, the effect does not start and the call fails with `start`.

## Questions for Kevin

| # | Question | Proposed | Decision |
|---|---|---|---|
| 1 | Keep replies in a wrapper (B), or in the engine (C)? | **B**, and look at C again after a real use | **B** (2026-12-29) |
| 2 | Is an approval used up by the effect it leads to, and not by being read? | **Yes.** It changes 0040's fourth decision for chains | **Yes** (2026-12-29) |
| 3 | When an answer can reach a program not marked `effect`, refuse the run or warn? | **Refuse**, only for runs with a run file | **Refuse** (2026-12-29) |
| 4 | Leave unsigned page questions as they are? | **Yes.** Who needs a restart has `--asks` | **Yes** (2026-12-29) |
