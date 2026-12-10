# Decision record 0028: a feed per neuron (2026-12-10)

**Status: decided (Kevin, 2026-12-10: every recommendation accepted). The experiment is built; nothing in the engine changes.**
Kevin pointed at two public posts of 2026-12-09 and asked for a decision record and a demo. The demo is
`feed` in [agent-neuron-demos](https://github.com/overfocus/agent-neuron-demos) (`npm run demo feed`). Nothing in
the SPEC, the schema or a fixture changes in this record.

## The two ideas

1. **A personal feed instead of a broadcast**
   ([Ishaan Goyal, 2026-12-09](https://x.com/IshaanGoyal05/status/2130821580427243916)). Past about a hundred
   agents on one shared board, sending every message to everyone bloats every agent's context, hurts caching and
   gets tuned out; making agents pull for themselves loses the bigger picture. Their answer: give each agent its
   own feed, scored in the background by a fast classifier.
2. **Identical agents that differentiate**
   ([Markus J. Buehler, 2026-12-09](https://x.com/ProfBuehlerMIT/status/2130806624248021194)). Hundreds of agents
   that start the same change themselves through their own experiments and leave notes for one another on a
   shared scratchboard; they grow into distinct specialists, each with its own history.

Only each post's opening was read; the threads' numbers were not. What follows rests on the ideas, not on their
results.

## Where agent-neuron stands

- **It has the first problem.** An answer forwards along every outgoing link (SPEC 4.4). A board linked to a
  hundred agents shows every post to all hundred, and each one is a call.
- **It already has the mechanism for the fix.** A reply may name `to`, a subset of the neuron's links (SPEC 3.2,
  4.4). A neuron in the path that scores each signal for each recipient and names the few that should see it is
  a feed. No new field.
- **It has half of the second idea.** The ground (decision 0012) keeps strength per place within a run, and the
  colony demo grows trails from it. What the ground cannot do is keep strength per (place, topic), or pick more
  than one link: a feed wants the top *k* for this topic.
- **A program cannot see who sent a signal** (SPEC 3.2: ids never reach programs). An agent that leaves a note
  says who it is in the payload.

## The experiment

`npm run demo feed`: a source of posts on eight made-up topics, one `serve` board, and *n* agents that are all
the same `run` program, each with its own notebook (how many posts of each topic it has taken up). An agent
takes a post up with a chance that grows with its share of experience in that topic, and taking it up is a note
back to the board; declining is quiet. The board runs in one of two modes on the same posts:

- **broadcast**: its answer names no `to`, so every agent is shown every post;
- **feed**: it counts the notes it sees per agent and topic (it never reads a notebook) and names, in `to`, the 3
  agents with the best record on the post's topic, plus 1 drawn at random from the rest. Ties break by a seeded
  draw, so identical agents are told apart only by what they then do.

Measured on 2026-12-10, engine f15d37f, 24 agents and 240 posts (seed 7), the feed run three times:

| | broadcast | feed |
|---|---|---|
| posts shown to agents | 5,760 (240 each) | 960 (40 each) |
| the same post taken up twice or more | 2,163 | 345 to 369 |
| posts nobody took up | 0 | 6 to 10 (3-4%) |
| mean share of an agent's notes on its own top topic | 26% | 64-69% |
| topics with a specialist (half its notes or more) | 1 of 8 | 8 of 8 |
| wall time | 86 s | 22 s |

The feed buys a sixth of the traffic and a sixth of the duplicated work for 3-4% of posts untaken, and it is the
feed, not the agents, that makes the specialists: the same agents under broadcast barely differentiate (26%
against a chance level of 13%), because every agent sees every topic. Routing by record is the experience that
shapes them. The demo's test (12 agents, 120 posts) asserts the delivery counts exactly and the rest with room for
live timing.

## Options

**A. Keep the feed a neuron in the path.** The scorer is an ordinary `serve` neuron whose answer names `to`. It
holds its own profiles, uses any classifier it likes, and is replaced like any program. The engine stays as it is.

**B. A filter or score on a link.** Each link carries a predicate or a weight the engine evaluates. It moves
scoring into the engine, makes the link a program, and every engine would have to implement the same language;
it goes against the closed, literal schema (SPEC 2) and the small interface (2.8).

**C. Grow the ground to do it.** Keyed places (strength per place *and* a key, here the topic, taken from the
reply) and a top-*k* select in place of the one-link draw. The engine would then keep the profiles, the trace would
show every write as a `ground` event, and evaporation would come free. It is a real change to section 4.5 and its
fixtures, and only worth it if more than one network wants the same scorer.

**D. Life histories that outlive a run.** In the second idea the differences are kept. Here they live in the
notebooks (files the agents write) and the board's memory, and both reset with the run. Keeping them is durable
run state (Appendix B; decision 0015 records the journal), not something a feed needs first.

## Recommendations

1. **A now.** The feed is a pattern, not a feature: document it (a neuron that names `to` is a feed) and keep
   the demo as its proof.
2. **Not B**, for the reasons given.
3. **C later, only on evidence**: if a second network (the factory's QA graph, the city's minds) writes the same
   scorer, open a record for keyed ground places and a top-*k* select, with fixtures.
4. **D waits for durable state**, and then asks one question: does a neuron's own experience belong to the run
   journal, or to the neuron's own file (decision 0019)?

## Not decided here

- Whether notes should also be shown to other agents (the scratchboard read back). The demo records them at the
  board and forwards nothing, to keep the comparison about the feed alone.
- A pull-only baseline. The opening post says pull-only loses the bigger picture; the demo does not measure it.
- Scale past a few dozen agents on one machine: each agent call is a process, so broadcast at 100 agents is mostly
  process start-up (`--agents 100 --mode feed` is the way to try the feed alone).
