# A memory that one step writes, after a yes

What one run is told, the next one knows. The memory is a file, and four things keep it honest:

- **One step writes it.** `remember` has the only `write` in the network file, and `--confine` holds every other program to that.
- **A person comes first.** Nothing reaches `remember` but through `keeper`: approve the lesson, say it better, or say no.
- **It is short.** At most 20 lessons of 300 characters, because every lesson goes to every run.
- **You can read it.** `memory/lessons.jsonl` has one lesson a line. Take a line out and it is forgotten.

```
asks ─▶ recall ─┬─▶ work                              the work, with what is remembered
                └─▶ suggest ─▶ keeper ─▶ remember     what to remember, if you say so
```

## Try it

```sh
npm run demo:memory             # open the address it prints and answer
npm run demo:memory -- --auto   # answers by itself
```

The first run greets a customer with "Dear Ada Example,". She has asked for first names. If you approve that, the second
run says "Hi Ada!" and does not ask you again.

`work` and `suggest` stand in for agents. Give a real one the `lessons` it gets in its prompt.

## Why a person

A lesson steers every later run. What an agent proposes may come from a mail or an issue that anybody can write, and a
planted line would come back each time. A bad answer is seen once. A bad lesson stays.

## What it is not

- **Not held without `--confine`.** The network file says who may write. Only a confined run enforces it.
- **Not a search.** Every lesson goes to every run. That is fine for 20 and not for 2000.
- **Not proof that a lesson is followed.** For that, put a step after `work` that checks.
- **Not for two runs at once.** Each writes the whole file, so one of two that remember in the same moment is lost.

Covered by `memory.test.mjs`. Another memory, which fades and is not in words, is the ground (`--journal`, SPEC 4.5).
