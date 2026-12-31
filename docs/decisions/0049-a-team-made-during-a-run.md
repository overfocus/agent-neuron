# Decision record 0049: a team made during a run

**Status: decided (Kevin, 2026-12-31), and built on a branch.** After an experiment without engine changes (local branch `spike/teams`).

A lead agent should be able to decide, during a run, which helpers it needs and in what order. The engine still enforces the edges and never decides them: something else writes the network
file, and it is judged like any other.

## What the experiment says

The rules hold: a lead that may only name approved helpers could not add a program, a permission or money. What fails from outside the engine is everything that has to reach through the step: a person's
question, confinement within confinement, a killed engine, and a trace that shows who did what.

## The proposal

A `network` neuron may take its file from its input instead of from the disk:

```json
{ "id": "team", "network": { "helpers": "helpers.json", "most": 5 }, "cost": { "cents": 200 }, "timeout": 600000 }
```

- **Its input is** `{"network": <a network file>, "input": <any value>}`. The lead is an ordinary neuron before it, so a check or a person can stand between the lead and its team.
- **The network file** names helpers by their name on the list, with `threshold`, `within`, `gather`, `maxHops` and links. Any other field is refused. So is a file that `check` would refuse.
- **The list** is a file you wrote: for each helper its neuron file, its `cost`, and whether it `claims`. The lead never sets those.
- **It runs as a composed neuron does** (2.6): one pool from the neuron's `cost`, cut and timed out as a whole, sealed, its people on the run's own page, its programs held by the run's own confinement.
- **A refused plan** is an error of the call with a code of its own, `plan`, and starts nothing.

It is an added field, so format 1.1 once the spec is 1.0 (decision 0048).

## The answers (Kevin, 2026-12-31)

1. **The plan comes in as input**, from a lead that is a neuron of its own, so a check or a person can stand between the lead and its team.
2. **The approved list is a file of its own**, so several networks can share it and a change to it is reviewed by itself.
3. **A team cannot make a team** in this version. It can be added when somebody needs it.
4. **`run`, `http` and people first.** A `serve` helper would have to start, say `ready` and stop for each team.

## As built

- SPEC 2.12, format 1.1, `spec/helpers.schema.json`, and a failure code of its own, `plan`.
- **A plan says `helper`, not `neuron`**, for the name on the list: `neuron` names a file everywhere else.
- **The list is planted once**, before the run, like a composed file nobody calls. Its programs are found, held and given their settings then. A plan's neurons are copies of those, so
  a plan reads nothing from the disk, and a file changed during the run changes nothing.
- **A helper's path is its name on the list**, not the plan's id. A lead that could name the person asked could make one question look like another.

- **A plan is judged link by link, up to the first that is wrong.** An independent review froze the engine for minutes with a plan of many bad links, because `check` looks for every error and
  where it is. The same review had the list added to the files a signed answer vouches for, and the plan judged before an approval is used up.

## Left open

- **Grants (Appendix D) cannot name a person inside a composed network**, and so cannot name one on a team. A run without `--grants` asks them on its page. *(They can since [decision 0051](0051-reaching-people.md), step 1.)*
- **A person who approves a plan** answers in their own words, so a small program has to hold the plan until they do. Nothing in the engine does that yet. *(Since [decision 0051](0051-reaching-people.md), step 2, a team
  takes the text their yes sends on.)*
- **What a finished call used stays in memory** until the run ends: about as much as the same neurons written in the file. A run that makes very many teams grows with them.
