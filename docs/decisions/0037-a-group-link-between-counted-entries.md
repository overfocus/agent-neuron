# Decision record 0037: a group link between two counted entries (2026-12-19)

**Status: decided (Kevin, 2026-12-19): every recommendation, questions 1 to 7.** Issue #102. The record is written with its build on
`feat/paired-group` (SPEC 2.11, fixtures, engine, mutants), so each answer below can be read against the
code; a different answer is a small change, named under each question.

## The need

An ecosystem simulation built on the engine models each world region as a copy of every species neuron:
`deer` with `count` 50, `grass` with `count` 50, and so on, all served by one process each (`share`,
decision 0030). Predation and grazing happen inside a region, so `deer-3` eats `grass-3` and nothing else.
SPEC 2.11 (decision 0031) lets a group link join a counted entry to *one neuron*, and refuses two counted
ends. Without a paired link the network spells out every pair by hand (50 links for each pair of species)
or routes every region through a hub that undoes the grouping, which is the work `count` exists to avoid.

Checked on main `3136542` (v0.19.0 plus 0036), 480 fixtures; main is now v0.19.1, which changes nothing here.

## The questions

### 1. What do two counted ends mean: all to all, or copy i to copy i?

- **One to one.** `deer-i -> grass-i`. N links for N copies.
- **All to all.** every `deer-i` to every `grass-j`: N times M links. A hundred-thousand copy cap would allow
  10 billion links from one line of JSON, and `load` expands everything (decision 0031 measured 1.4 GB for ten
  entries of 100,000 neurons).

**Recommend one to one.** It is what the need asks for, it is linear, and all to all already has a spelling
for the cases that want it: a hub neuron, or one neuron on each end (`w -> d` group, `d -> w` group). It is
the later item Appendix B keeps. If all to all is wanted later it needs its own word (the interface stays
small: the default is the cheap reading).

### 2. An explicit flag (`pair`) or inferred from two counted ends?

- **Inferred.** Two counted ends of one count mean pairs, and no field is added.
- **A flag** on the link (`"pair": true`, or `"group": "pair"`), which would spend a fifth link field (a link
  has four, decision 0031 spent the fourth) and say what the ends already say.

**Recommend inferred, no new field.** Two counted ends of the same count can only sensibly mean one thing
once all to all is set aside (question 1): the only reading that is linear. The link already has to say
`"group": true`, and still does (a link between two counted ends without it is refused as one counted end
without it is). The cost: if all to all is wanted later, the flag then names *that* (`"group": "all"`), and
`true` stays the cheap reading. A flag now would be spent on a reading nobody has asked to differ from.

### 3. What does a count mismatch do?

- **Refuse** (the entry of 3 and the entry of 2), naming both counts and both ids.
- **Pair as far as the shorter reaches** and leave the longer's last copies unlinked.
- **Wrap** (modulo), so 2 copies serve 6.

**Recommend refuse.** A pair that silently stops at the shorter, or wraps, is a model that is wrong without
a message, in a file whose point is that its shape is checkable. The two counts are written in one file next
to each other, so the author sees the message at once. The check message is `links[<n>]: a group link between two
counted entries pairs copy i with copy i: 'd' has 3 copies, 'e' has 2 (2.11)`. Pairing by a rule other than the
same number (neighbours on a grid, #103) is a different thing and stays later.

### 4. Does it need a new format minor?

A file that has a paired link is valid by this record and was refused by engines v0.14.0 to v0.19.1. No new
field means no field minor to raise (SPEC 2.1.1 gives each *field* a minor, `group` is 0.14).

**Recommend no new minor.** An older engine reads the file, refuses it with the old message (two counted
ends), and runs nothing: it fails closed, never reads the link as something else. A release carries it in its
contract digest (decision 0029); VERSIONS.md need not change otherwise.

### 5. Peers: do the two ends of a pair land on the same peer?

Copies are ordinary neurons after loading, and a peers file places each by entry, range or copy (decision
0032). So a pair is on one peer only if its two entries are placed so: `{"deer": "b", "grass": "b"}`, or the
same range keys on both (`"deer-0..deer-24": "b", "grass-0..grass-24": "b"`). Nothing places a pair together
for you: a pair split across peers works, as any link between neurons on two peers does, and costs a crossing.
**Recommend no engine change**: placement by range is the existing tool, and the record says so. A test
(`paired_copies_on_different_peers_reach_only_their_pair`) pins that a pair split across two peers still
reaches only its own copy.

### 6. What a reply's `to` means

`deer-3` replies `to: ["grass"]`: that names every copy of `grass` it links to (3.2, unchanged), which is the
one copy, `grass-3`. Naming `grass-4` is a neuron it has no link to and fails as any such reply does. **No
rule changes**; a fixture pins it.

### 7. A paired link from a counted entry to itself

`{"from": "d", "to": "d", "group": true}` was refused before (two counted ends). With pairing it means `d-i` to
`d-i`: each copy links to itself, a self-link refused only when no neuron on the cycle has `maxHops`, like any
other. Someone writing it may well mean the copies reach *each other*, which is all to all (later). No SPEC
sentence or fixture says which.

- **Pair it** (as built): consistent with the rule, no exception; the surprise is the author's.
- **Refuse it**: a group link whose two ends are the same counted entry is refused with a message saying all to
  all is not built. One more refusal fixture.

**Recommend refuse.** A copy linking only to itself can already be written with `maxHops` on a plain entry, and
the reading most authors would expect (copies reach each other) is the one not built; a message is better than
a silent self-loop. It can be lifted when all to all is decided.

## The rule (SPEC 2.11)

A group link whose two ends name counted entries of one count is one link for each *i*, from copy *i* of `from`
to copy *i* of `to`, in copy order. Two counted entries of different counts are refused. Everything else of
2.11 stands: the link says `"group": true`, and `entry`, `exit` and `deposit.by` name no counted entry.

## What it builds

SPEC 2.11 and the refusal list, Appendix B trimmed; `net::expand` pairs, `check` refuses a mismatch (the old
"two counted ends" refusal is gone); fixtures `count/a-group-link-between-two-counted-entries-pairs-copies`,
`a-reply-to-the-paired-entry-reaches-its-pair-only`, `a-pair-answers-back-to-its-own-copy`,
`refuses-a-pair-of-counted-entries-of-different-counts` (the earlier fixture of the two-ends refusal, renamed:
its network is a mismatch and still refused), `refuses-a-link-between-two-counted-entries-without-group`, and
`share/a-paired-group-link-on-one-shared-process`; two mutants; one peers test. No schema change (no field).

## What it deliberately does not build

- **All to all** between two counted entries (question 1): still later.
- **Grid neighbours** (#103): pairing by a rule other than the same number.
- **Adding copies to a running network** (#104): `count` is fixed when the file is read.
- Pairing across counts, or a flag, or a new format minor.

## Kevin's answers

Kevin, 2026-12-19: questions 1 to 6 as recommended (copy i to copy i; no new field; different counts
refused; no new format minor; no placement change; a reply's `to` reaches the one paired copy). Question 7:
refuse a group link from a counted entry to itself (SPEC 2.11; fixture
`count/refuses-a-paired-group-link-from-an-entry-to-itself`; one mutant).
