# agent-neuron specification, version 1.0

Status: stable. Version 1.0 since 2026-12-31 ([decision 0048](decisions/0048-version-1-0.md)). What 1.0 promises, for every version 1.N:

- **A file that is valid stays valid and means the same.** That holds for a network file and a neuron file of `"1.0"`, and of `0` or
  `"0.N"` from before it (2.1.1).
- **A program that keeps to section 3 keeps working.** Later versions may send it fields and message types it does not know, which it
  ignores, and may ask nothing new of it unless its file does.
- **A trace stays readable.** Later versions may add event types and fields, which a reader ignores if it does not know them (7).
- **An engine is held to the fixtures.** A 1.N engine passes those of 1.0, except one that a correction below changed.

A version 1.N adds: a field, a value a field may take, a kind of neuron, an event. Two other changes are allowed, each with a decision record and
named in the changelog: correcting a rule that contradicts another or that no engine could keep, and making a confined program's hold tighter where a program could get
around its `may` (2.9). Anything else is version 2.

The promise covers the normative sections, the schemas and the fixtures. It does not cover the appendices, the wire between peers ([P2P.md](P2P.md), which has
a version of its own), or an engine's commands and messages. A change is one commit to this file, the schemas and the fixtures
together. MUST, MUST NOT, SHOULD and MAY are used as in RFC 2119. Each section
is marked **normative** (rules) or **informative** (no rules). If they
disagree, the normative one wins. Reasons for the decisions are in
[decisions/](decisions/0001-spec-v0.md), not here.

Contents

0. Quick start for neuron authors (informative)
1. Terms (informative)
2. The network file (normative)
3. The neuron contract: level 0, level 1, http, human (normative)
4. Routing (normative)
5. Threshold, hops and staleness (normative)
6. Failures and event order (normative)
7. The trace (normative)
8. Conformance (normative; the format is in [CONFORMANCE.md](CONFORMANCE.md))
9. Observers (normative)
10. Budgets (normative)
11. Effects (normative)

Appendices (informative): A. Walk-through: one alert. B. Out of version 1.0.
C. The engine in this repository. D. A page for `human` neurons. E. Where each rule lives.

## 0. Quick start for neuron authors (informative)

A neuron is a program. The engine starts it, gives it JSON on stdin, and reads
JSON from stdout. You do not link a library.

**Level 0** (default, `"run": [...]`): one process per signal. Read one JSON
value, print one JSON value, or print nothing to say nothing.

```python
import json, sys
alert = json.load(sys.stdin)                 # the payload: any JSON value
if isinstance(alert, dict) and alert.get("severity") == "crit":
    print(json.dumps({"service": alert["service"]}))   # an answer
# printing nothing is "quiet": nothing is forwarded
```

Try it by hand: `echo '{"severity":"crit","service":"gateway"}' | python3 flag.py`.

A neuron whose `threshold` is more than 1 gets one value shaped
`{"payload": P, "inputs": [P1, P2, ...]}` (`inputs` in arrival order, the
input that crossed last, `payload` that same input). A gathered call (5.5)
gets the same, with `"from": [N1, N2, ...]`, who sent each input. Any other
neuron gets the bare payload:

```json
{"payload": {"d": 2}, "inputs": [{"d": 1}, {"d": 2}]}
```

**Level 1** (`"serve": [...]`): one long-lived process, JSON lines. Use it for
speed or for state kept between calls. A level 0 call costs a process start and
then, in this repository's engine, a settle of 100 ms after the process exits
(Appendix C), so a neuron called many
times a second (a game's tick, a swarm's step) belongs at level 1; level 0 suits
one-off work.

```python
import json, sys

def send(m):
    sys.stdout.write(json.dumps(m) + "\n")
    sys.stdout.flush()                       # always flush

json.loads(sys.stdin.readline())             # hello
send({"v": 1, "type": "ready", "maxInflight": 1})
for line in sys.stdin:                       # end of input = shut down
    m = json.loads(line)
    if m["type"] == "signal":
        # the payload may be any JSON value; "inputs" is present only if threshold > 1
        values = m.get("inputs", [m["payload"]])
        n = sum(v.get("n", 0) for v in values if isinstance(v, dict))
        if n:
            send({"type": "answer", "re": m["re"], "payload": {"n": n}})
        else:
            send({"type": "quiet", "re": m["re"]})
    elif m["type"] == "ping":
        send({"type": "pong", "n": m["n"]})
```

Rules you will hit:

- **Output is JSON, always.** A text answer is `print(json.dumps("some text"))`,
  with the quotes. A bare `print("some text")` is not JSON and fails the call
  (code `junk`). Input is the same: a text payload arrives as a JSON string.
- **Environment.** Your program sees only `PATH` and the variables named in the
  neuron's `env`. No `HOME`, no virtualenv variables, no API keys unless you
  list their names (`"env": ["OPENAI_API_KEY"]`). Use an absolute interpreter
  path, or name what the interpreter needs. A value comes from `.env` beside the file that declares
  your neuron when that file has the name (`OPENAI_API_KEY=...`), and from the engine's environment
  otherwise (2.4): a neuron can carry its own settings, and your program just reads its environment.
- **What your program may touch is declared, and held only when a run asks.** A neuron's `may` names
  the hosts it may connect to, the addresses it may listen on and the paths it may read and write;
  without one it is declared to touch nothing (2.4). An engine may run your program confined to that
  (2.9), and then a program that reads its own script must say so (`"read": ["."]`), and one that
  calls a named host must use the proxy it is told about in `HTTP_PROXY` and `HTTPS_PROXY`. Not every
  engine confines, and none does unless asked, so write a `may` as the truth about your program and
  do not read one as a jail.
- **Logs go to stderr.** Level 1 stdout carries protocol lines only.
- **Answer a `cancel`.** The engine keeps a cancelled call's slot until you reply for
  its `re`; send `quiet` (the reply is discarded). A neuron that never does is
  killed and restarted after `timeout` (or `silence`, 2.4).
- **Cost is not your program's business.** A neuron may carry a `cost` and a network a
  `budget`; the engine reserves, refuses and counts, and your program neither sees nor reports it
  (section 10). A call it refuses never starts.
- **Quiet is a choice.** An error (non-zero exit) forwards nothing too, but is
  recorded as a failure.
- **A neuron that does something in the world** (sends a message, writes a record) is
  declared `"effect": true`. The engine then never cuts a call that has started because
  its input went stale, and if the call crashes or times out it records `unknown`, not
  an error: nobody can tell whether it happened. Make such a program idempotent by an id
  in its payload (section 11).
- **Running a network.** `neuron-engine check <file> [--peers <json>]` validates a network file
  (schema and the findings of section 2.7, with line and column; `--peers` skips the `network` neurons it places, 2.6). `neuron-engine
  run <file> --inputs <jsonl> [--trace <out.json>]` runs it: the inputs file holds one
  JSON object per line, `{"at": ms, "source": id, "payload": ..., "replaces": key, "budget": units}`
  (`replaces` and `budget` optional), and the run prints the answers of the neurons with no
  outgoing links. Try `npm run demo:network` (the alert storm below). `neuron-engine` is the
  engine in `rust-engine/`, built with `cargo build --release --manifest-path rust-engine/Cargo.toml`
  (the binary is `rust-engine/target/release/neuron-engine`; Appendix C).
- **Running a level 1 neuron.** Put the quick-start program above in a file,
  say `flag.py`, and name it in a network file as
  `{ "id": "flag", "serve": ["python3", "flag.py"] }`; the engine starts it with the
  engine and talks to it over the pipe, so there is nothing to start by hand. A complete
  one (a threshold neuron that handles `cancel`, 29 lines) is
  `spec/examples/neurons/hypothesis_serve.py`; `spec/examples/alerts-python-serve.network.json`
  runs the alert storm with it: `npm run demo:network -- spec/examples/alerts-python-serve.network.json`.
  By hand, `printf '{"v":1,"type":"hello","neuron":"x"}\n{"type":"signal","re":1,"payload":{"n":1}}\n' | python3 flag.py`
  prints `ready` and then the answer.

## 1. Terms (informative)

- **Neuron**: an entry in a network file, with an `id` and one **kind**
  (`source`, `run`, `serve`, `http`, `human`, `network`). Kind means this and
  nothing else. An entry may instead name the neuron's own file (`neuron`, 2.10);
  the neuron then has the kind its file gives it.
- **Program**: what a `run`, `serve`, `http` or `human` neuron wraps.
- **Source**: a neuron with no program. A **producer** outside the network
  **injects** payloads into it.
- **Payload**: any JSON value. A string is a text payload, anything else a JSON
  payload.
- **Signal**: a message. Fields `id`, `trace`, `from`, `to` (neuron ids),
  `payload`, `hops`, and when set `replyTo`, `cause`, `replaces`. The engine sets
  all of them; programs never do. Ids are opaque: compare, never parse.
- **Link**: one-way `from -> to`. A neuron's outgoing links are those it is
  `from`. The **sender** of a signal is its `from`; a signal delivered to a
  neuron is an **input** there.
- **Reply**: a neuron's non-failing response to an input: an **answer** (has a
  payload) or **quiet** (none). A failure is an **error**, not a reply.
- **Forward**: the signal the engine emits along outgoing links after an answer.
- **Chain**: signals connected by `replyTo` and `cause`; `trace` is the id of its
  first signal. **Hops**: 0 on a root signal, one more than the signal an
  answer or forward follows.
- **Replaces key**: an opaque string of at most 256 bytes on a signal.
- **Work**: one input at one neuron until its reply. Work is **waiting** until
  its program starts, then **running**. Waiting is **held** (threshold) or
  **queued** (a level 1 neuron with all its slots running).
- **Call**: one run of a program, for one input or one threshold crossing.
  A neuron **acts** when its threshold is met: that starts a call.
- **Instance**: one use of a network file. Its **instance path** is the ids of
  the composed neurons around a neuron, then its id, joined by `/`.

## 2. The network file (normative)

**JSON**, here and in every other section, is the grammar of RFC 8259. An engine MUST NOT put
malformed JSON right as it reads it: `01`, `1.` and a raw tab or line break inside a string are not JSON. An object
that names one key twice is not JSON either: RFC 8259 leaves a repeated name to the reader, and readers
differ (one keeps the first, another the last), so a file or an output means one thing to every reader only
if it has none. A network or neuron file with one is refused (2.7); a program's output with one is
junk (6.1). Two spellings of one name (`"a"` and `"\u0061"`) are one name.

One UTF-8 JSON object. The schema ([spec/network.schema.json](../spec/network.schema.json))
is closed: an engine MUST reject any field it does not list, and a `version`
it does not implement. Values are literals: used exactly as written, with no
interpolation, conditions or expressions. The schema rejects `${...}` and
`{{...}}` where a literal is expected; it cannot prove a string is not an
expression, so the rule binds, not the pattern. Its `$id` is a URN
(`urn:agent-neuron:schema:network:0`) because the repository was private when
it was written; it may become a URL later.

### 2.1 Top level

| Field | Type | Default | Meaning |
|---|---|---|---|
| `$schema` | string | none | For editors; ignored. |
| `version` | `"1.N"`, `"0.N"` or `0` | required | Format version (2.1.1). |
| `name` | string, 1 to 64 | none | A name for the network (written to the trace as `demo`). |
| `description` | string | none | Prose; JSON has no comments. |
| `neurons` | array, at least 1 | required | 2.2. |
| `links` | array | `[]` | 2.5. |
| `entry`, `exit` | neuron id | none | Both or neither (schema). Needed when the file is used by `network` (2.6). |
| `budget` | units (10.1) | none | The most one trace may spend (10). |

#### 2.1.1 The format's minor version (normative)

Decisions [0029](decisions/0029-release-identity.md) and [0048](decisions/0048-version-1-0.md). `version` is a string `"1.N"` or, from before 1.0, a string `"0.N"` or the number `0`; N is a
whole number written without leading zeros. `"1.0"` has exactly the fields of `"0.17"`, the last minor before it; a version between the two (`"0.18"`) is an error. The number `0` (written `0` or `0.0`, the same JSON number)
names no minor: the file may use every field the engine knows. A string names the minor the file needs:
the file may use only the fields of the minors up to it, and an engine MUST refuse a field of a higher minor
(`retry needs version "0.11" or later; the file says "0.9"`) and a file whose version is above the highest it
reads (`this engine reads up to version "1.1"; the file says "1.2"`). A new file SHOULD say `"1.0"`, or the oldest later minor it needs; one that must also
run on an engine from before 1.0 names a minor that engine reads. The minors before 1.0 stay readable in every 1.N. Each field has the minor of the step that added it; a new field takes the next minor, in the
same commit as its text here:

| Minor | Fields | Decision |
|---|---|---|
| 0.0 | `$schema`, `version`, `name`, `description`, `entry`, `exit`, `neurons`, `links`; the kinds `source`, `run`, `serve`, `http`, `human`, `network`; `threshold`, `within`, `maxHops`, `timeout`, `env`, `cwd`; a link's `from` and `to` | 0001 |
| 0.1 | `budget`, `cost` | 0006 |
| 0.2 | `effect`, except on a `network` neuron | 0007 |
| 0.3 | `at` | 0011 |
| 0.4 | `ground` | 0012 |
| 0.5 | `may` | 0016 |
| 0.6 | the `neuron` kind and the neuron file (2.10) | 0019 |
| 0.7 | `maxInflight` | 0021 |
| 0.8 | `each` | 0022 |
| 0.9 | `effect` on a `network` neuron | 0022 |
| 0.10 | `args` | 0022 |
| 0.11 | `retry` | 0022 |
| 0.12 | a link's `label` | 0026 |
| 0.13 | `gather` | 0031 |
| 0.14 | `count`; a link's `group` | 0031 |
| 0.15 | `share`, in a neuron file | 0030 |
| 0.16 | `silence` | 0042 |
| 0.17 | `claims` | 0047 |
| 1.0 | none: the fields of 0.17 | 0048 |
| 1.1 | `network` as an object, and the helpers file (2.12) | 0049 |

A field's minor is the same in a network file and a neuron file; `effect` alone has two, by the kind of
neuron that carries it. A range raised later (a `human` timeout of
a day, a `within` or a `timeout` of a week) is not a field and has no minor of its own, and neither has a new form of a value (the port `*` of a `may`, 2.4). A composed neuron's file (2.6) states its own version.

### 2.2 A neuron

`id` (required, `^[A-Za-z][A-Za-z0-9_-]{0,63}$`, unique in the file),
`description` (string; SHOULD be set, it reaches the trace), `at` (optional), exactly one kind
field (2.3), and the options its kind allows (2.4). An entry whose kind field is `neuron` takes the kind
and the rest from the neuron's own file (2.10). Such an entry, and no other, may carry `args`: arguments
added to that file's command (2.10). It is not an option.

`at` is `[x, y, z]`, three numbers from -1000000 to 1000000 in any unit the author
picks: where a drawing of the network puts the neuron. It is a **descriptive
field**, like `description`: for people and tools, never for an engine. An engine
MUST accept it on every kind of neuron, MUST check its shape, and MUST NOT let it
change anything it does: routing, timing, events, the trace or what a program
receives ([decision 0011](decisions/0011-descriptive-fields-and-at.md)). It is not
an option and does not count against 2.8's budget of options.

### 2.3 Kinds

| Field | Value | Program | Contract |
|---|---|---|---|
| `source` | `true` | none; receives nothing | injection, 4.1 |
| `run` | command | the command | level 0, 3.1 |
| `serve` | command | the command, long-lived | level 1, 3.2 |
| `http` | `http://` or `https://` URL | an endpoint | 3.3 |
| `human` | `true` | a person | 3.4 |
| `network` | path, or an object | another network file; or, for an object, a plan that comes with each input | 2.6; 2.12 |
| `neuron` | path | what the neuron's own file names | 2.10: the neuron is the one its file describes, with that file's kind |

A command is a non-empty array of literal strings: argument 0 is the
executable (looked up on `PATH` unless it contains `/`), the rest are passed
verbatim, no shell. Relative paths inside a command are relative to the
program's working directory.

### 2.4 Options

| Option | Type | Default | On | Meaning |
|---|---|---|---|---|
| `threshold` | integer, at least 1 | none | run, serve, http, human | act when this many distinct senders have each sent an input on one trace (5.2) |
| `within` | integer ms | 10000 | with `threshold` or `gather` | longest a held input waits (with `gather`, longest a gather stays open, 5.5); applies to holds only, never to queued or running work. At most 604800000 (a week: the group may wait for the longest call; decisions [0024](decisions/0024-a-join-that-waits-on-a-person.md) and [0042](decisions/0042-work-that-takes-longer-than-an-hour.md)) |
| `maxHops` | integer, at least 0 | none | all but source | refuse inputs with more hops (5.3) |
| `timeout` | integer ms | 30000 | all but source | longest a call may run, counted from its start; for `network`, the whole composed call. At most 86400000 (a day) on `run`, `http` and `human`; at most 604800000 (a week) on `network`, and on `serve` with `silence`; at most 3600000 (an hour) on `serve` without it ([decision 0042](decisions/0042-work-that-takes-longer-than-an-hour.md)) |
| `silence` | integer ms | none: `timeout` stands for it, and a busy neuron is not pinged | serve | longest the neuron's process may leave the engine without an answer (3.2): to say `ready`, to answer a `ping`, to answer a `cancel`. With it the neuron is pinged while it works too. At most 3600000 (below) |
| `env` | array of unique names | `[]` | run, serve | environment variables passed through: names only |
| `cwd` | path | the directory of the file that declares the neuron | run, serve | working directory |
| `cost` | units (10.1) | none | all but source | what one call reserves, and what it consumes unless it says otherwise (10) |
| `claims` | `true` | none: not believed | run, serve | what the program says a call used is believed: the commit takes it, and the rest of the `cost` goes back (10.4). Needs a `cost` |
| `effect` | `true` | none | run, serve, http, human, network | a started call is never cut by staleness; its failures are `unknown` (11). On `network` it says that the file has an effect neuron, and it is required exactly then (11.5) |
| `may` | object (below) | none: nothing | run, serve, network | what the neuron's program is allowed to touch |
| `maxInflight` | integer, at least 1 | none: no limit | run, http, network | at most this many calls of the neuron at once; the rest wait in the order they arrived (below) |
| `each` | `true` | none | run, serve, http, network | the answer is a JSON array, and each item is forwarded as a signal of its own (below) |
| `retry` | `{ "times", "wait" }` | none: no retry | run, serve, http, network | a call that fails is started again with the same input, at most `times` more times (below) |
| `gather` | `true` | none | run, serve, http | what the neurons each of its answers went to send back to it is held and given to it as one call (5.5); not with a `threshold` above 1 |
| `count` | integer 1 to 100000 | none: one neuron | run, serve, http | the entry is this many neurons, `<id>-0` ... `<id>-<n-1>`, each a copy of it (2.11) |
| `share` | `true` | none: a process for each entry | serve, in a neuron's own file only | every entry that names the file is one process (2.10, 3.2) |

A program's environment is empty except `PATH` and the `env` names (a name the
engine lacks stays unset). `threshold` and `within` are not allowed on `network`.

**A neuron's own settings** ([decision 0022](decisions/0022-what-a-swarm-needs.md)). The value of an `env`
name comes first from the neuron's settings file, and from the engine's environment only when the file
lacks the name or there is no file. The settings file is `.env` in the directory of the file that
declares the neuron's program: the neuron's own file for an entry that names one (2.10), the network
file for a neuron written inline. It is lines of `NAME=value`; blank lines and lines that start with
`#` are skipped; a value wholly inside single or double quotes loses them; there is no interpolation
and no escape. A line that is anything else is an error (2.7), and the engine refuses to start; so is a
file that is there and cannot be read (no permission, a directory, a link to nothing, not UTF-8). Only
the names in `env` are passed: a name the file has and the neuron does not list reaches no program,
and a neuron that lists none never has the file read. An engine MUST NOT report a value: not in an
event, a note, the trace or a finding of `check`, which names the file, and the line or the reason, and never the
text. The file is no field of the network: nothing names it, and an engine that starts no programs
ignores it. The engine reads it, so the program needs nothing in its `may` for it.

**`may`** ([decision 0016](decisions/0016-the-self-describing-neuron.md)) is a closed object of four
members, each optional, each an array of unique literal strings:

| Member | Entries | Declares |
|---|---|---|
| `connect` | `host:port` | the outgoing connections the program may make |
| `listen` | `address:port` | the addresses the program may accept connections on |
| `read` | paths | the files or trees the program may read |
| `write` | paths | the files or trees the program may write |

- **Absent grants nothing.** A neuron with no `may`, a `may` of `{}`, a member left out and a member
  that is `[]` all declare the same for what they leave out: none of it.
- **`host:port`** is a host or address of lower-case letters, digits, dots and hyphens that starts and
  ends with a letter or digit, at most 253 characters, then `:` and a port from 1 to 65535 with no
  leading zero. There is no bracketed address in this version.
- **Any port of this computer** ([decision 0050](decisions/0050-any-port-of-this-computer.md)): when the host is `localhost` or `127.0.0.1`,
  the port may be `*`. It is any TCP port, and in `listen` also port 0, by which a program asks for a free one. With any other host `*` is an error, and
  there is no other wildcard. In `connect` it reaches whatever listens on this computer, another neuron's program included.
- **A path** is a literal that is not empty, written as the program would name it: relative to the
  neuron's working directory, or absolute.
- **On a `network` neuron** `may` declares what its inside may touch, and it MUST cover what the
  neurons of its file declare: for each member, every string a neuron of that file lists is listed
  by the `network` neuron too, compared as written (`localhost:*` does not cover `localhost:5432`). A composed neuron inside counts by its own
  `may`. `check` reports the first thing it lacks as an error (2.7). It MAY list more.
- **An engine MUST check `may`, and MAY confine a program to it** (2.9). An engine that does not
  confine, or a run that did not ask it to, MUST NOT be described as confined. `may` changes
  nothing an engine reports: no event, no note, no field of the trace.

**`maxInflight`** ([decision 0021](decisions/0021-a-limit-on-calls-at-once.md)) is the most calls of
the neuron that run at once: a fact about the program (a script that takes a lock, an endpoint with a
rate its owner knows), said by the file because a level 0 program has no `ready` to say it in. It is
the word level 1 uses for the same thing (3.2), and it means the same.

- **A call holds a place** from its start until its program is over: a `run` call until its process
  group is gone (for a call that was cut, after the kill if it comes to that), an `http` call until
  its request is over or cancelled, a `network` call until the composed neuron has replied or its call
  was cut. It is where the call's `commit` note goes (6.3).
- **A call that finds every place taken waits**, and it is **queued** as a level 1 call waiting for a
  slot is queued: it has not started. It is dropped if it goes stale (5.4, reason `replaced`, phase
  `waiting`, no `cancel` note); it reserves from the budget when it starts and not before (10.3); its
  `timeout` counts from its start, so it waits for as long as it takes; it is never `unknown` (11); and
  it keeps its trace and the run unfinished (6.2 rule 6). Nothing new is reported: no event, no note.
  A threshold call (5.2) waits as one call: its inputs have left their group.
- **Waiting calls start in the order they arrived** (6.2 rule 9 places the start).
- **The limit is the neuron's own**, one per neuron per instance: a neuron inside a composed neuron
  holds it across every call of that instance, as an inner level 1 neuron's slots are shared (2.6).
  One neuron's waiting calls never hold up another's.
- **Without it there is no limit**, and a neuron without it behaves exactly as before. It is not
  allowed on `serve` (the program says its own in `ready`), on `human` (a person's queue is the
  desk's) or on a `source`. There is no bound on how many calls may wait, or for how long (appendix B).

An engine MAY also hold calls back for a limit of its own, about the machine and not the neuron (the
Rust engine's `--at-once`, appendix C). A call then waits for both, and waiting means the same.

**`silence`** ([decision 0042](decisions/0042-work-that-takes-longer-than-an-hour.md)) tells a long call from a hung program.
Without it `timeout` is two limits in one on a `serve` neuron: how long a call may run, and how long the process may
be silent before it is taken for hung. With it `timeout` is about the call alone, and `silence` about the process, so
work may take a week and a hang be found in seconds:

```json
{ "id": "queue", "serve": ["node", "queue.mjs"], "timeout": 604800000, "silence": 30000 }
```

- **It asks one thing of the program**: to write something at least once in `silence` ms while it works, once it has
  been pinged. Answering the `ping` does it, and so does any other message, one of a `type` the engine does not
  know included (3.2). A program that cannot read its input while it works can write `{"type":"working"}` between
  two steps. One that can do neither should not have the option.
- **It says that the process is alive, not that a call is getting anywhere.** A call the program has lost while it goes
  on answering is found at `timeout`.
- **It should be longer than the program takes to start, and to answer a `cancel`.** Those have no second chance.
- **It changes nothing else.** What follows a hang is what follows any (3.2, 6.1). Without it a neuron behaves
  exactly as before.

**`each`** ([decision 0022](decisions/0022-what-a-swarm-needs.md)) is fan-out: one answer that is a list
becomes one forward per item.

- **The answer MUST be a JSON array.** An answer that is anything else (an object, a string, a number,
  `null`) is a failure of the call, code `output` (6.1). Quiet is quiet, as for any neuron.
- **One answer, one reply.** The reply (4.3) is one `answer` event with the whole array as its payload.
  What changes is the forward (4.4): the engine emits one forward per item, in the array's order, each
  with that item as its payload. An empty array forwards nothing.
- **The items of one answer are one emission** for staleness (5.4): none makes another stale.
- **Nothing waits for the items** unless the neuron has `gather` (5.5), which is the join: what the
  items' targets send back comes to it as one call. Otherwise the items of one answer are not told apart
  from any other forwards of the neuron. A threshold counts
  senders (5.2), so the items of one answer do not add up at a threshold neuron. Inside a composed
  neuron the first reply of `exit` is still the reply (2.6 step 2), whatever item it came from.
- **Without it** a neuron behaves exactly as before, and an answer that is an array is one forward with
  the array as its payload. It is not allowed on `human` (a person answers one thing) or on a `source`
  (a producer that wants several signals injects several).

**`retry`** ([decision 0022](decisions/0022-what-a-swarm-needs.md)) starts a failed call again:
`"retry": { "times": 2, "wait": 1000 }`. `times` is an integer of at least 1, the most attempts after the
first; `wait` is the ms before each of them, from 0 to 3600000, and 0 when left out.

- **What is retried** is a failure of 6.1, with any code except `budget`, `plan` and `start`: the pool of a trace
  never grows (10.3), and a neuron that failed to start stays failed (3.2). A drop is no failure: a call that
  was cut, and an input that `maxHops` refused, are not retried.
- **Each failed attempt is reported as the `error` it was** (6.1), and a `retry` note follows it at once
  (6.3), naming the attempt to come. After `wait` ms the engine starts the call again with the same input
  (a threshold call with the same inputs, 5.2). The outcome of the last attempt is the call's: an answer or
  quiet is the reply (4.3) and is forwarded as any other, and a failure with no attempt left is followed by
  no note.
- **Each attempt is a call.** It starts as any call starts (5.1: it takes a place under `maxInflight`, or a
  level 1 slot, and waits for one behind the calls already waiting), reserves its cost when it starts and
  commits it when it ends (10.3, 10.4), and has its own `timeout`. An attempt the pool cannot cover is
  refused, code `budget`, and that ends the call.
- **Between attempts the call is waiting work**, as a queued call is: it is dropped if it goes stale (5.4,
  reason `replaced`, phase `waiting`, no `cancel` note), it holds no place and has reserved nothing, and it
  keeps its trace and the run unfinished (6.2 rule 6).
- **A call that went stale is not retried.** That is a failed attempt of an effect neuron's call that was
  marked stale (11.2); any other stale call was cut and reported no failure.
- **On an `effect` neuron `retry` covers `unknown` too** (11.3): a failed attempt is reported as the
  `unknown` it was and started again. Writing `retry` there is the author's statement that the program is
  idempotent by an id in its payload (11.4); the engine does not check it.
- **Inside a composed neuron** a failed attempt that is followed by another is not an inner failure
  (2.6 step 3); a failure of the last attempt is. On a `network` neuron `retry` starts the whole composed
  call again, as a new call of the instance.
- **It is the neuron's own** (2.10): the entry that names a neuron's file may lower `times`, never raise
  it, and never states `wait`.
- **Without it** nothing is retried, and a neuron without it behaves exactly as before. It is not allowed on
  `human` or on a `source`. The wait is the same before every attempt, and it does not depend on the failure
  (appendix B).

### 2.5 Links

`{ "from": id, "to": id }`, optionally with `"label": string` and `"group": true`
(2.11), and nothing else. Both ids MUST exist; the same pair MUST NOT appear twice; a link into a
`source` is an error. `a -> b` does not imply `b -> a`. A `label` of at least
one character is what a drawing writes on the arrow
([decision 0026](decisions/0026-what-crosses-a-link.md)). It is descriptive
like `at` and `description` (2.8): no engine acts on it, it is not a route an
engine dials or checks, and nothing an engine reports changes but the link's
own entry in the trace (7.1). Strength is not a link field (see appendix B).

### 2.6 Composed neurons and sealing

`"network": "diagnosis.network.json"` (relative to the declaring file) makes
that whole network one neuron. The named file MUST have `entry` and `exit`,
MUST NOT contain a `source`, and `exit` MUST NOT have outgoing links.

A composed path's identity is its absolute **lexical** path: `.` and `..` are
normalized without resolving symlinks. Equal lexical paths name one loaded file;
a symlink spelling and its direct path remain distinct, and each declaring
path's normalized directory is the base for its nested composed paths and its
neurons' default working directories. A cycle of composed files is an error
(2.7): it cannot plant a finite forest of instances.

**One shared inner network per instance.** The inner network is started when
the engine starts and is shared by every call to that instance: its level 1
processes, their `maxInflight` slots and their state are shared; level 0
programs still run once per call, and an inner neuron's `maxInflight` option (2.4)
counts the calls of every call to the instance together. Two `network` entries are two instances even
if they name one file; instances share nothing.

Per call:

1. The input is delivered to `entry` as a new root signal: new inner trace
   (so threshold groups never mix calls), hops 0, the same payload, `from` the
   composed neuron's id (a name that exists only inside; a reply to it is
   recorded inside and is not an input to anything), and the outer input's
   replaces key.
2. The first reply of `exit`, an answer or quiet, is the composed neuron's reply, with the
   `replaces` it carries: a string sets the key of the forward (4.4), `null` clears it, absent
   inherits the outer input's key.
   Remaining inner work for the call is cancelled without reports, except an effect
   call that has started, which runs to its own end (11.5).
3. If the inner network has nothing running, queued or held for the call and
   `exit` has not replied, the composed neuron is quiet; if an inner neuron
   failed meanwhile, it is an error, code `inner`, or an `unknown` with that code
   when an effect inside had started (11.5). An error at `exit` is not step 2's
   reply: the exit neuron's own retry rules apply, and when no attempt or other
   inner work remains the failure settles the composed call under this step at once.
4. Calls are isolated: staleness inside an instance is scoped to one call, so
   one call can never cut another. A call is cut only when its outer work goes
   stale or times out; then all its inner work is cancelled, recursively. Staleness
   does not cut a call in which an effect has started (11.5).
5. `maxHops` and `timeout` apply at the outer boundary. Hops inside start at 0
   and do not add to the outer chain.
6. The composed neuron's `cost` and the inner file's `budget` bound what the inside may spend (10.5).
7. A composed neuron states `effect` exactly when its file contains an effect neuron (11.5).

**Sealing** (MUST): inner ids, signals, traces and error text never appear in
anything reported about the outer network; from outside, a signal goes in and
a reply comes out, and an inner failure is only the composed neuron's own
error or `unknown`. What an operator may read of the inside is the inspection stream below, which is
not any of those.

Sealing is between neurons, not against whoever holds the file. A composed network run from a
local file is sealed from the other neurons of the outer network and from the outer trace; the
person or program that holds the file and runs the engine can read it, run it, and inspect the inside.
A boundary that must hold against the holder of the inside (one run by another party, say) is not a
composed neuron: it is an `http` neuron (3.3) to that party's own engine, which keeps its inside and
its accounting (10.5) to itself.

**The inspection stream** (an operator's tool, MAY): an engine MAY let whoever runs it ask for the events
of the inside of one or more composed neurons as they happen, keyed by instance path (5.1: `r0`,
`diag/mid`). The reference engine's form is `run --inspect <instance path>` (given once for each path) with
`--inspect-stream <path>`, a file or a pipe written as `--stream` is (9.1: one JSON object per line, gzip when
the name ends in `.gz`, buffered, failing open), and the two are given together.

- **What it carries.** Each event of the network of a named instance and of every instance nested in it,
  exactly as the engine builds it for that network (7.2: the same fields as a trace event, with the ids and
  `t` of the run's one clock), each with one more field, `"instance"`: the instance path of the network the
  event belongs to. The `exit`'s first reply is the composed neuron's own reply (step 2), reported in the outer
  trace, and is not an inner event.
- **What it does not change.** It is not in the trace or the live stream (9.1), a tally (9.2), an observer's
  view or a printed answer, and adds nothing to a trace; no neuron sees it. Nothing a run does, and nothing
  else it writes, differs because it is on. An engine asked for none does no work for it.
- **Refusals.** A path that names no composed neuron instance of the network is refused before the run
  starts; so is a composed neuron the placement puts on a peer (P2P.md), whose inside is run, and so only
  inspectable, there. One of the two flags without the other is a usage error.

A run given a peers file (P2P.md) does not read the file of a `network` neuron the placement puts on a graph peer,
and does not fold it (2.7): the file is the peer's, and the neuron's declared `may` and `effect` stand for it.

### 2.7 `check` (normative)

An engine MUST offer a check that does not run the network. It MUST report,
with file, line and column where it can, and exit non-zero on any error:
schema violations; duplicate ids; a link naming an unknown id (SHOULD suggest
the nearest id); a duplicated link; a link into a source; a `network` file that
is missing, invalid, lacks `entry`/`exit`, has a source or an `exit` with
outgoing links (errors; except that a check given no peers file MAY report a missing file as a
warning, since it cannot know whether the neuron is placed on a peer, whose file is then the peer's, and a check
given one does not read the file of a `network` neuron the placement puts on a graph peer, 2.6); a cycle of composed files (2.6), reported at the `network`
key that closes it (error); a cycle in which no neuron has `maxHops` (error); a `budget`
or `cost` amount that is not a whole number from 0 to 2^53 - 1, a `cost` naming a unit the
file's `budget` lacks, an empty `budget` or `cost`, or a non-source neuron with no `cost` in a file that
has a `budget` (10.1) (errors); a `claims` that is not `true`, one on a neuron that is not a `run` or `serve` neuron, one without a `cost`, or one in a
neuron's own file (2.4) (errors); a `network` neuron that does not state `effect` and whose file contains a neuron with `effect`, or one that states it and whose file contains none (11.5) (errors); a `cost` above the file's ceiling in some unit (the neuron can never run),
or a `network` neuron whose file has neurons costing a unit its `cost` does not name (those calls are always
refused, 10.5) (warnings); an executable that cannot be found (warning); a `network` neuron whose `may` does not cover what the
neurons of its file declare (2.4) (error); for an entry that names a neuron's file (2.10): a file that is
missing or invalid, an option on the wrong side (one that is the network's in the file, or one that is the
neuron's own on the entry), and a `timeout`, `silence`, `env`, `may` or `maxInflight` on the entry that is wider than the file's (errors);
a `silence` that is not an integer from 1 to 3600000, or one on a neuron that is not a `serve` neuron, in a network file or in a neuron's own file (2.4) (errors);
a `maxInflight` that is not an integer of at least 1, or one on a `serve`, `human` or `source` neuron, in a network
file or in a neuron's own file (2.4) (errors); an `each` that is not `true`, or one on a `human` or `source` neuron, in a network
file or in a neuron's own file (2.4) (errors); a `retry` that is not an object of `times` (an integer of at least 1) and, optionally, `wait` (an
integer from 0 to 3600000), or one on a `human` or `source` neuron, in a network file or in a neuron's own file (2.4); on an entry that names a
neuron's file, a `retry` with a `wait`, with more `times` than the file's, or over a file that has no `retry` (2.10) (errors); a `gather`
that is not `true`, one on a `human`, `source` or `network` neuron, one with a `threshold` above 1, or one in a neuron's own
file (2.4, 2.10) (errors); a `count` that is not an integer from 1 to 100000, one on a `source`, `human` or `network`
neuron, or one in a neuron's own file (2.4, 2.10); a link to or from a counted entry without `"group": true`, a `group`
that is not `true`, a group link with no counted end, one between two counted entries of different counts or from a counted entry to itself (2.11), a copy id that is not an id (over 64 characters), an id
that is also a copy's, a composed file's `entry` or `exit` or the ground's `deposit.by` naming a counted entry, and
counted entries declaring more than 100000 neurons in one file (2.11) (errors); each refusal of `count` or `group` is
said once: a refused one still marks its entry counted, or its link a group link, to the rules after it; a settings file of a neuron that lists `env` names that cannot be read, or with a line that is not
`NAME=value` (2.4) (error, naming the file, and the line or the reason, never the text); `args` on an entry whose file is an `http` or `human` neuron (error; on a neuron written
inline `args` is an unknown field, and a string of it that is not a literal is a schema violation, 2); `share` that is not `true`, one in a neuron's file that is not a `serve` neuron, one in a file that names a minor below 0.15, one on an entry or on a neuron written inline (2.10) (errors); entries of one shared process (2.10) that differ in `timeout`, `env` or `may`, and a counted entry on a shared file whose command has `{i}` (2.10, 2.11) (errors: one for each entry that differs from the first entry that names the file, each naming that first entry and itself). Where they run is the peers file's: entries placed on one place are one process there, one process for each place (2.10).

### 2.8 Field budget (informative)

10 top-level fields (`budget` is the ninth, `ground` the tenth — [decision
0012](decisions/0012-the-ground.md)); per neuron `id`, `description`, `at`, one kind field, at most 15
options; 4 per link (`label` is the third, [decision
0026](decisions/0026-what-crosses-a-link.md), `group` the fourth, [decision 0031](decisions/0031-large-swarms.md)). The kinds are seven: `neuron` is the seventh, admitted by
[decision 0019](decisions/0019-the-neuron-file.md) and costing no option. `args` (2.10,
[decision 0022](decisions/0022-what-a-swarm-needs.md)) is a field of the entry that names a neuron's file, not an
option: it counts against none of the nine. A new field must answer one question: does it say how
neurons connect, or how one decides? Deciders are programs. A second, closed
class of field is descriptive (for people and tools, acted on by no engine):
`description`, `at` and a link's `label` are the only three, and another needs its own decision record
([decision 0011](decisions/0011-descriptive-fields-and-at.md)). `CONTRIBUTING.md` holds
the rule. Version 0.1 added `budget` (the ninth top-level field), `cost` (the seventh option) and `effect` (the
eighth): a limit on spend is the engine's to enforce, not a program's to declare for itself, the same class
as `timeout` and `maxHops` ([decision 0006](decisions/0006-budgets.md)); whether staleness may cut a call,
and what a failure of it means, is likewise the engine's to apply, not something a program can do for itself
([decision 0007](decisions/0007-effects-and-the-live-stream.md)). `may` is the ninth, admitted when the budget was
reopened for it: what a program may touch is a limit of the same class, since a program cannot be trusted to
confine itself ([decision 0016](decisions/0016-the-self-describing-neuron.md)). `maxInflight` is the tenth
([decision 0021](decisions/0021-a-limit-on-calls-at-once.md)): how many calls of a program run at once is the
engine's to hold, since the calls of a level 0 program do not know of each other, and it is a word the
protocol already had (3.2). `each` is the eleventh, the budget extended for it by
[decision 0022](decisions/0022-what-a-swarm-needs.md): whether one answer goes on as one signal or as one
per item is how the neuron connects, and it reads the answer's shape (an array or not), never what is in it.
`retry` is the twelfth, by the same decision: whether a failed call is started again is the engine's to apply,
as `timeout` is, and it reads that the call failed, never what it said. `gather` is the thirteenth
([decision 0031](decisions/0031-large-swarms.md)): whether what comes back from one answer's targets reaches the
neuron as one call or as many is how the neuron connects, and it reads what each return answers, never what
is in it. `count` is the fourteenth and a link's `group` the fourth link field, by the same decision: how
many alike neurons an entry stands for, and that a link joins each of them, say how neurons connect; no
engine reads anything a copy says to make them. `share` is the fifteenth, by [decision
0030](decisions/0030-many-calls-few-connections.md): that the entries naming one `serve` file are one process
is how a program is run, which is the engine's to hold (as `maxInflight` is), and it reads nothing of what a
call carries. It is written in the neuron's file, where the program's other own facts are, and an entry never
carries it. `silence` is the sixteenth, by [decision 0042](decisions/0042-work-that-takes-longer-than-an-hour.md):
how long a process may say nothing before it is taken for hung is the engine's to apply, as `timeout` is, since a hung
program cannot report that it hangs. `claims` is the seventeenth, by [decision 0047](decisions/0047-limits-that-hold.md): whom the
books believe is a rule of the books, and the program it is about must not be the one to set it.

### 2.9 Confinement (normative)

An engine MAY offer to **confine** a run: to start every `run` and `serve` program of the network
tree so that it can touch what its neuron's `may` names (2.4), a fixed baseline, and nothing else.
The reasons are in [decision 0018](decisions/0018-confining-a-program-to-its-may.md) and, for Linux,
[decision 0047](decisions/0047-limits-that-hold.md). An engine
that offers it MUST follow this section. How a run asks is the engine's business (the Rust
engine's is `run --confine <file>`); a run that does not ask is not confined, and whether
confinement should be the default is not decided in this version.

**It fails closed.** A confined run MUST be refused, before any process starts, when the engine
cannot hold some program to its `may`: on a platform where it has no mechanism, for a `may` entry
its mechanism cannot enforce, or for a program it would start somewhere it cannot confine. An
engine MUST NOT run part of a network confined and the rest not. A program that cannot be found when the run
starts fails as it does unconfined (6.1), and MUST NOT be started later, held to nothing, if it has appeared since.

**Programs on another machine.** An engine that has some programs run by another (the Rust engine's `run --peers`)
MUST have them confined there, or refuse the run. Before any process starts it MUST ask each engine it will use whether it
confines what it runs, and whether it can hold each program meant for it to its `may`; a no, or no answer, refuses the
run. It MUST NOT send a call or a start to an engine that, when asked again on that connection, no longer says that it
confines. The answer is that engine's word, as its outcomes are. Paths are read on the machine where the program runs.

**The baseline.** Whatever its `may` says, a confined program has:

- what the platform itself requires for a process to start;
- its own stdin, stdout and stderr;
- the right to start processes, and to signal the processes it started and no others;
- the metadata of any path (that it exists, its size and dates), never its contents;
- the trees the operator names as holding the machine's interpreters and tools. These are given to
  the engine outside the network file: they differ from one machine to the next;
- the platform's TLS configuration and trust roots;
- the machine's own table of names (`/etc/hosts`), without which `localhost` is not found;
- its working directory as a directory and no deeper: it can learn where it is, it MAY see the names
  beside it (a mechanism that cannot show them without showing what is below does not), and it cannot
  read one of them or look inside a directory below.

A process a confined program starts is confined as it is. Nothing else is in the baseline: not
the files of the working directory, not a temporary directory, not a home directory. A neuron with
no `may` has the baseline alone.

**Paths.** A `read` or `write` entry is resolved against the neuron's working directory when
relative. It grants the file it names, or, if it names a directory, the whole tree below it. It is
resolved through symbolic links once, when the run starts (or when a machine that runs programs for others first sees it), and a link put there
later does not move it; an entry whose last part does not exist
yet is granted as written under its resolved parent, so a program may create the file it declares; an engine
whose mechanism can grant only what is there refuses the run, as above.
`write` does not include `read`: a neuron that does both declares both.

**Connections.** A confined program can open a connection only to a `host:port` its `connect`
lists, and accept connections only on an `address:port` its `listen` lists. For a `listen` on `localhost` or
`127.0.0.1`, an engine whose mechanism cannot tell this computer's own address from its others MAY hold the port alone. It MUST then say
so, outside the trace, before it starts such a program: a server the program opens on every address can be reached from other machines
([decision 0050](decisions/0050-any-port-of-this-computer.md)). An engine that can tell them apart MUST hold both, and MAY put a listener that names no address on
`127.0.0.1` instead of refusing it. A `connect` to any port of this computer, or to a port that another neuron's program listens on, lets a program
talk to that program: what must stay apart below is what a `may` grants, not what a server answers. An engine MAY hold a
named host through a proxy it runs for that neuron: the program can then reach that proxy and no
other address, the proxy opens a way out only to what the neuron lists, and the program is told
where it is in `HTTP_PROXY` and `HTTPS_PROXY` (and their lower-case forms). The proxy URL carries a
fresh, unpredictable per-neuron credential. The proxy MUST authenticate it before opening an
upstream connection, MUST NOT forward it to the upstream host, and MUST NOT add it to traces or
refusal messages. Learning another proxy's address, or having a direct loopback grant for its port,
does not grant its credential or its named hosts. A program that does not use the proxy then reaches
no named host, and that conforms: the rule is that nothing unlisted is reached, not that everything
listed is reachable by every program. One neuron MUST NOT be able to use what another neuron's `may`
grants.

**Nothing is reported.** A confined program that tries what it may not is refused by the platform
as it would be by any permission, and what follows is the program's own outcome (an `exit` error,
say, 6.1). Confinement adds no event, note or field to the trace (2.4), and a confined run of a
program that stays inside its `may` reports what an unconfined run does.

**Conformance does not reach it.** Fixtures start no process (8.1), so no fixture pins this
section; an engine that confines tests it on real processes, for each platform it claims.

### 2.10 A neuron in a file of its own (normative)

An entry may name the neuron's own file instead of writing the neuron inline:
`{ "id": "notify", "neuron": "kit/notify.neuron.json" }`, the path relative to the declaring file. The
reasons are in [decision 0019](decisions/0019-the-neuron-file.md).

**It is not a boundary.** The engine reads the file, applies the entry on top, and the neuron is from
then on the one neuron it would be written inline: no sealing, no trace of its own, no instance. A run
MUST report exactly what a run of the same network with that neuron written inline reports, the trace
header included: the neuron appears with the kind its file gives it, and nothing reported says it was
named by a file.

**The neuron file** is one UTF-8 JSON object with a closed schema of its own
([spec/neuron.schema.json](../spec/neuron.schema.json)): `version` (`"1.N"`, `0`, or `"0.N"` with N at least 6, the
minor the neuron file arrived at: 2.1.1), `description`, exactly one of
`run`, `serve`, `http` and `human`, and the options that are the neuron's own (below). It has no `id`,
and it is never a `source`, a `network` or another `neuron`: a neuron whose inside is other neurons is
named by `network` (2.6). A command's relative paths and the neuron's `cwd` are relative to **the neuron
file's directory**; its working directory defaults to that directory, and the paths of its `may` are read
from there (2.9).

**What is the neuron's, and what is the network's.** A fact that holds wherever the program runs is the
neuron's and is written in its file. A fact that holds only in this network is the network's and is
written on the entry.

| | In the neuron file | On the entry that names it |
|---|---|---|
| the kind and its command or URL; `cwd`; `effect`; `each`; `share` (a `serve` file only) | yes | never |
| `may`, `env`, `timeout`, `silence` (a `serve` file only), `maxInflight`, `retry` | yes | to narrow only |
| `description` | yes | yes; the entry's is the neuron's when both have one |
| `id`, `at`, `threshold`, `within`, `gather`, `count`, `maxHops`, `cost`, `claims` | never | yes |
| `args` | never | yes, where the file is a `run` or `serve` neuron: added to its command |

Each option is allowed only where it is on an inline neuron of the file's kind (2.4). An option on the
wrong side is an error (2.7).

**Narrowing.** The entry may restate six of the neuron's options, each only to ask for less:
`timeout` at most the file's (its default of 30000 when the file sets none); `silence`, on a `serve` neuron, at most the file's
(a file that states none has not said that its program answers while it works, so the entry may not state it); `env` a subset of the
file's names; `may`, on a `run` or `serve` neuron, for each member a subset of the file's entries,
compared as written; `maxInflight`, on a `run` or `http` neuron, at most the file's (a file that
states none has no limit, so any value on the entry asks for less); `retry`, on a `run`, `serve` or `http`
neuron, as `{ "times": n }` with `n` at most the file's `times` (a file that states none retries nothing, so
there is nothing to lower, and the entry may not state it; the `wait` is always the file's). An option the entry leaves out stands as the file wrote it; one the entry states
replaces the file's. An entry that asks for more is an error (2.7), and the engine refuses to start.
The file and the entry are each checked by their own rules before one is laid over the other: an option the entry
states does not excuse a value the file gets wrong, and a `retry` on the entry needs its `times`.

**`args`.** The entry may add arguments to the neuron's command:
`{ "id": "create", "neuron": "create.neuron.json", "args": ["--apply"] }`. `args` is a non-empty array of
literal strings (2), and the neuron's command is the file's command with them appended in order, after
the file's own arguments, each passed verbatim (2.3). It can add and never remove or replace: the
command is the neuron's, and what this network adds to it is the network's. It is allowed only where the
file is a `run` or `serve` neuron; on an entry whose file is an `http` or `human` neuron, and on any
neuron written inline, it is an error (2.7), and the engine refuses to start. It is a field of the entry,
not an option (2.8), and it changes no rule an engine applies, only the command it starts: the run
reports what a run with the neuron written inline, with the longer command, reports. A value known only
when the run starts remains an `env` name ([decision 0022](decisions/0022-what-a-swarm-needs.md)).

The fold of 2.4 reads the neuron as narrowed: a composed neuron's `may` covers what its neurons may
touch after their own entries have narrowed them. A `network` neuron's own `may` is not narrowed by the
file that uses it: the fold forbids going below its inside.

**`share`.** A `serve` neuron's file may say `"share": true` (format minor 0.15; [decision
0030](decisions/0030-many-calls-few-connections.md)). Every entry of one network that names that file (the
same path once resolved), and every copy of a counted entry that does (2.11), is then **one process**,
not one for each entry: one start, one `hello` and `ready`, one `ping`, one restart and one stderr. (One for
each place: entries the peers file puts on different peers, or some on a peer and some here, are one process
at each place, which carries only that place's entries, with its own `maxInflight`, restart and crash;
decision 0032; the `hello`, and the notes about the process (`restart`, `term`, `kill`), name the first entry at that place.) Each
entry is still a neuron of its own in everything else: its calls, `threshold`, `cost`, `gather`, `at`, its
events and its place in the trace. What the program is told changes in two ways (3.2):

- Each `signal` line carries `"as"`, the id of the entry the call is for (a copy's own id), and, where the
  entry has `args`, `"args"`, the entry's `args` as written (with `{i}` replaced for a copy). The entry's
  `args` are **not** added to the command: the one command is the file's own. The program keeps its
  state for each `as`.
- `maxInflight` in the program's `ready` counts the calls of all the entries together: a `serve` neuron
  has no `maxInflight` of its own (2.4), its limit is only what its `ready` says, so a shared process has
  one limit for all its entries. What ends the
  process (a crash, a hang, an unanswered `ping`, an over-long line) fails every open call of every
  entry, each as its own `error` event with the usual code (3.2, 6.1). The `hello`'s `neuron` is the id of
  the first of the entries, and the notes about the process itself (`restart`, `term`, `kill`, `junk`)
  name that entry too.

Entries sharing a process must **agree** on what shapes it: `timeout` (the start, the call and the ping
all use it), `silence`, `env` (as a set) and `may` (the confinement of the one process), each as the entries have it
once laid over the file's (2.7: `check` refuses the one that differs). Where they run does not have to
agree: the entries placed on one peer are one process on it, those placed here one process here (decision
0032). A counted entry's copies agree
by being copies, and its file's command has no `{i}`, which would make them many. `share` is
allowed only in a `serve` neuron's own file: on an entry, on a neuron written inline, or in a file of
another kind it is an error (2.7). The entries of one *instance* of a network share a process; two
instances of one composed file (2.6) share nothing. A file without `share` is run once for each entry, as
before.

A neuron written inline remains valid, and means what it meant.

### 2.11 Many alike neurons: `count` and `group` (normative)

[Decision 0031](decisions/0031-large-swarms.md). An entry with `"count": n` (a `run`, `serve` or `http`
neuron, written inline or naming a neuron's file) is *n* neurons, `<id>-0` to `<id>-<n-1>`, in that order
where the entry stands among the neurons. The counted entries of one file declare at most 100000 neurons
together. Each copy is the entry, with every `{i}` in its command (the neuron file's own and an entry's
`args`, 2.10) or its URL replaced by the copy's number; there is no escape for a literal `{i}`. Nothing
else of the entry changes: each copy has the entry's `cwd`, `env`, `timeout`, `maxInflight`, `cost` and
`retry`, its own, as two neurons written alike would.

A link whose `from` or `to` names a counted entry MUST say `"group": true`, and is one link per copy, in
copy order, where it stands among the links: `{"from": "w", "to": "d", "group": true}` is `w -> d-0`,
`w -> d-1`, and on. One end of a group link names a counted entry, and the other names one neuron, or
a counted entry of the same count: then the link is *paired*, one link for each number *i*, from copy *i*
of `from` to copy *i* of `to`, in copy order (`{"from": "deer", "to": "grass", "group": true}` with both
counted 3 is `deer-0 -> grass-0`, `deer-1 -> grass-1`, `deer-2 -> grass-2`: no copy is linked to a copy
of another number). A paired link needs no field beyond `group`: two counted ends of one count mean no
other thing, and two counted ends of different counts are refused, never paired as far as the shorter
reaches. A group link from a counted entry to itself is refused: paired, it would link each copy to itself
alone, and copies that reach each other are not built (decision 0037). Each end is still one entry, so a link back from `to` to `from` is its own paired link, and
the copies of two entries that name one shared file (2.10) are paired the same way. A paired link
joins copies and nothing else: a copy has no link to a copy of another number, so a reply's `to` (3.2) naming
the other entry reaches the one copy of it the neuron links to. Where the copies run is the
peers file's, as for any copy (decision 0032): a pair may be on two peers, and the link crosses as any
link does. A copy's id is not written anywhere in the file (a link, a composed file's `entry` or `exit`, the
ground's `deposit.by`): the file names the entry, and none of those three may name a counted entry,
since each names one neuron. Outside the file a copy is named by its id: a reply's `to`, and a peers
file that places one copy. A reply's `to` may also name the entry: that is every copy of it the neuron
links to (3.2).

From there on the copies are ordinary neurons: in routing (a reply's `to` may name one copy, 4.3), in
events, the trace, observers and `describe`, which gives each copy and the entry it came from (`copyOf`).
`check` judges the entry once, as written, and says a problem of it once, with the count.


### 2.12 A team made during a run (normative)

[Decision 0049](decisions/0049-a-team-made-during-a-run.md). Something other than the engine, such as an agent that leads, may decide during a run which
neurons a piece of work needs and in what order. It writes a **plan**, a network file made of helpers you approved, and a **team** runs it. A team is a `network` neuron whose
value is an object in place of a path:

```json
{ "id": "team", "network": { "helpers": "helpers.json", "most": 5 }, "cost": { "cents": 200 }, "timeout": 600000 }
```

| Member | Value | Meaning |
|---|---|---|
| `helpers` | path, relative to the declaring file | the approved list; required |
| `most` | integer 1 to 1000 | the most neurons a plan may have; required |

**The helpers file** is a closed object of `version` (required, `0` or at least `"1.1"`), `helpers` (required, at least one), `description` and `$schema`. `helpers` maps a name, an
id (2.2), to a closed object:

```json
{ "version": "1.1", "helpers": { "search": { "neuron": "search.neuron.json", "cost": { "cents": 20 }, "claims": true } } }
```

- `neuron` names the helper's own file (2.10), relative to the helpers file; required. A helper is a `run`, `http` or `human` neuron. A `serve` neuron, and a team, is not.
- `cost` and `claims` are as in 2.4 and 10.4. With a `cost` on the team, every helper has one, in units the team's names (10.1).
- The team owes the list what a composed neuron owes its file: its `may` covers every helper's, and it states `effect` exactly when a helper has it (2.7, 11.5).

An engine MUST read the list and every file it names before the run starts, and MUST NOT read them again during it. `check` reports what is wrong with them as errors.

**The input** of a team is a JSON object of exactly `network`, the plan, and `input`, any value. A text that holds the JSON of such an object is the same input: a person's yes is a text (3.4), so a
`human` neuron can stand right before a team and approve its plan ([decision 0051](decisions/0051-reaching-people.md)). **A plan** is a network file used as a composed one (2.6): it has `entry` and `exit`, no `source` and no
loop without `maxHops`. It may say only `neurons`, `links`, `entry`, `exit`, `version`, `name`, `description` and `$schema`; `version` may be left out. A neuron of a plan may say only:

- `id`, required, and `helper`, required: a name on the list. Two neurons may be the same helper.
- `threshold`, `within`, `gather` and `maxHops`, where 2.4 allows them on the helper's kind; `description` and `at`.

So a plan arranges helpers. It cannot name a program or a file, or say a cost, a budget, a `may` or a timeout.

**A plan that breaks a rule** is refused: the call fails with code `plan` (6.1) and a message that names the rule. The engine judges the whole plan first, so nothing was reserved, no approval was used up (Appendix F) and nothing started. The
message is short and plain, whatever the plan holds. It is an
`error` also on an effect neuron, and is not retried: the same plan would be refused again.

**A plan that is accepted** runs as the inside of a composed neuron does (2.6, steps 1 to 7, and its sealing), with these differences:

- The call has an instance of its own, so calls of one team share nothing. `entry` receives `input`.
- The budget of the inside is the team's `cost` (10.5).
- A helper keeps what its file says. Its `maxInflight` counts its calls in every call of the team together.
- The instance path of a helper (5.1) is the team's and the helper's name on the list (`team/search`), whatever `id` the plan gave it. A desk shows this path, so a plan cannot
  rename who is asked. `--inspect team` shows the inside of every call, by the plan's ids.
- A confined run (2.9) holds each helper to its own `may`, worked out before the run starts.
- A peers file (P2P.md) that places a team or one of its helpers on a peer is refused.

## 3. The neuron contract (normative)

### 3.1 Level 0: `run`

One process per call, in its own process group. The engine writes one JSON value
to stdin and closes it, ignoring write errors (a program need not read stdin).

- **Input:** the bare payload; but if `threshold` is greater than 1,
  `{"payload": P, "inputs": [P1, ...]}` as in section 0, and for a gathered
  call (5.5) that value with `"from"`.
- **Output:** exit 0 and stdout empty or whitespace: quiet. Exit 0 and stdout
  one JSON value (whitespace around allowed): an answer. A level 0 program has
  no envelope: the answer goes to all outgoing links with the inherited key.
  With `each` (2.4) the value MUST be a JSON array, and each item goes on as a forward of its own (4.4).
- **What it used:** a neuron with `claims` (2.4) has its **file descriptor 3** open for writing. The program MAY write
  one JSON object there of at most 4096 bytes, units to whole numbers: `echo '{"cents":127}' >&3`. The engine reads along while the program
  runs and judges what it said when it has ended, whatever its exit code (10.4). More than 4096 bytes is no claim and does no other harm. What a process that the program left behind writes later is not read. Without `claims` the engine opens nothing there.
- **Failures:** see 6.1 (non-zero exit, killed by signal, not JSON, over 1 MiB).
- **Cancel:** SIGTERM to the process group; SIGKILL to it 2 seconds later if
  anything remains. Later output is discarded.
- **Stderr** is logs: never interpreted, never traced except as part of an
  error message (the first 500 characters, trimmed).

### 3.2 Level 1: `serve`

One process per neuron (per instance), started when the engine starts. It is
**ready** when its process has said `ready`; a neuron of any other kind is ready at once.

**Readiness folds outward** ([decision 0017](decisions/0017-the-cut-a-link-carries-and-readiness.md)).
A network is ready when every neuron it contains is ready, a composed neuron (2.6) when its inside
is. A `serve` neuron that does not reach `ready` within its `silence` (2.4; its `timeout` without one) has failed to start, and so
has every network that contains it, outward to the network the engine was asked to run: the engine
refuses to start. Nothing is delivered to a network that is not ready. Only what a network contains
is folded: an `http` neuron names another party's endpoint, and is ready whatever that party is
doing. After the start nothing folds: a neuron whose later restarts fail is failed (below), and the
network around it keeps running.

**Framing.** UTF-8, one JSON object per line ended by `\n` (`\r\n` tolerated
on read), at most 1 MiB, blank lines ignored, every object has a string
`type`. Stdout carries protocol lines only; stderr is logs. Flush every line.

**Messages.** Engine to neuron:

| `type` | Fields | Meaning |
|---|---|---|
| `hello` | `v` (1), `neuron` (the neuron's id in its file) | first line |
| `signal` | `re`, `payload`, `inputs` only if threshold > 1 or the call is gathered (5.5), and then `from` too for a gathered call; `as`, and `args` if the entry has them, only for a shared neuron (2.10) | an input; value shapes as 3.1 |
| `cancel` | `re` | advisory; the neuron SHOULD stop, and MUST reply for `re` (any reply, such as `quiet`) to free its slot |
| `ping` | `n` | only when nothing is running, or at any time to a neuron with a `silence` |
| (stdin closed) | | shut down |

Neuron to engine:

| `type` | Fields | Meaning |
|---|---|---|
| `ready` | `v` (1), `maxInflight` optional integer at least 1, default 1 | MUST be the first line |
| `answer` | `re`, `payload`; optional `replaces` (string, or `null` to clear), optional `to` (array of ids), optional `itemsTo` (with `each`: an array of `to`s or `null`, one per item), optional `used` (what the call used, 10.4) | an answer |
| `quiet` | `re`; optional `used` | quiet |
| `error` | `re`, `message`; optional `used`; without `re`, the process itself failed | failure |
| `pong` | `n` | reply to `ping` |

Unknown fields are ignored; a neuron's message of an unknown `type` is ignored.

**Versioning.** `v` is the protocol's major version; `ready.v` MUST equal
`hello.v`. A change an old peer would misread bumps it; an optional field or a
new message type does not.

**A shared process** (2.10). The entries of a `serve` neuron's file that says `share` are one process, so
there is one `hello`, one `ready` and one `maxInflight`, which counts the calls of every entry. Each
`signal` says which entry it is for in `as`, and the entry's `args` in `args`; the program keeps a state
for each `as`. A reply is routed by `re` as always, and its `to` names links of the entry the call was
for. What ends the process fails every open call of every entry sharing it (the first entry's id is in
the `hello`). Junk (below) with exactly one call running counts the whole process's calls, so it can fail
the call of one entry while the note names the first.

**`re`** is a counter the engine keeps per process (1, 2, ...), not the signal
id: ids never reach programs. At most `maxInflight` calls are running at once;
the rest are queued in order. Replies may come in any order. A reply for an
`re` that is cancelled, finished or unknown is discarded.

**Cancel** is sent for stale work (never for a started effect call, 11.2) and timeouts. A cancelled `re` keeps its slot
until the neuron replies for it or `silence` ms (2.4; `timeout` ms without one) have passed since the first cancel of it, whatever the cancel was for; then the
process is treated as hung (6.1). So a neuron that stops cancelled work still replies
for it (the reply is discarded, `quiet` is enough); one that drops it silently
is killed and restarted when the time is up.

**`timeout`** is per call, from the moment the `signal` line is written. Ping
is sent only when nothing is running; no `pong` within `timeout` is a hang.

**`silence`** (2.4). A neuron with one is held to it in place of `timeout` for everything but its calls: its `ready`,
the reply to a `cancel`, and a `ping`. It is pinged whether or not it is running anything; no ping is sent while one is
unanswered. While a ping is unanswered, **every message the process writes** (a JSON object with a string `type`, an
unknown `type` included; never junk) starts the wait for its `pong` again: a ping may stand behind lines the program has not
read yet, and a process that writes is not hung. The process has hung when `silence` ms have passed since the ping,
and since the last message after it, with no `pong`.

**Reply `to`.** A set of neuron ids, each an outgoing link of the neuron, or
the id of a counted entry (2.11), which names every copy of it that is an
outgoing link of the neuron; the forward lists them in link declaration order
whatever the order given, each once.
`to: []` forwards nothing but the answer is still reported. On a neuron with `each` (2.4) the `payload`
MUST be a JSON array (else the call fails, code `output`, 6.1), and the reply's `to` and `replaces`
hold for the forward of every item. With the network's
`ground` (4.5), an omitted `to` is the draw: one outgoing link by weight.

**Reply `itemsTo`** ([decision 0034](decisions/0034-where-each-item-goes.md)). On a neuron with `each`, an
answer may route each item on its own: `itemsTo` is an array as long as the `payload` array, and its entry
*i* is item *i*'s `to` (an array of ids, read as `to` is) or `null`, which gives the item the reply's `to`,
or with none every outgoing link (or the draw of 4.5). The reply's `replaces` holds for every item.

A reply's `replaces`
longer than 256 bytes, or a `to` (or an `itemsTo` entry) that names a non-linked neuron (or a counted
entry no copy of which is linked), an `itemsTo` on a neuron without `each`, one that is not an array, whose
length is not the payload's or that has an entry neither an array nor `null`, or an
`answer` without `payload`, is an error (6.1, code `protocol`).

**Shutdown.** The engine closes stdin; after 2 s it sends SIGTERM to the
process group, after 2 s more SIGKILL. Running work is cancelled silently.

**Restart.** If the process exits, closes stdout, sends `error` without `re`, or
hangs, every running call fails (code `crash`) and what remains of the process
group is killed. Before each restart the engine waits `min(100 * 2^f, 5000)` ms,
where `f` is the number of consecutive failed starts, the one that just ended included (so the delay after the first is 200 ms,
and 100 ms follows only a start that did not fail). A start **fails** if it does not reach
`ready`, if the process ends less than 1000 ms after `ready`, or if it is killed as hung (a `ping`
or a `cancel` unanswered); a `pong`, or a life of 1000 ms or more that does not end in a hang, clears `f` (so a neuron that dies
right after `ready` does not restart at full speed for ever). When `f` reaches 5 the neuron
is **failed**: every input to it is an error (code `start`) until the engine restarts; a
call queued when that happens is failed the same way. The interval between pings is the
engine's; a conformance fixture sets it (8.1).

**Over-long line.** A stdout line over 1 MiB fails the call with `output` if exactly one call
is running, else every running call fails with `crash`; the process group is killed and the
neuron restarted either way.

**Junk.** A stdout line that is not a JSON object with a string `type` is junk:
the engine reports a note (7.2) with the line number (from 1, per process) and
the first 2000 characters. "Running" counts every call that holds a slot, a
cancelled one included; a cancelled call is never failed. If exactly one call is running at that neuron it
fails (code `junk`); otherwise only the note is made. Junk never fails the neuron.

**A complete transcript** (`>` engine to neuron, `<` neuron to engine; a
neuron with `maxInflight` 2 and threshold 1):

```
> {"v":1,"type":"hello","neuron":"judge"}
< {"v":1,"type":"ready","maxInflight":2}
> {"type":"signal","re":1,"payload":{"n":1}}
> {"type":"signal","re":2,"payload":"plain text"}
< {"type":"answer","re":2,"payload":{"n":5},"replaces":null,"to":["next"]}
> {"type":"cancel","re":1}                       (re 1 went stale)
< {"type":"answer","re":1,"payload":{"n":9}}     (discarded: re 1 is cancelled)
> {"type":"ping","n":1}
< {"type":"pong","n":1}
> {"type":"signal","re":3,"payload":{"n":2}}
< {"type":"error","re":3,"message":"model unavailable"}
(engine closes stdin)
```

### 3.3 `http`

`POST` the stdin value (3.1) as `application/json`. A 2xx response with a JSON
body is an answer; a 204 or empty 2xx body is quiet; any other status, a
connection failure or a non-JSON body is an error (code `http`). Redirects are
not followed. Cancel aborts the request. There is no authentication in
version 0.

### 3.4 `human` (thin)

The engine shows the input to a person and takes a typed reply: empty is quiet,
anything else is a text payload. Cancel and `timeout` stop the wait. The
interface is the engine's business; the reference engine's is a page (Appendix D).

## 4. Routing (normative)

### 4.1 Injection

The engine MUST let a producer inject a payload into a source, with an optional
replaces key (at most 256 bytes; longer is refused to the producer). It creates
a root signal: new id, `trace` its own id, `hops` 0, `from` the source, `to`
the source's outgoing links in declaration order, `replaces` as given. It may also lower the
trace's budget (10.2). Only the
producer knows what makes one input stale, so the key is its job; nothing else
reads a payload to compute one.

**A live producer** ([decision 0020](decisions/0020-one-loop-fed-from-outside.md)). A producer need
not know its injections in advance. An engine MAY take injections while a run is under way; each is
then injected at the instant the engine takes it, and the rules above are unchanged. While such a
producer may still inject, an injection is still to come, so the run is not over (6.2 rule 6); it
is over when the producer has said it is done and nothing is left. An injection the engine refuses
(an unknown source, a key over 256 bytes, a budget it may not carry) is refused to that producer
and to nothing else: the run goes on. A moment counted from the start of the run (the `at` of a
file of inputs, section 0) belongs to injections known in advance, and a live one carries none.

### 4.2 Delivery

A signal is delivered to each neuron in `to`, in order; each delivery is
independent work.

### 4.3 Reply

When work for input *s* at neuron *N* ends in a reply, the engine emits a reply
signal: `from` *N*, `to` `[s.from]`, `replyTo` `s.id`, `trace` `s.trace`, `hops`
`s.hops + 1`; reported as an `answer` or `quiet` event. It goes to the sender: it
is reported (and available to the producer if the sender is a source) and is
never an input to the sender's program. For a threshold call, *s* is the input
that crossed.

### 4.4 Forward

Right after an answer that is not stale, the engine emits one forward: `from`
*N*, `payload` the answer's, `cause` the answer's id, `trace` the answer's,
`hops` answer hops + 1, `to` *N*'s outgoing links in declaration order (or the
subset the reply names; a network that declares `ground` and a reply that names
no `to` route by the draw of 4.5 instead), `replaces` the reply's value (string sets, `null`
clears) or else *s*'s key, inherited. Quiet, an error, a refused input, stale
work and a neuron with no outgoing links forward nothing. Forwarding along
links is the only way a neuron reaches another neuron.

**With `each`** (2.4) the engine emits, in place of the one forward, one forward per item of the answer, in
the array's order: each as above, with its own id and that item as its `payload`, and the same `cause`,
`trace`, `hops`, `to` (or the item's own, `itemsTo` of 3.2) and `replaces`. Each is a signal like any forward: it is delivered (4.2), its calls
reserve from the trace's pool (10.2), and `maxHops` (5.3) and staleness (5.4) apply to it. An empty array
forwards nothing, and, like a `to` of `[]`, makes nothing stale. With the draw of 4.5 each item draws its
own link. The trace is not finished (7.2) while an item is still to be forwarded.

Each neuron on a path adds **two hops** (reply, then forward). A neuron at depth
`d` (the first neuron after the source is depth 1) receives hops `2(d-1)`; `maxHops` is a limit on that
count, not on neurons deep: a limit of 4 lets a chain reach its third neuron.

A run's result is not a return value: read the answers of neurons with no
outgoing links from the trace. An engine MAY also write them out when the run ends, with each
trace's failures and drops, as one object read off the trace and adding nothing to it (Appendix C,
[decision 0022](decisions/0022-what-a-swarm-needs.md)).

### 4.5 The ground (normative)

A network file MAY declare `ground` ([decision 0012](decisions/0012-the-ground.md)): the link layer's strength — a
value kept per *place* (a place is a string: a deposit writes the place its
payload names, whether or not a neuron has that id, and the draw reads the
places that are the ids of the replying neuron's link targets), a rule that
deposits on places, and, when chosen, one-link routing for a reply that names
no `to`. Without the
field this section does not apply and every out-link counts 1. `ground` is
`{deposit, evaporate, select, base, power, seed}`, every field optional. A
composed network's inner file MUST NOT declare one; the scope question waits.

- **State.** A place's entry is `(v, at)`: the value and the instant of its last
  write. A place never written starts absent: an effective value of 0 at every
  instant. An entry's effective value at `t` is `v·exp(-evaporate·(t − at)/1000)`;
  a read never changes the entry. The state lives for the run, unless the run
  is given a carried ground (4.5.1).
- **Deposit.** With `deposit` declared, the engine checks every reply's payload
  for the fields `deposit.on` (a string) and `deposit.add` (a finite number).
  Both present, and `deposit.by` absent or the replying neuron: one write —
  entry present: `v := v·exp(-evaporate·(t − at)/1000) + add`; entry absent:
  `v := add`; `at := t`. A negative `add` lowers a place (a trail marked dead).
  If the aged sum is not finite, the write deposits nothing and emits no event.
  `evaporate` is a per-second rate; 0 when absent. Every write is one `ground`
  event (7.2), emitted immediately after its answer's event; a payload missing
  either field deposits nothing, and a reply deposits at most one place. The
  replies checked are the outer network's: a reply inside a composed neuron
  deposits nothing (the inside is sealed, 2.6), and the composed neuron's own
  answer outside is checked like any other.
- **Selection.** With `select` true, a reply that names no `to` forwards along
  exactly one of *N*'s outgoing links, in declaration order, chosen by weight
  `max(0, base + effectiveValue(to))^power`; `base` 1, `power` 1, `seed` 0 as the
  defaults. A total weight of 0 forwards nothing, reported like a `to` of `[]`
  (4.4). A reply that names a `to` never draws, nor does an injection (4.1).
  The replies drawn for are the outer network's: a reply inside a composed
  neuron forwards as if no `ground` were declared (2.6).
- **The generator is pinned.** The engine keeps one 32-bit state, started at
  `seed`, drawn exactly once per omitted-`to` reply — whatever the outcome,
  however few the links (for a neuron with `each`, 2.4: once per item, in the
  array's order, and not at all for an empty array). The word, with 32-bit wrap add and multiply and
  zero-fill right shifts:

      s := s + 0x6D2B79F5
      t := s
      t := (t xor (t >> 15)) × (1 | t)
      t := ((t + ((t xor (t >> 7)) × (61 | t))) xor t)
      u := (t xor (t >> 14)) (unsigned) / 2^32

  The pick is the first link, in declaration order, whose cumulative weight is
  greater than `u·total`; if rounding leaves none, the last link.

### 4.5.1 A carried ground (normative)

A run MAY start with a carried ground: places and their entries written by earlier runs, given to the engine
before the plant as the lines of a journal (decision 0035; a fixture: its `journal`, CONFORMANCE 2). Without
one this section does not apply.

- **Lines.** The carried ground is a list of lines, each a JSON object with a kind `k`. The first line, and
  only the first, is the house `{"k":"house","v":1,"id":S,"net":N,"evaporate":E}`: the format version, the
  journal's id, the `name` of the network the ground was written for and the `evaporate` it was written under.
  A `{"k":"run","start":W}` line (W an integer) marks a run's start in wall-clock ms since the epoch. A
  `{"k":"ground","place":P,"v":V,"at":W}` line records a write of 4.5: the place, the value stored and the
  write's wall instant (W an integer, ms since the epoch). Members a line does not use are ignored. A place's
  carried entry is the last `ground` line that names it.
- **Entries.** The run has a start instant, wall-clock ms since the epoch (a fixture's is 0). A carried entry
  is `(v, at)` with `at` on this run's clock: the line's `at` minus the start, so an instant before the run
  started is negative, and 4.5's ageing, `v·exp(-evaporate·(t − at)/1000)`, spans the gap between the runs.
  An `at` after the start is read as 0: an entry never grows younger. Carried entries are the state of 4.5 at
  the start of the run: a write ages and adds to them, a read and the draw read them, exactly as entries
  this run wrote.
- **Before anything.** The entries are in place before the first event. A carried ground emits no event and
  leaves the generator alone: the seed stays a function of the network file.
- **Refusal.** The engine refuses to start (CONFORMANCE 4.3) when it is given a carried ground and the
  network declares no `ground`, or has no `name`; when the first line is not a house (an empty list included),
  or a house comes later; when the house's `v` is not one the engine knows (1), its `net` is not the network's
  `name`, or its `evaporate` is not the ground's (a house with no numeric `evaporate` agrees with no ground,
  not even one whose `evaporate` is 0); or when a line is not an object of a kind the engine knows (`house`,
  `run`, `ground`) or a member its kind needs is missing or not of that type: the house needs `v` (an
  integer), `id` (a string), `net` (a string) and `evaporate` (a number); `run` needs `start` (an integer);
  `ground` needs `place` (a string), `v` (a number) and `at` (an integer).
- **The trace says it.** A run that carried at least one place writes their number in its trace
  header (`carried`, TRACE.md), so a draw that read a carried place can be explained from the trace alone.

### 4.5.2 The journal (normative for an engine that offers one)

An engine MAY keep the lines of a carried ground in a file between runs, a journal (decision 0035; this
engine: `--journal`, Appendix C). A fixture touches no file: its `journal` hands the lines in and its
`expectJournal` is what the run appends (CONFORMANCE 2). A journal is a file of the lines 4.5.1 defines, one JSON
object a line, each ended by a newline. An engine that offers one keeps these rules:

- **What it needs.** The network declares a `ground` and has a `name`, or the engine refuses to start
  (CONFORMANCE 4.3), as 4.5.1 says of a carried ground.
- **A new journal.** A file that does not exist or is empty is a new journal: the engine writes its house line,
  `id` a random string chosen then, and carries nothing. A journal is never overwritten by a network it
  does not agree with (4.5.1's refusals).
- **Load.** The engine reads the whole file, carries it as 4.5.1 says, and rewrites it whole, as the house,
  the last `ground` line of each place in the order those lines stood, and nothing else, by writing a new
  file and renaming it over the old one, so a failure leaves the old file. Blank lines are skipped, and a last line that
  lacks its newline and is not JSON is a write a dying engine did not finish: it is ignored. A file left with no
  line after that (empty, blank lines, a torn fragment) is a new journal. Any other line that is not as 4.5.1
  says refuses the load.
- **A run.** At the run's time zero (`t` = 0, 7.2) the engine appends a `run` line whose `start` is the wall-clock instant of
  that time zero, before any `ground` line of the run. A carried entry is counted from that same instant
  (4.5.1's "start"), so what the file holds ages for the whole time it was not running. A carried entry dated after that
  instant reads as 0 there.
- **Write-through.** Each write of 4.5 appends one `ground` line: the place, the value stored (the aged old
  value plus the amount) and the write's wall instant, the run's `start` plus the write's `t`. The line is one
  `write` to the file as the write happens; the engine does not wait for the disk (no `fsync`), so a journal
  survives the process and not the power. A write that fails is said once on stderr and the run goes on: the
  journal is beside the run, never in its way.
- **One writer.** The engine holds an exclusive lock on the file while it runs, and refuses to start on a
  file another engine holds. A journal's `id` is the origin of every line in it; an engine writes only
  its own.
- **Reading it.** A program MAY read the file while the run is up: a place's last `ground` line, aged to now
  by 4.5's formula with the house's `evaporate`, `v·exp(-evaporate·(now − at)/1000)`, is that place's
  effective value.

## 5. Threshold, hops and staleness (normative)

### 5.1 Order at a delivery

For input *s* at *N*: the hops check (5.3); then, if *N* has `gather` and *s*
is a return (5.5), hold it in its gather; else, if `threshold` is more than 1,
hold *s* (5.2); then, when the program may start, run it (queued first at
level 1 if all slots are running, or, on a neuron with `maxInflight` (2.4), if
all its places are taken). Threshold 1 or none: no hold.

### 5.2 Threshold

Inputs are grouped by (neuron, trace); traces never combine. A sender counts
once: its newer input on the trace replaces its older held one (a drop,
reason `replaced`, phase `waiting`). When *k* distinct senders have an input
held, the neuron acts: the inputs leave the group and one call starts with all
of them in arrival order. The call answers the input that crossed (4.3); the
others get no reply and no drop, even if the call is cut or fails. A later
input on that trace starts a new group. Each held input has its own `within`
timer, started when held; at the end it is dropped as `expired` (no phase: 7.2). Consumed inputs never expire. Held inputs do not
count as running.

**An input left over** (informative). A group is not a round. Where three neurons vote and `threshold` is 2, the
third vote comes after the call has started and is held in a new group. If a loop asks the same voters again on
the same trace within `within`, the first new vote crosses with the old one: the call is built from two rounds,
and the two new votes still to come can make a second call. Two ways to keep rounds apart:

- **`gather`** (5.5), if the voters can answer the neuron that asked them. Each asking has its own gather, so two
  rounds never mix, and a vote that comes after its gather closed is dropped as `late`. The cost is time: a
  gather waits for every vote, or for `within`, not for the first two.
- **A round number in the payload**, which each voter copies into its vote. The neuron with the threshold
  compares the numbers in `inputs` and answers nothing when they differ. That call has used up a vote of the
  new round, so the round may end without a verdict, and the neuron that asked must be ready to ask again.

A shorter `within` makes the mix less likely and does not rule it out. A key (5.4) does not help by itself: it makes
the older votes of the same voter stale, and the mix is between two voters.

### 5.3 maxHops

An input with `hops` above the neuron's `maxHops` is reported as a signal, never
run, and dropped with reason `hops` (no phase).

### 5.4 Staleness

Work is keyed by (sender, key) when its input has a key. Emitting a signal
with key *K* from sender *S* makes every older signal of the same (*S*, *K*)
**stale** at that moment, and its unfinished work:

- waiting (held or queued): dropped, reason `replaced`, phase `waiting`;
- running: cancelled, reason `replaced`, phase `running`, reported when it goes
  stale (the kill follows, 3.1, 3.2);
- an answer arriving for stale work is discarded and nothing is forwarded.
  A cancelled call is never an error.

Finished work is unaffected, and so is what it forwarded: staleness does not
travel down a chain. Each hop replaces on its own sender's key. A call whose
outcome is already reported (a timeout's `error`, 6.1) is finished here too,
while its program is still being stopped: one call has one outcome, and its
input going stale writes no `drop` and no second `cancel`.

**The forwards of one `each` answer are one emission** (2.4, 4.4). None of them is older than another:
the first makes the older signals of its (*S*, *K*) stale, as above, and the others make stale nothing of
their own answer. A later answer of the same sender on the same key makes every one of them stale at its
first forward, and its own items replace them together.

**A key reaches every outgoing link of its sender** ([decision 0017](decisions/0017-the-cut-a-link-carries-and-readiness.md)).
The older signal may have gone where the newer one does not: a level 1 reply may name some of its
links (3.2), and the ground forwards along one (4.5). The older work is stale all the same. So a
signal with a key is delivered to the neurons in its `to`, and every other neuron its sender has an
outgoing link to receives a **cut**: the sender and the key, and nothing else. A neuron treats a cut
as the arrival of a newer input of that (sender, key) with no input in it: its older work for the
pair is made stale by the rules above, and nothing is held, queued or run. A cut for a pair it has
no work for does nothing. A cut is not a signal and not an event: the `drop` it causes is the record
(6.2 rule 2 places it), and it is delivered at the instant its signal is emitted.

An engine that holds the work of every neuron in one place applies this by holding it, and sends
nothing. Where the sender and a target are held apart, the cut is what crosses between them. If it
cannot be delivered, the work there is not made stale: it ends as it would have, and its answer is
forwarded. That is the one case in which this section is best effort, and it is never an error.

**Any replaced input cuts a running threshold call.** The call is stale when any
input it was built from is stale, not only the one that crossed. One drop is
reported, for the crossing input (which may itself not have been replaced),
phase `running`. The other inputs report nothing.

**An effect call is not cut** (11.2): staleness marks it, and only its forward is suppressed. A waiting
effect call (held or queued) has not started and is dropped as above. A call of a composed effect neuron is
cut as any composed call is until an effect inside it has started, and is not cut after (11.5).

**A call between two attempts** (`retry`, 2.4) is waiting work: it is dropped as a queued call is, reason
`replaced`, phase `waiting`, and no further attempt starts.

A 5.2 same-sender regroup replaces a *held* input only. It never cuts a running
call by itself; only (sender, key) staleness does.

### 5.5 Gather

[Decision 0031](decisions/0031-large-swarms.md). A neuron *N* with `gather`
collects what comes back from each of its answers. The forwards of one answer
of *N* are one **emission** (5.4); each delivery of them that becomes work at
a target is a **target call**. An input *r* at *N* is a **return** of the
emission when *r* is a forward of an answer to one of the emission's forwards
(its `cause` is that answer, and the answer's `replyTo` is the forward).

- A return is held in its emission's **gather**. Any other input of *N* (from
  a source, from a neuron its forward did not reach, or a reply's own
  forward further down) is delivered as usual: a gather never holds it.
- The gather **closes** when every target call has ended (answered, quiet,
  failed, dropped or cut), once what those calls forwarded has been
  delivered; or at `within` after the emission, whichever comes first. A
  delivery dropped before it became work (`hops`, 5.3) is not waited for.
- When it closes, what it holds is one call of *N*, as a threshold crossing
  is (5.2): its inputs in arrival order, the last one the crossing input,
  which the call answers; its value is `{"payload", "inputs", "from"}`
  (3.1). With nothing held, nothing starts.
- A return that arrives after its gather closed is dropped, reason `late`,
  phase `waiting`. Nothing a target sends back is lost without an event.
- Each emission has its own gather, also two on one trace. Held returns go
  stale as held inputs do (5.4), and a stale one is not in the call; but the
  returns of one gather never make each other stale, even from one sender
  with one key (the items of an `each` answer sent to one neuron).
- `gather` is the network's (2.10): it sits on an entry that names a neuron's
  file, never in the file.
- A gather holds no slot and reserves nothing (10); its held returns are
  waiting work and keep their trace unfinished.

**Hearing of a failure** (informative; [decision 0041](decisions/0041-how-the-calls-ended.md)). A call that
fails forwards nothing (6.1), so *N* is not told of it. To hear of it, link an **echo** beside the work, a
neuron that answers with its input (`"run": ["cat"]`), each with a link back to *N*:

    N (gather) -> work -> N
               -> echo -> N

The gather closes when both calls have ended. A gathered call whose `from` has the echo and not the work says
that the work sent nothing back, and the echo's payload says for which input. It does not say why: a failure and
a quiet look alike, and so does work that is still running if the gather closed at `within`, so give `within`
more time than the work can take, its waits included.

## 6. Failures and event order (normative)

### 6.1 Failures

A failure fails one call: an `error` event for the signal the call answers (for
a threshold call, the crossing input), nothing forwarded, nothing else
affected. Failures of stale work are not errors.

| Condition | `code` | `message` starts | Effect beyond the error |
|---|---|---|---|
| level 0 exit not 0, or killed by a signal | `exit` | `exit N: ` or `signal S: `, then stderr | |
| output over 1 MiB (level 0), line over 1 MiB (level 1) | `output` | `output too large` | process group killed |
| level 0 stdout not empty and not one JSON value | `junk` | `not JSON` | |
| an answer of a neuron with `each` that is not a JSON array (2.4), whatever the neuron's kind | `output` | `not an array` | no answer is reported |
| level 1 junk line while exactly one call runs | `junk` | `junk on stdout` | note |
| http: non-2xx, connection failure, non-JSON body | `http` | `http` | |
| level 1 reply with bad shape, bad `to`, bad `replaces`, key over 256 bytes, no `payload`, or `ready.v` differing from `hello.v` | `protocol` | `protocol:` and the cause | reply unused |
| call longer than `timeout` | `timeout` | `timed out after N ms` | cancelled; note |
| level 1 process exit, hang, or `error` without `re` | `crash` | `process failed` | every running call fails; restart (3.2) |
| input to a failed neuron | `start` | `neuron failed to start` | |
| a call whose `cost` the pool cannot cover in every unit (10.3) | `budget` | `budget: needs N U, M left` | nothing reserved; the call never starts |
| a team's input that is not a plan it may run (2.12) | `plan` | the rule it breaks | nothing reserved; nothing starts |
| composed neuron with no reply after an inner failure | `inner` | `no answer: an inner neuron failed` | |
| level 1 `error` with `re` | `neuron` | the neuron's message | |

`S` in `signal S: ` is the signal's name (`SIGKILL`, `SIGUSR1`), never its number. A space follows the colon here and in
`exit N: `, also when stderr is empty. In the budget message `U` is the first unit, in the order `cost` lists them, that the
pool cannot cover, `N` the amount the cost asks of it and `M` what the pool has left of it.

**Effect calls.** For a neuron with `effect` (11), every failure above except codes `budget`, `plan`, `start` and
`neuron` is not an `error` but an `unknown` event with the same fields and the same `code` (11.3): the
call started, and nobody can tell whether the effect happened. `budget`, `plan` and `start` mean the call never
started, `neuron` is the neuron saying itself that it failed; they stay errors. For a composed neuron with
`effect` the same holds from the moment an effect inside the call has started; before it, its failures are
errors (11.5).

**Retried calls.** For a neuron with `retry` (2.4), each failed attempt is reported as above, and a failure
followed by a `retry` note (6.3) is not the call's outcome: another attempt follows. A reader that counts
failed calls counts those that no such note follows.

### 6.2 Event order

An engine MUST report events in this order, so that two engines produce the same
list.

1. Work due at the same instant is processed in the order it was scheduled ([CONFORMANCE.md](CONFORMANCE.md) 4.1 says what
   that means for injections and for calls started by one event). A call's timeout and a held input's
   `within` expiry are scheduled like any other wake-up and have no place of their own at an instant: a timeout
   scheduled before another call's reply or before an expiry goes before it, one scheduled after goes after.
   A timeout is scheduled when its call starts; rule 7 is the one exception to this ordering.
2. A signal's event is reported first, then, at the same `t`, **immediately
   after it**: (a) the drops of the work that signal made stale, in the order
   that work was created; (b) for each target in `to` order, its delivery
   effects (a `hops` drop, or a held replacement drop).
3. A reply is reported before its forward. The forwards of an `each` answer (4.4) follow it in the array's
   order, each with everything rule 2 puts after a signal before the next one is reported.
4. A running drop is reported when the work goes stale; a `note` for the
   cancel follows it, and the later `term` and `kill` notes at their own times.
5. A call that ends exactly when its input goes stale counts as stale.
6. A **run is over** when nothing is running or queued, no input is held, no injection is still to come, no observer injection is pending, and no
   cancelled work is left behind: a cancelled level 0 program's process group must be gone
   (after the kill, if it ignored SIGTERM) and a cancelled level 1 call's slot must be free
   (the neuron replied for it, or was treated as hung). The same holds for a process group the engine terminated
   after a crash, hang, over-long line or failed start: a kill grace already under way keeps the run open until the group is gone,
   and its `kill` note is recorded. The trace records those kills.
   Held inputs keep their `within` timers, so an engine that waits for the end
   reports their `expired` drops. A pending restart delay or idle ping is not work: it does not keep the run
   open, and the engine stops the process silently when the run ends (no `restart` note). A call that waits for
   the process is work (it is queued), so it keeps the run open through the delay, and the restart is made for it. A restart
   that falls due when all that keeps the run open is the kill grace of a process group terminated after a crash, hang,
   over-long line or failed start is not made, and has no note; while a cancelled call is left behind it is made. A fixture runs the virtual clock until nothing
   is due. A real engine's "wait until idle" MAY stop earlier, ignoring held
   inputs; then their drops are not reported.
7. A call's outcome due at the same instant as its `timeout` is processed first: a call
   times out only if it is strictly longer than `timeout`. (A level 0 program's reply, a
   level 1 reply, an `http` response, a person's answer: whatever ends the call at that instant.) A composed
   neuron's call is the exception: what ends it happens inside, and rule 1 decides. Its timeout is scheduled as the call
   starts, before anything the call itself starts inside, so the reply of `exit` to this call, due at that instant, comes
   after the timeout and is too late. What the shared inside (2.6) had scheduled before the call began, such as the end of
   a process, goes before it. A timeout has no other privilege: against anything else due at that instant, rule 1 decides.
8. A trace's `finished` event (7.2) is reported right after the last event its last unfinished
   work caused: the reply and its forward and their delivery effects, or the `error`, the `unknown`, or the `drop`.
   When the drops of rule 2(a) leave a trace with no unfinished work, its `finished` comes after the last of them and the
   notes of their cuts, and before the deliveries of 2(b). A cancelled call (stale or timed out) whose program is not
   gone or whose slot is not free (rule 6), or a stale effect call that still runs (11.2), is unfinished work: its trace
   finishes when that is over. (A composed call is over as it is cancelled, 7.2.)
   A process note that belongs to that instant and follows its cause (the `kill` after the `error` of
   an over-long output) comes after `finished`.
9. A call that waits for a place under `maxInflight` (2.4) starts **at the end of the step in which a place
   of its neuron came free**. A step is one piece of work due (rule 1: one wake-up, or one thing a process
   did) and everything it causes at that instant. So the start comes after every event of that step (the
   outcome that freed the place, its forward and the delivery effects, `finished`, the notes) and before
   any other work due at that instant. A place is given back only at the end of the step in which its call
   ended, never inside it: an input delivered to the neuron later in that step waits too, behind the calls
   already waiting. At the end of the step the call that has waited longest, among those whose neuron has
   a free place, starts (the waiting calls of every neuron are in one order, the order they arrived); then
   the next, one at a time, until none can. A call that ends as it starts (refused for its budget, 10.3)
   gives its place to the next within the same end of step. What a call causes when it starts (its
   `reserve` note, its wake-ups) is scheduled then, as for any call.
10. The wait of a `retry` (2.4) is a wake-up scheduled when the failed attempt is reported, due `wait` ms
    later (rule 1). With a `wait` of 0 it is due at that same instant, after the work already scheduled for
    it. When it is due the attempt starts, or waits for a place as rule 9 says.

### 6.3 Process notes

A `note` (7.2) records a fact about a process. An engine MUST write these, and conformance
fixtures with `notes` compare them. Order at one instant: the event that reports what
happened to the call (the `drop` of a cut, the `error` or `unknown` of a timeout or a crash, ...) first,
then the `retry` note if another attempt follows, then the notes of what the engine does to the process, in the order `cancel`, `term`, `kill`.
The notes of a budget (10) are written only when the network has a `budget`:

- `reserve`: when a call with a `cost` starts (10.3), with `units`: the cost. Before anything else
  the call causes. A call that is refused writes none.
- `commit`: when the call's program is over (10.4), with `units`, `ms` and `basis`. Just before the
  event that reports the outcome (`answer`, `quiet`, `error`, `unknown`); a cut call has no such event, so its
  `commit` comes after its `cancel`, `term` and `kill` notes, when the program is gone. A timeout's
  `error` (or `unknown`) comes at the timeout and the `commit` when the program is over.

- `cancel`: when the engine cancels a call that has started (stale, timeout), after the drop or
  error. A call that is only queued (for a slot, or for a place under `maxInflight`), or a held input,
  has not started: it is dropped without a `cancel` note.
- `term`: when the engine sends SIGTERM to a process group that still has a live member (a
  cancelled level 0 call; a level 1 process that crashed, hung, or wrote a line over 1 MiB).
  Nothing is written for a group that is already empty. A group's members are the process and whatever it
  left running in the group: a program that exits on SIGTERM but leaves a child that ignores it still has a
  live member.
- `kill`: when the engine sends SIGKILL to a group that still has a live member: 2000 ms
  after `term` if anything remained (so also when the process itself ended on SIGTERM and left a member), or at once for level 0 output over 1 MiB (the `error`
  first, then the note). Each group has its own 2000 ms and its own note, also when a level 1 neuron restarts and
  crashes again within them.
- `retry`: when the engine arranges another attempt of a failed call (2.4), right after the `error` or
  `unknown` of the failed attempt and before the notes of what the engine does to the process. With
  `trigger`: the `id` of that event; `attempt`: the number of the attempt to come (2 for the first retry);
  and `wait`: the ms until it is due.
- `restart`: when the new level 1 process is spawned, after the backoff delay, not when it is
  scheduled.
- `junk`: when the junk line is read, so before the `junk` error it causes.
- `inject`: an observer's injection, just before the injected signal (9), with `trigger`: the `id` of the event that fired it, or, when that event is a `finished` (which has no `id`), its `trace`.

## 7. The trace (normative)

An engine writes [trace format v1](TRACE.md), so the validity checks, the replay
module and the network view work unchanged.

### 7.1 Header

`format` and `version` as v1. `demo` is the network's `name`, or the file name
(TRACE.md defines `demo` as a free name). `library` is the engine's version
string (its release, [decision 0029](decisions/0029-release-identity.md)); an optional `engine` field names the engine. `description`
from the file (the engine writes an empty string if the file has none); a neuron
with no `description` is written as `<kind> neuron`, so every neuron has one. `neurons`: `id`, `description`, `kind` (the kind field's name,
`network` written `composed`), `options` as set in the file
(`threshold`, `within`, `maxHops`; defaults are not written) and `cost` as set in the file (an
object of units, apart from `options`). A header `budget` holds the file's `budget`, when it has one. `links`: one
`{from, to}` per link, directional, with `label` when the file gives it (2.5). `summary` MAY be `{}`. A composed neuron's
inside never appears.

### 7.2 Events

| Event | Written for |
|---|---|
| `signal` | an injection or a forward; `via` absent |
| `answer`, `quiet` | a reply (4.3) |
| `drop` | stale work, expiry, a hops refusal |
| `error` | a failure (6.1) |
| `unknown` | a failure of a started effect call whose outcome cannot be known (11.3) |
| `finished` | a trace has no unfinished work left (below) |
| `note` | process facts |
| `ground` | a deposit wrote a place (4.5): `place`, `v`, `cause`; emitted immediately after its answer's event |

`t` is whole ms since the run started (virtual in fixtures). Payloads as v1:
text `{"type":"text","text":...}` for a string, else `{"type":"json","data":...}`
(a JSON string payload is therefore text: the one lossy spot). Every event but
`note` carries the signal's fields (`id`, `from`, `to`, `trace`, `replyTo` and
`cause` when set, `hops`). A `drop` or `error` describes the signal the work was
for, plus `neuron` and `reason` (drop) or `message` (error, unknown). `note` is
`{type, t, neuron, what}`.

Additions beyond v1 as written, all optional fields or a new event type (so
v1 readers, which ignore what they do not know, are unaffected):

| Addition | Rule |
|---|---|
| `phase` (`waiting` or `running`) on `drop` | MUST on reason `replaced` and `late` (`waiting`, 5.5); MUST NOT on `hops` or `expired` |
| `replaces` on `signal` | MUST when the signal has a key; on `signal` events only, never on `drop`, `error`, `answer` or `quiet` |
| `code` on `error` | MUST, from the 6.1 table (`budget` included) |
| `unknown` event: the fields of an `error` (`neuron`, `message`, `code`, the signal's fields and payload) | MUST, in place of the `error`, for the failures of a started effect call (6.1, 11.3); MUST NOT for any other neuron |
| `forwarded` (`false`) on `answer` | MUST when the answer of an effect call was not forwarded because its input went stale (11.2); MUST NOT otherwise |
| `note` event: `what` is `junk` (with `line`, `text`), `cancel`, `term`, `kill`, `restart`, `retry` (with `trigger`, `attempt`, `wait`) or `inject` (with `trigger`) | MUST, as 6.3 says (fixtures with `notes` compare them) |
| `note` event: `what` is `reserve` (with `units`) or `commit` (with `units`, `ms`, `basis`) | MUST for every call when the network has a `budget`; otherwise MUST NOT (10) |
| `finished` event: `trace`, `status`, and `remaining` | MUST, once per trace of the outer network, as below |
| `ground` event: `place` (the key string), `v` (the stored value after the write), `cause` (the depositing answer's id) | MUST on every deposit of a network that declares `ground` (4.5); MUST NOT otherwise; carries no signal fields |
| `budget` and `neurons[].cost` header fields | MUST when the file has them |
| `engine` header field | MAY |

**Fields of the new events.** All amounts are JSON integers (10.1).

- `reserve`: `units`, an object of unit to amount: the neuron's `cost`, as declared.
- `commit`: `units`, the amounts consumed (10.4); `ms`, the whole milliseconds the call took,
  measured by the engine from its `reserve` to the end of its program (virtual in fixtures; it is
  always a measurement, so `ms` carries no label); `basis`, which says how the `units` were
  found: `estimated` when the engine took the reservation because the real figure is unknown,
  and `measured` when they are what the neuron's program said it used, or what the calls inside a
  composed neuron said (10.4, 10.5).
- `finished`: `{"type":"finished","t":T,"trace":ID,"status":S}` and, when the network has a
  `budget`, `"remaining"`: what is left of the trace's pool in every unit of the budget. It is
  written once for every trace of the outer network, with a budget or without, when the trace
  has no unfinished work: nothing running, queued or held (a held input that expires is
  reported first), and no signal still being delivered (the inside of a composed neuron counts as
  over when the composed call ends, 2.6). A trace nothing took (a source with no
  links) is finished at the instant it is injected. `status` is `exhausted` if some call of the
  trace was refused with code `budget` (10.3) at this level, else `done`; a refusal sealed inside a
  composed neuron shows as `done` outside (10.5). Without a budget it is always `done`.
  It carries no signal fields and no `id`. Observers are shown it (9.1). An `unknown` outcome (11.3) does not
  change `status`, which speaks only of the budget; the `unknown` event is in the trace. The inside of a composed
  neuron never has one (2.6).

Example, a running call cut because an *earlier* input was replaced. Detectors
`d1` and `d2` (20 ms) feed `h` (`threshold` 2, 100 ms); `s` feeds both. Ids are
normalised (8.3); the second injection at 40 ms makes `d1`'s first forward stale
when `d1`'s new forward is emitted at 60:

```
{"type":"signal","t":0,"id":"#1","from":"s","to":["d1","d2"],"trace":"#1","hops":0,"replaces":"k","payload":{"type":"json","data":{"n":1}}}
{"type":"answer","t":20,"id":"#2","from":"d1","to":["s"],"trace":"#1","replyTo":"#1","hops":1,"payload":{"type":"json","data":{"d":1}}}
{"type":"signal","t":20,"id":"#3","from":"d1","to":["h"],"trace":"#1","cause":"#2","hops":2,"replaces":"k","payload":{"type":"json","data":{"d":1}}}
{"type":"answer","t":20,"id":"#4","from":"d2","to":["s"],"trace":"#1","replyTo":"#1","hops":1,"payload":{"type":"json","data":{"d":2}}}
{"type":"signal","t":20,"id":"#5","from":"d2","to":["h"],"trace":"#1","cause":"#4","hops":2,"replaces":"k","payload":{"type":"json","data":{"d":2}}}
{"type":"signal","t":40,"id":"#6","from":"s","to":["d1","d2"],"trace":"#6","hops":0,"replaces":"k","payload":{"type":"json","data":{"n":2}}}
{"type":"answer","t":60,"id":"#7","from":"d1","to":["s"],"trace":"#6","replyTo":"#6","hops":1,"payload":{"type":"json","data":{"d":1}}}
{"type":"signal","t":60,"id":"#8","from":"d1","to":["h"],"trace":"#6","cause":"#7","hops":2,"replaces":"k","payload":{"type":"json","data":{"d":1}}}
{"type":"drop","t":60,"id":"#5","from":"d2","to":["h"],"trace":"#1","cause":"#4","hops":2,"neuron":"h","reason":"replaced","phase":"running","payload":{"type":"json","data":{"d":2}}}
```

(The example stops at the drop; `d2` then replies at 60 too.) The drop names `#5`, the crossing input from `d2`, which was not replaced;
`#3` was. `h` acted at 20; its call would have ended at 120. An `error` event has
the same fields in place of `reason`/`phase`: `"neuron":"h","message":"timed out
after 100 ms","code":"timeout"`.

## 8. Conformance (normative)

An engine conforms when it passes every fixture in `spec/fixtures/` that is not pending (once,
for all engines). The format of a fixture, the scripted programs, the virtual clock, the
comparison and the command-line contract (`<engine> conform <dir>`) are specified in
[CONFORMANCE.md](CONFORMANCE.md), which is part of this section. Recorded traces in
`traces/` stay as smoke tests through replay, not conformance tests. The fixtures are the
contract: one changes only together with the text it pins.

### 8.1 A fixture

A directory with a network file (and the composed files it names) and `fixture.json`:

```json
{ "fixture": 0, "description": "One line.", "network": "network.json",
  "inputs": [{ "at": 0, "source": "alerts", "payload": {"service": "gateway"}, "replaces": "gateway" }],
  "script": { "logs": { "calls": [{ "when": {"service": "gateway"}, "after": 20, "reply": {"quiet": true} }] } },
  "expect": [] }
```

- `inputs`: injections at virtual ms `at`.
- `script` replaces every program, keyed by instance path (the harness may name inside a sealed
  neuron). A `calls` entry answers one call: the first unused entry whose `when` deep-equals the
  program's input value (3.1) is used (no `when` matches anything); no match is a harness
  failure. `after` is the latency in ms from the call's start. `reply` is
  `{"answer": P, "replaces"?: K or null, "to"?: [ids]}`, `{"quiet": true}`, `{"error": "message"}`,
  `{"junk": "text"}`, `{"crash": true}` (or `{"crash": "SIGUSR1"}`: killed by that named signal), `{"hang": true}` or `{"overlong": true}`, the first three with an optional `used` (10.4); a level 1
  neuron also has `starts` (ready latency, `maxInflight`, pong, when the process ends) and
  `onCancel`. The script stands in for the process layer, so fixtures test what the engine does
  with an outcome, not byte parsing.
- `expect`: the events (section 7) in order. `note` events are compared only if `notes` is true, and
  `finished` events only if `finished` is true.
- The runner also collects the live stream (9.1) of every run and the fixture fails if it differs from the
  events of that run; `streamFails` makes the consumer throw on every event.
- `pingEvery`: the idle ping interval of the run (the interval is the engine's, 3.2).

### 8.2 Clock

Virtual time starts at 0 and jumps to the next due moment (an `at`, an `after`, a `within`, a
`timeout`); processing takes none. The engine MUST be deterministic (6.2); the run is over as
6.2 rule 6 says. Wake-ups due at one instant run in the order they were set, and injections are
set first, in the order the fixture lists them.

### 8.3 Normalisation

Ids become `#1`, `#2`, ... by first appearance across the event list, scanning each event's
`id`, `trace`, `replyTo`, `cause` (and a note's `trigger`) in that order. Events are then
compared one by one, every field, `t` included, `via` absent equal to `"emit"`; an `error`'s
`message` is compared as a prefix, since 6.1 fixes only how a message starts.

### 8.4 Worked fixture

`s` (source) -> `a` -> `b`. Input at 0: `{"n":1}`, key `k`. `a` answers `{"n":2}`
after 10; `b` is quiet after 5. Expected (this is `spec/fixtures/routing/chain-forward-with-cause`):

```
{"type":"signal","t":0,"id":"#1","from":"s","to":["a"],"trace":"#1","hops":0,"replaces":"k","payload":{"type":"json","data":{"n":1}}}
{"type":"answer","t":10,"id":"#2","from":"a","to":["s"],"trace":"#1","replyTo":"#1","hops":1,"payload":{"type":"json","data":{"n":2}}}
{"type":"signal","t":10,"id":"#3","from":"a","to":["b"],"trace":"#1","cause":"#2","hops":2,"replaces":"k","payload":{"type":"json","data":{"n":2}}}
{"type":"quiet","t":15,"id":"#4","from":"b","to":["a"],"trace":"#1","replyTo":"#3","hops":3}
```

The fixtures cover routing, threshold, staleness (issue 17 included, and a newer signal sent elsewhere than the older one), `maxHops`, composed
neurons and sealing, every row of the 6.1 table that an engine can reach, the 6.2 order, the
end of a run, level 1 (handshake, queueing, cancel, ping, restart), observers and
the budget (`budget/`: reserve, commit, refusal, the pool of a trace, a composed cap, `finished`),
effects (`effect/`: a call staleness does not cut, an answer recorded and not forwarded, `unknown` after a crash, a hang or a timeout, cost committed, and an effect inside a composed neuron: the two refusals, the cut before and after the effect starts, the failures, the timeout, and `exit` replying first) and
the live stream (`stream/`), `may` (`may/`: the shape, the kinds it is allowed on, a composed neuron that
covers its inside and two that do not) and a neuron named by its own file (`neuronfile/`: the same events as
the inline neuron, the network's options on the entry, the file's own options applied, a narrowed `timeout`
that fires, the fold reading the narrowed `may`, and each refusal), and `retry` (`retry/`: an error retried to an answer, the attempts
used up, the cost of each attempt, the wait, a waiting attempt dropped, what is never retried, `unknown` on an effect neuron
with and without it, a composed neuron, narrowing from a neuron's file, and each refusal), and `gather` (`gather/`: every
return in one call with `from`, a quiet, failing or `hops`-dropped target not waited for, `within` and a `late` return,
an input that is not a return, the items of one `each` answer (with a key too), the level 1 line, `gather` on an entry
that names a neuron's file, and each refusal), and `count` (`count/`: an entry as its copies in order, a group link
each way with gather, a group link between two counted entries of one count (copy i to copy i, a reply, a link back, a shared file, and the refusals of two counts and of no `group`), `count` on an entry that names a neuron's file, a reply naming one copy, and the refusals a
network file can show alone; `exit` naming a counted entry, which needs a composed file, is the engine's own test),
and `share` (`share/`: two entries that are one process and each see their own `as`, `args` on each entry's lines,
`maxInflight` across the entries, a crash that fails the open calls of both, a reply `to` read against the entry the call was for, one entry cancelled alone, two instances of a composed file, a counted entry on a shared file, a
file without `share` as before, and each refusal a network file can show; entries placed apart need a peers file,
which is the engine's own test), and `silence` (`silence/`: a busy neuron that does not pong fails every open call, one that
pongs runs on, a message that puts the hang off, a late `ready` and an unanswered `cancel` measured by it, calls longer than an
hour and a day, narrowing from a neuron's file, and each refusal), and `claims` (`claims/`: what goes back to the pool and what is taken beyond it, each kind of
claim that is none, each kind of reply, a late reply, a crash, a composed neuron measured and estimated, and each refusal; descriptor 3 itself is the engine's own test).

### 8.5 The observer rule

A fixture MAY attach a scripted observer (one that logs, or injects into a
source at a given time). Removing it MUST NOT change the events, except those
that follow its injections (section 9). CONFORMANCE.md 6 says how it is scripted and
checked.

## 9. Observers (normative)

An **observer** is a program outside the network that reads the engine's trace
events as a live stream (9.1). It is not in the network file (no field, kind or link
mode), is not addressable, is not on any path, and cannot send along links.

- Events reach it **buffered and asynchronously** (9.1). A slow or crashed observer
  never delays or alters the network: it **fails open**.
- It MAY: (a) return results to whoever runs it (for example the answers of
  neurons with no outgoing links); (b) write the strength state file (it is the
  caller that adjusts strength, using `cause` and `replyTo` chains for credit);
  (c) inject work, only into a `source` the network file declares, so the file
  still shows every way work enters. An injection MUST be recorded as a `note`
  (`what: "inject"`, `trigger`), SHOULD be rate-limited, and an observer SHOULD
  ignore traces rooted in its own injections.
- It MUST NOT stop, throttle, route or delay any trace, set `to` or `replaces`
  on other work, or see inside a composed neuron (an outer observer sees outer
  events only). It may alert, or ask the operator's normal stop as a person
  would, and that request is recorded.
- **Limits live in the engine**: budgets and loop ceilings are declared in the
  network file, checked before a call starts, and fail closed. The limits are
  `maxHops`, `timeout` and the budget (10).
- **Test:** remove the observer and rerun; if answers change (not strengths,
  logs or alerts) it was orchestrating, and the engine is wrong or the observer
  is a neuron. Conformance (8.5) applies this.
- Not observer jobs: merging (a convention between programs on the path), the
  root replaces key (the producer), memory across level 0 calls (use `serve`),
  not diagnosing a known cause again (an ordinary neuron on the path, quiet for
  a known cause).
- A library's listeners (the TypeScript library's `onSignal`, `onDrop`, `onError`, until
  [decision 0023](decisions/0023-one-engine.md)) are an in-process observer. Routing done inside them, as that
  library's alert storm demo did, belongs to the routing rule (section 4); an engine does it itself.
- There is no `watch` link: it would settle the open passive/active question by
  the back door.

### 9.1 The live stream (normative)

An engine MUST offer the events of the trace as they happen, to a consumer of the caller's choosing, in
two forms: a library option (the reference engine's is the `sink` of `run_with_stream`) and a command-line flag
that writes one JSON object per line as they happen (the reference engine's is `run --stream <path>`).

- **The stream is the trace.** It carries every event of the trace of the outer network (7.2: signals, replies,
  drops, errors, `unknown`, `finished` and notes), each once, in the order they are written (6.2), and
  nothing else: no event the trace lacks, none missing, none reordered. A consumer that has read the
  stream has read the trace. The inside of a composed neuron is not in it (2.6). The stream is complete
  when the run is: the last event, a trace's `finished` or a process note, is offered before the run returns.
- **Buffered.** An event is offered to the consumer after the engine has finished the step that wrote it,
  never inside the routing: the engine does not wait for the consumer.
- **Fails open.** A consumer that is slow, throws, rejects or closes its end never changes the run: not the
  events, their order, their times, a call or its cost. The consumer gets a copy of each event; what it does to
  the copy is its own. (An engine in the same thread as its consumer cannot isolate a consumer that blocks the thread
  for long; a consumer that must not hold the engine up reads the command-line form through a pipe.)
- **Observers get `finished`.** An observer (above) is shown, besides events with an `id`, the `finished`
  event of every trace, so it can act when a trace ends (collect its spend, reconcile, start the next).
  The scripted observer of the fixtures is shown it too (CONFORMANCE 6).
- **Pipes.** The command-line form, given a pipe, needs a reader that has it open when the run starts (else the
  stream is off and says so). It never holds the run back: the trace and results are written first, and a reader that
  does not take the rest within a short grace is cut off, with one message on stderr.

The stream is not a second record: it adds no information to the trace and is not replayed. The
inspection stream of 2.6 is a separate thing: an operator's view of a composed neuron's inside, never in
this stream.

### 9.2 Tallies (optional)

An engine MAY offer, beside the stream, **tallies**: a summary of the events for whoever watches a run
too big to read event by event ([decision 0031](decisions/0031-large-swarms.md) step 4). The reference
engine's form is `run --tally <path> [--tally-every <ms>]`, one JSON object per line, to a file or a pipe
as the stream is.

- **Windows.** The run's clock (an event's `t`) is cut into windows of `every` milliseconds (1000 unless
  said), `[k * every, (k + 1) * every)`. When the first event of a later window is written, the engine writes
  one `tally` for each neuron and each link that had traffic in the window before, neurons first in the order
  of their ids, then links in the order of `from` and then `to`. A window with no traffic writes nothing. The
  last window is written when the run ends. A run that goes quiet holds its last window back until then.
- **A tally** is `{"type": "tally", "t", "every"}` and `"neuron": <id>` or `"link": {"from", "to"}`, then,
  each left out when it would be zero or empty: `copies`, `signals` (a link: the signals it carried, one per
  target), `ended` (the calls that ended: an answer, a quiet, an error, an unknown or a drop), `events` (a count
  by event type), `errors` (by `code`, of an `error` or an `unknown`), `drops` (by `reason`), `notes` (by `what`) and `ms` (`least`,
  `median`, `most`: the times of the calls that ended, each from its signal's `t` to its end's; the median of
  an even count is the lower middle one). `t` is the window's end.
- **Whose event.** A `signal` is its sender's, and its link's for each target; an answer or a quiet is its
  sender's; an `error`, an `unknown`, a `drop` or a `note` is the neuron it names, and a `ground` is its place.
  A call's end is also its link's (from the signal's sender to the neuron), when its signal is known.
  A threshold or gathered call's end is that of the input it names (its `replyTo`); the other inputs it held
  end with no event of their own and are in no `ended`. An `error` or `unknown` that a `retry` note follows
  (6.1) is an attempt, not the call's end: it is in `events`, not in `ended`, `errors` or `ms`, and the
  call's time runs from its signal to the end of its last attempt. A `note` that names no neuron, `finished`
  and `fail` are in no tally.
- **Idle.** When a trace's `finished` leaves no trace open (every trace begun has finished; a trace
  begins with its root signal, 4.1), the engine writes `{"type": "idle", "t"}`, `t` that event's, after
  any tallies the event's window closed. It is written once each time the run goes idle; an event of a
  finished trace written later (a late return, 5.5) does not open the trace again. A live run's consumer
  reads it as "nothing more will happen until the next injection".
- **A counted entry** (2.11) is tallied as one neuron, its id the entry's, with `copies`: how many of its
  copies had traffic. A link to or from its copies is one link to or from the entry. So the tallies of a
  run are as many as its entries and links as written, whatever its size.
- **An observer.** Tallies are worked out from the events after they are written (9.1: buffered, failing open).
  They are not in the trace or the stream, are not replayed, and change nothing in the run. The same events
  give the same tallies.

## 10. Budgets (normative)

A budget limits what one trace may spend. The engine, not a program, keeps the books: a
program cannot raise, hide or skip its own cost, and is believed about it only where the network file says so (`claims`, 10.4). The reasons are in
[decision 0006](decisions/0006-budgets.md).

### 10.1 Declaring

`budget` (top level) is an object of **units** to ceilings: `{"credits": 10, "calls": 4}`. A
unit is a name matching the id pattern of 2.2; the engine gives units no meaning, so
they may stand for money, model calls, seconds or anything a person counts. `cost` (a neuron option,
every kind but `source`) is an object of units to amounts: what one call of the neuron reserves
(10.3), and what it consumes unless its program is believed about what it used (10.4). Both are literals, and both need at least one unit.

Every amount is a **whole number from 0 to 2^53 - 1** (9007199254740991), a JSON integer: the
largest value every JSON reader holds exactly. A larger or fractional amount is an error in
`check`. There are no string amounts; a unit that needs finer steps is counted in smaller
ones (cents, not dollars). A `cost` may name only units the same file's `budget` has.

**Under a budget every neuron but a source MUST declare a `cost`**, a composed neuron included;
`check` refuses a file that has a `budget` and a non-source neuron without one (2.7). A cost of 0
in every unit is allowed: the neuron is then metered and timed (it reserves and commits nothing, and its
`commit` carries `ms`). The rule fails closed: a neuron that could spend without declaring it would
escape the pool. A network with no `budget` has no accounting at all (10.7).

### 10.2 One pool per trace

Each trace of the network has its own pool, which starts at the ceilings of `budget`. Traces
share nothing: a second trace never finds the first one's spend. A producer may **lower** a
trace's pool when it injects (4.1): an injection may carry `budget`, an object of units to
amounts, each a whole number from 0 to the file's ceiling for that unit. It may never raise a
ceiling or name a unit the file lacks; the engine refuses such an injection to the producer,
as it refuses a `replaces` key over 256 bytes. A unit the injection leaves out keeps the
file's ceiling. A forward is part of its trace and draws from the same pool.

### 10.3 Reserving

When a call with a `cost` starts, the engine **reserves** the cost from its trace's pool: it
takes every unit of the cost out of the pool, and writes a `reserve` note (6.3). A call starts
when its program is started (level 0), when its `signal` line is written (level 1: a call
queued for a slot reserves when the slot frees, not before) or when the composed neuron's
input enters its inside. A call waiting for a place under `maxInflight` (2.4) has not started: it
reserves when it starts, at the place 6.2 rule 9 gives, and is refused then if the pool cannot cover it. A held input has not started a call and reserves nothing; the
threshold call reserves once, when it acts. A call dropped before it starts (stale while held
or queued) never reserved. Each attempt of a retried call (`retry`, 2.4) is a call: it reserves when it
starts, and the call reserves nothing while it waits between two attempts.

If the pool cannot cover **every** unit of the cost, nothing is reserved, the call does not
start, and the engine reports an `error` for the signal the call answers (for a threshold call,
the crossing input) with code `budget` (6.1); nothing is forwarded. Other work is unaffected.
A refusal is the call failing, not a new kind of drop. A `cost` of 0 in every unit takes
nothing from the pool but is still recorded, which is how a free neuron is metered.

Several targets of one signal draw from the pool in the order of `to`, the order of delivery
(4.2, 6.2): with 10 left and `a` and `b` costing 6 each, the first listed runs and the second is
refused. A pool gets back only what a commit did not use (10.4); a call already refused is not tried again for it.


### 10.4 Committing

A call that reserved **consumes** what it reserved on every outcome: an answer, quiet, a
failure, a timeout, a cut (stale), a crash. The engine writes a `commit` note when the
program is over (6.3), with `basis` `estimated`. Nothing is returned to the pool by a failure or a cut as such: the work was started and
cannot be taken back. `ms` is the engine's measurement of the call's wall time.

**A claim** ([decision 0047](decisions/0047-limits-that-hold.md)) replaces that amount for a neuron with `claims` (2.4). Its program says what the call
used: a `serve` neuron with `used` on its `answer`, `quiet` or `error` (3.2), a `run` neuron on file descriptor 3 (3.1).

- **A valid claim** is a JSON object with at least one unit, each a unit of the neuron's `cost`, each amount a whole number from 0 to
  2^53 - 1. A unit of the `cost` that it leaves out stands as reserved. Anything else, one bad unit included, is no claim: the
  commit is the reservation, `estimated`, and the call's outcome is what it would have been.
- **The commit** has the claimed amounts and `basis` `measured`. What was reserved and not used goes back to the pool before anything else
  happens, so the call that this answer starts can use it.
- **More than the reservation** is committed too: it is spent, whatever was reserved. The excess comes out of the pool, and
  the note carries the whole claim. A pool that owes more than it has reads as 0 everywhere (a refusal's message, `remaining`), and what later commits give back pays the
  debt first. Later calls are refused sooner; a call that costs 0 still starts, and calls that are running are not touched.
- **When there is none.** A level 0 program that was cut, timed out, was killed by a signal or wrote too much, a level 1 process that crashed or hung, and a reply that is a protocol
  error commit the reservation. A level 1 neuron that still replies to a call that was cut or timed out may put `used` on that reply: the reply is
  discarded (3.2), and the claim is not, unless the line would have been a protocol error.

A claim makes the books right; it does not stop a program from spending. A neuron that claims 0 is never stopped by the pool, which is why the network file, and
not the program, says who is believed.

### 10.5 Composed neurons

A composed neuron's `cost` is reserved and committed like any other. It is also a ceiling on
its inside: each call to the composed neuron starts a new inner trace, and the pool of that trace is
built from two limits, the neuron's `cost` and the `budget` of the inner file, neither of which can
raise the other:

- With a `cost` and an inner `budget`: the pool has **the units of the `cost`**, each at the
  **lower** of the cost's amount and the inner budget's ceiling for that unit.
- A unit the cost names that the inner budget lacks is limited by the cost alone (the inner file sets
  no ceiling for it; none of its neurons can cost it, `check` refuses that).
- A unit the inner budget has that the cost lacks is **not in the pool**: the cost grants nothing in
  it, so an inner neuron costing it is always refused (`check` warns, 2.7).
- With a `cost` and no inner budget: the pool is the cost.
- A composed neuron's commit is what its inside committed, `measured`, when the inner file has a `budget`, every call inside is over, at least one of them was
  measured, and none that reserved more than 0 was estimated. A unit that the inner budget lacks stands as reserved. Otherwise it is the `cost`,
  `estimated`: also when a call inside was cut and is not over yet, and for a network that runs whole on a peer. It has no `claims` of its own.
- With no `cost` (possible only when the outer network has no budget, 10.1): the pool is the inner
  `budget`, as it stands. With neither, the inside is not metered, as in version 0.

The inner neurons reserve from that pool as in 10.3. The inside's reservations, refusals and notes stay
inside (2.6): an inner refusal is only an inner failure (code `inner`, 6.1), and one total, the composed
neuron's commit (or nothing, without a `cost`), crosses the boundary. A trace's `finished` status therefore
speaks for its own level: a refusal sealed inside a composed neuron shows as `done` outside.

### 10.6 Loops

A budget does not replace `maxHops`: a cycle with no `maxHops` is still an error in `check`.
A loop whose neurons cost something ends when the pool cannot cover the next call; a free
loop ends at `maxHops`, with the pool untouched, and so may one whose neurons claim less than they cost.

### 10.7 Without a budget

A network with no `budget` writes no `reserve` or `commit` note, no `remaining` and no
`budget` or `cost` in the trace header (`check` rejects a `cost` there: it names no unit). Its trace
still ends with `finished`. A composed neuron in it may still be bounded by its inner file's own `budget`
(10.5); that stays inside.

### 10.8 Not in version 1.0

Amounts owed to
another party, spend per source or per time window, settlement, and anything that moves value
outside the trace. A trace explains what was spent; it does not prove it to anyone else.

## 11. Effects (normative)

Some neurons do something in the world: send a message, write a record, start a job. Their calls are not
free to cut, and a failure of one does not mean nothing happened. `effect` says so in the file, so the
engine can apply two rules that a program cannot apply for itself. The reasons are in
[decision 0007](decisions/0007-effects-and-the-live-stream.md).

### 11.1 Declaring

`effect` is the neuron option `true` (2.4), on `run`, `serve`, `http` and `human` neurons, and on a `network`
neuron whose file contains one (11.5); never on a `source` (the schema refuses it). It changes nothing else about the neuron: its
contract (3), `threshold`, `within`, `timeout` and `cost` are as they were. A neuron without it behaves exactly as
before.

### 11.2 Staleness never cuts a started call

When work for an effect neuron goes stale (5.4):

- **Waiting work** (a held input, a call queued for a level 1 slot or for a place under `maxInflight`) has not
  started anything: it is dropped as usual, reason `replaced`, phase `waiting`.
- **A started call is not cut.** No `drop` is reported, no `cancel` is sent (level 1) and no signal is sent to
  the process group (level 0), and no `cancel`, `term` or `kill` note is written. The call is marked stale and
  runs to its own end. For a threshold call, any input it was built from going stale marks it, as in 5.4.
  A call that ends at the instant its input goes stale counts as stale (6.2 rule 5).
- **Its answer is always recorded** as an `answer` event (4.3), and **its cost is committed** (10.4) as for any
  call. If the call is stale when it answers, the answer is not forwarded (4.4): the `answer` event carries
  `"forwarded": false` (7.2) and no forward follows; with `each` (2.4), none of its items is forwarded. Quiet and failures carry no mark: nothing would have been forwarded.
  A call that was not stale answers and forwards as usual.
- **Results.** What the engine returns to its caller (the answers of neurons with no outgoing links) is not a
  forward: a stale effect answer from such a neuron still reaches it, as well as the trace.

A stale input therefore suppresses only the forward. The effect happens, the trace says it happened, and the
chain downstream is spared an answer to a question that has been replaced.

### 11.3 The `unknown` outcome

If an effect call has started and fails, the engine cannot tell whether the effect happened. For a failure of
6.1 with any code except `budget`, `plan`, `start` and `neuron`, the engine reports an `unknown` event in place of the
`error`: the same fields, the same `code`, the same `message` rule, at the same moment. The codes that stay
errors are those where the call never started (`budget`, `plan`, `start`) and the one where the neuron itself says it
failed (`neuron`, a level 1 `error` reply). A level 0 program that could not be started at all (no such
executable, no such working directory) never ran: that is an `error` (`exit`, 127) as for any neuron, not `unknown`.
A neuron that wants to say honestly "it did not happen" should be level 1 and reply `error`: level 0 has only its exit status,
which a crash looks the same as.

- Nothing is forwarded, as for an error, and nothing else is affected. The engine does not hold or
  block anything, and it does not retry unless the neuron has `retry` (below): an `unknown` is a record, and
  what to do about it is decided outside the engine (11.4). The trace shows exactly one outcome for the call.
- **With `retry` (2.4) the engine starts the call again after an `unknown`**, as after an error: the
  `unknown` is reported, a `retry` note follows it, and the outcome of the last attempt is the call's. The
  effect may then happen more than once. `retry` on an effect neuron is the file saying that this is safe,
  because the program is idempotent (11.4); an effect neuron without `retry` is never started again. An
  attempt that was marked stale (11.2) is not retried.
- **A timeout is `unknown`, and the call is killed at it.** An effect call that hangs or runs past its
  `timeout` is cancelled as any call is (3.1, 3.2: SIGTERM then SIGKILL; `cancel` at level 1), at the timeout,
  and recorded `unknown` at that instant with code `timeout`. The run must be able to end, and the record
  is honest: the call was started and its effect is not known.
- The cost of the call is committed as for any outcome (10.4), `estimated`.
- `unknown` is not a drop and not an error: a reader that counts failures must count it separately, and
  a reader that does not know the event type must not read its absence as "nothing happened" (TRACE.md).

### 11.4 Reconciling (informative)

The engine has no machinery for reconciliation. The pattern uses what the specification already has:

1. The producer puts a short id at the top level of the payload it injects (`{"id": "n-17", ...}`), so it survives the
   2000-character cut of the trace (7.2), and the effect program uses it to make the effect idempotent, so doing it twice
   is the same as doing it once. The engine never retries unless the neuron has `retry` (2.4), which on an effect neuron states exactly this.
2. The file declares a `source` for reconciliation (`reconcile`) linked to a neuron that can find out
   (`lookup`: reads the record the effect writes, or asks the other system).
3. Whoever sees the `unknown` (the producer reading the stream, or an observer, 9) injects the id into `reconcile` (4.1, 9). The
   injection is a root signal of its own trace, and the answer of `lookup` is its record.

The `unknown` event carries the payload of the input, so the id can be read from the event; for a threshold call it
carries only the crossing input's payload (the others are not in the event), so a threshold effect should have its id on every
input. Three cautions: `lookup` answering "not sent" is only as good as the other system's consistency, since a timed-out
or killed call may still land later; any retry the producer makes must itself be idempotent by the id; and the engine
guarantees none of this. The fixture `observer/an-observer-reconciles-an-unknown-effect` does this.

### 11.5 Composed neurons

A network file used as a composed neuron MAY contain neurons with `effect`
([decision 0022](decisions/0022-what-a-swarm-needs.md)). The `network` neuron that names it MUST then state
`"effect": true`, and a `network` neuron whose file contains no effect neuron MUST NOT state it: `check` reports
either as an error (2.7). A composed neuron inside the file counts by its own `effect`, as it counts by its own
`may` (2.4). The option is what sealing (2.6) cannot hide: the outside never sees which neuron inside did what,
and the reader of the outer file and of the outer trace still knows that a call of this neuron may do something
in the world.

**A composed call has an effect started** from the moment a call of an effect neuron of its file starts for it
(10.3 says when a call starts), or a call of a composed effect neuron of its file has an effect started by this
same rule. Waiting work inside (a held input, a call queued for a slot or for a place) has started nothing.

- **Until then the call is an ordinary composed call.** Staleness cuts it (5.4: the `drop`, phase `running`, the
  `cancel` note, the inside cancelled without reports), and its failures are errors: nothing has happened.
- **From then on staleness never cuts it** (11.2 at the boundary): no `drop`, no `cancel` note. The call is marked
  stale and its inside runs to its end, the work that is not an effect included. Its reply is recorded as for any
  effect call: an answer carries `"forwarded": false` and is not forwarded.
- **From then on its failures are `unknown`** (11.3): the `inner` failure of 2.6 step 3, a timeout, and the
  `output` failure of `each` (2.4). An inner `unknown` is therefore the composed neuron's `unknown`, code `inner`,
  and so is an inner error that comes after an effect inside had started: the outside cannot tell which neuron
  failed. The message is the one the error has.
- **A timeout ends the call as any composed call's does** (2.6 step 4), and the effect calls that have started
  inside are cancelled with the rest, as their own timeout would cancel them (11.3). It is `unknown` if an effect
  had started, and an error if none had.
- **The first reply of `exit` is still the reply** (2.6 step 2). The remaining inner work of the call is cancelled,
  except the effect calls that have started and the composed effect calls inside in which an effect has started:
  those are marked stale and run to their own end, and nothing they answer is forwarded. The composed call is over
  when `exit` replies (its `commit`, and its place under `maxInflight`, are as for any reply), and **its trace is
  not finished until they have ended** (7.2). What such a call does after the reply stays inside, its failure
  too: an effect whose failure must be seen belongs on the way to `exit`, or in the outer file.

Sealing (2.6) stands throughout: nothing of the inside is reported, and the outside learns that an effect inside
may have happened, never which one.

### 11.6 Budgets, threshold, levels

- **Budgets.** An effect call reserves at its start and commits on every outcome (10.3, 10.4): its answer,
  a stale answer, an `unknown`. A refused call is a `budget` error (never started). Its `commit` comes just before the
  `answer` or `unknown` it belongs to (6.3).
- **Threshold.** Held inputs are not calls: they are replaced and expire as in 5.2. Once the threshold is
  met the call is a started call (11.2), and any of its inputs going stale marks it.
- **Levels.** At level 0 and level 1 alike a stale input starts nothing: no signal to the process group, no
  `cancel` line. The slot of a level 1 effect call is its own until it replies or `timeout` ends it.
  `http` neurons are not run by every engine; the rules apply to them when an engine does. A `human` effect
  call is as any other: an answer is committed, and a `timeout` is `unknown`.
- **`finished`.** A trace is finished when nothing is running, queued or held (7.2); a running effect call
  that went stale is still running, so the trace waits for it. So does the trace of a composed call that has
  replied while an effect call inside it still runs (11.5).

## Appendix A. Walk-through: one alert (informative)

Files: [alerts.network.json](../spec/examples/alerts.network.json),
[diagnosis.network.json](../spec/examples/diagnosis.network.json); programs in
`spec/examples/neurons/` and `examples/alerts/`. The producer injects, at their
`at` times, the 40 alerts of `spec/examples/alerts.inputs.jsonl` (a timed schedule that
is the producer's, not the file's), each with its service as key. Alert 5:
`{"id":5,"service":"checkout","severity":"warn",...}`.

1. Signal #1 goes from `alerts` to `logs`, `deploys`, `metrics` (hops 0).
2. `metrics` prints nothing: quiet, forwarded nowhere.
3. `logs` and `deploys` each flag; each answer goes back to `alerts` (hops 1) and
   is forwarded to `hypothesis` (hops 2), `cause` the answer, key `checkout`.
4. `hypothesis` (`threshold` 2): the first flag is held; the second flag's sender
   crosses. The program gets `{"payload": ..., "inputs": [flag, flag]}`, waits
   500 ms and answers `{"alert":5,"service":"checkout","detectors":["deploys","logs"]}`
   to the crossing input's sender, forwarded to `diagnosis`.
5. `diagnosis` is composed: `topology` adds `root`, the link takes it to
   `check` (the `exit`), which adds `deploy` and `minutes`. Outside, one signal
   in, one answer out.
6. The verdict is `diagnosis`'s answer event. It has no outgoing links, so the run
   ends. A newer `checkout` alert during step 4 cuts the call as in the section 7 example.

How a run ends: the producer has injected everything; the engine waits until
nothing runs, and the demo then also waits `within` (500 ms) so lone flags
expire; an engine's idle wait may do the same (6.2). The file hard-codes
`threshold` 2; the demo's variants 1 and 3 are two more files, not a parameter.
Where each piece of the demo's caller code went, and what could not be
expressed, is in [decisions/0002](decisions/0002-alert-storm-mapping.md).

## Appendix B. Out of version 1.0 (informative)

- Strength: a state file keyed by instance path, adjusted by the caller. Until
  then every sender counts 1. (The in-run half is built: `ground`, decision
  0012 — deposits per place, evaporation, one-link routing for replies that
  name no `to`; the carry-over of the ground between runs is built too, 4.5.1 and 4.5.2,
  decision 0035. Still out: per-link strength, the caller-side file, and carrying holds and grants
  between runs, which wait on durable run state, issue #30 item 1.)
- Passive and active channels (open; no field reserved); link attributes.
- `http` authentication and headers; a `human` wait that survives a restart, several people and who may answer
  ([decision 0008](decisions/0008-human-neurons-on-a-page.md)); Wasm neurons;
  Windows; inspecting inside
  a composed neuron; byte-level fixtures and real-process fixtures; hot reload.
- Distribution: the engine will ship as a binary inside the npm and pip
  packages (the esbuild and ruff pattern).
- `may`, later ([decision 0016](decisions/0016-the-self-describing-neuron.md)): wildcards and bracketed addresses; a
  `may` on a source that carries a program.
- The neuron file, later ([decision 0019](decisions/0019-the-neuron-file.md)): a neuron's file on another
  machine; an entry that adds `effect` to a neuron that does not claim it; versioning a neuron file apart from
  the network format; parameters beyond the `args` of 2.10 ([decision 0022](decisions/0022-what-a-swarm-needs.md)):
  for a composed file, and a value that reaches a program from the payload other than as its input.
- Confinement, later ([decision 0018](decisions/0018-confining-a-program-to-its-may.md)): confinement as the
  default (as an option: 1.N may not change what a file already means); a limit in a peer's own file on what its programs may touch; a named host for a program that does not speak HTTP; a path
  that reaches a program through a variable named in `env`.
- A limit on calls at once, later ([decision 0021](decisions/0021-a-limit-on-calls-at-once.md)): a bound on
  how many calls may wait or for how long, at level 1 as well; a cap on connections to a peer; limits by
  trace or by caller; backpressure to a live producer.
- Fan-out, later ([decision 0022](decisions/0022-what-a-swarm-needs.md)): a name for the group of one `each`
  answer's items; a bound on how many items one answer may forward. (The join for them is `gather`, 5.5.)
- Gather, later ([decision 0031](decisions/0031-large-swarms.md)): a gather across traces or by a key; one
  that delivers in batches before it closes; `gather` in a neuron's own file (2.10).
- Count, later ([decision 0031](decisions/0031-large-swarms.md), [0037](decisions/0037-a-group-link-between-counted-entries.md)): a group link
  between two counted entries that joins every copy to every copy (all to all), or pairs copies of different
  counts, or pairs them by a rule other than the same number (a grid's neighbours, #103); more copies added to
  a counted entry in a running network (#104); `count` on a `network` neuron.
- Share, later ([decision 0030](decisions/0030-many-calls-few-connections.md)): entries that differ in `timeout` (with `silence` a call's limit is apart from the process's, 2.4); `share` for a `run`
  neuron; `hello` naming every entry.
- Retry, later ([decision 0022](decisions/0022-what-a-swarm-needs.md)): a wait that grows, a retry that
  depends on the failure's code, and a limit on retries across a trace.
- Effects, later: an engine-held `unknown` that blocks a key until reconciled, and a report
  to the outside of what an effect inside a composed call did after `exit` had replied (11.5).
- Budgets, later: an owed ledger, spend per source or per time
  window, settlement (10.8).
- Ignore conditions: a neuron told to ignore input from a link while some other condition holds.
- A network that rewires itself: links added or removed during a run.
- Presence (telling a person that an item waits on them, issue #30 item 3) and run quiescence (a run
  that ends when nobody has anything open, item 4): [issue #30](https://github.com/overfocus/agent-neuron/issues/30).

## Appendix C. The engine in this repository (informative)

One engine lives here: the Rust engine in `rust-engine/` (the `neuron-engine` binary). It is the reference any
further engine is compared with. Until [decision 0023](decisions/0023-one-engine.md) there were three more pieces,
a TypeScript library that predated this text, a TypeScript reference engine and a Python engine written from the
text alone; they are deleted, and this appendix, which listed how each differed, now says what the one engine adds
to the text, what it leaves out and what it chose where the text is silent. Its own account, with the reasons, is
`rust-engine/README.md`.

- **Neuron kinds**: all of them. `source`, `run`, `serve`, `network` and the `neuron` kind; `http`, where an
  `https` URL goes through the system's `curl`, and without one the run is refused; `human` on the desk, the page of Appendix D, whose address `run`
  prints on stderr. The conformance runner scripts a person instead (CONFORMANCE 5.5), and `spec/fixtures/human/`
  holds its fixtures.
- **The page host** ([decision 0033](decisions/0033-the-page-host.md)): the scripted host with its programs
  asked as each call starts, stepped by its caller, built as WebAssembly (`rust-engine/web/`) so a web page runs
  a network whose programs are its own. It runs `source`, `run` and `serve` neurons and the ground, and refuses the
  rest. The text does not specify it.
- **Fixtures** (section 8): `neuron-engine conform spec/fixtures` runs them on a virtual clock with scripted
  programs. The engine's other tests (`rust-engine/tests/`) run real processes for what the fixtures cannot
  reach: bytes, process groups, the environment.
- **Observers** (section 9): the conformance runner scripts one, with the `inject` note. On a real run an
  observer is a program outside the engine: it reads the live stream and injects through a live producer (below).
- **The live stream** (9.1): the `sink` of `run_with_stream` (`rust-engine/src/run.rs`) and `run --stream <path>`
  (a file, or a pipe). A consumer that fails never changes the run. A `--trace` or `--stream` path that ends in
  `.gz` is written gzip-compressed, the content unchanged (TRACE.md, decision 0030 step 2).
- **Tallies** (9.2): `run --tally <path> [--tally-every <ms>]` (`rust-engine/src/tally.rs`), worked out from the
  same events.
- **A run-level result** (4.4): written when asked (`run --result <path | ->`,
  [decision 0022](decisions/0022-what-a-swarm-needs.md)): each trace's answers, failures and drops and the
  totals, read off the events; with it the run exits 3 when a call ended in an error or an unknown.
- **A neuron's own settings** (2.4): read. A single program placed on a peer (`--peers`) is started by the peer
  with the peer's environment, and the settings file is not sent.
- **Effects** (section 11): all of it. `unknown` is a separate event type; the `forwarded` mark is on the `answer` event.
- **A live producer** (4.1): taken on standard input (`run --inputs -`, `rust-engine/README.md`), writing its
  events to the stream as they happen and keeping none. A file the engine hosts for other engines
  (`peer --network`) takes the same injection as an `inject` line on a connection, and writes the file's own
  events to the worker's `--stream`.
- **A limit on calls at once**: `maxInflight` (2.4) is held for `run`, `network` and `http` neurons. Besides
  the option the engine takes a limit for the whole engine from the command line (`run --at-once <n>`,
  `peer --at-once <n>`, [decision 0021](decisions/0021-a-limit-on-calls-at-once.md)): a level 0 call over it is
  queued in arrival order, and queued means what it means at level 1 (3.2, 5.4, 10.3, 11). A network file
  cannot state that one. A call under both takes its neuron's place first and keeps it while it waits for the
  engine's; a neuron placed on a peer has its `maxInflight` held by the engine that holds its calls.
- **The journal** (4.5.1, 4.5.2, [decision 0035](decisions/0035-the-journal-for-the-brain.md)): `run --journal <file>`
  and `peer --network <file> --journal <file>` (MCP's `run_network` offers none). The page host
  ([decision 0036](decisions/0036-the-journal-on-the-page.md)) takes a journal's lines from its page and hands back
  the journal to store, whole: the engine does every rule about lines (4.5.1, 4.5.2: the refusals, the compaction at
  load, the `run` and `ground` lines) and the page does the storing, keeps the one-writer rule (a second tab carries
  the trail and keeps nothing) and steps run time at the wall's rate, so a line's instant is a wall instant. The network
  needs a `name` and a `ground`. On `run` and `peer`, time zero is taken when the run's serve programs are ready (a hosted file's,
  at its first call), the wall clock read then: that instant is the `run` line's `start`, and entries carried
  from the file are counted from it. The file is created owner-only; a second engine on it is refused. `peer
  --replant` reads the file again for the engine it plants. A file the worker hosts may declare a `ground`
  (the worker's own: 4.5's refusal is of a composed file), and every reply of it deposits, `exit`'s too. The trace header's `carried` is written by real runs.
- **A neuron named by its own file** (2.10): read when the network file is, in the loader, so the engine itself
  never sees the `neuron` kind, nor the entry's `args`: the command it is handed is already the longer one.
- **`may`** (2.4): checked, the fold included. The engine confines (2.9) on macOS, and on Linux from kernel 6.12 on, when a run asks
  (`run --confine`, `rust-engine/README.md`): files by path, loopback ports directly, a named host through a
  proxy of its own, `localhost` and `127.0.0.1` taken as one, and a listen address other than those or
  `0.0.0.0` refused. On macOS a `listen` on this computer holds the port and not the address, and the run says so on stderr
  ([decision 0050](decisions/0050-any-port-of-this-computer.md)). On Linux it holds both, and with `localhost:*` a listener that names no address is put on `127.0.0.1`. On Linux an entry that does not exist yet is refused, and the names in the working directory are not shown
  ([decision 0047](decisions/0047-limits-that-hold.md)). On any other platform it refuses a run that asks. A run that does not ask is not confined:
  a program runs with the rights of whoever started it, whatever its `may` says.
- **Budgets** (section 10): all of it.
- **Peers** ([decision 0013](decisions/0013-p2p.md), `docs/P2P.md`): `run --peers <file>` places some of a
  network's neurons on other engines (`neuron-engine peer`). The text does not specify it.
- **Mounts** ([decision 0027](decisions/0027-a-run-may-mount-mcp-servers.md), `docs/MCP-MOUNTS.md`): `run --mount
  <uri>` mounts an MCP server for the run's length and puts its tools on `PATH`. The text does not specify it.
- **Kept http connections** ([decision 0030](decisions/0030-many-calls-few-connections.md)): the engine's
  http client keeps connections open per host and port, opens a new one rather than make a call wait (2.4),
  checks a kept one before use, and resends a request on a kept connection that failed before any response
  only for a neuron without `effect` (11.3).
- **The contract in the binary** ([decision 0029](decisions/0029-release-identity.md)): `neuron-engine --version
  --contract` prints the engine version, the highest format minor, the trace, level 1 and wire versions, and the
  SHA-256 of this text, CONFORMANCE, TRACE and both schemas as built in; `docs/VERSIONS.md` is the matrix.
- **The MCP server** (`neuron-engine mcp`, `docs/MCPFS.md`): the engine as a Model Context Protocol server over
  stdio, or over Streamable HTTP with `mcp --listen`. Six tools (`check_network`, `describe_network`,
  `run_network`, `start_run`, `poll_run`, `read_trace`) and this text, CONFORMANCE, TRACE and the schema as
  resources. The text does not specify it.
- **The MCP neuron** (`neuron-engine mcp-neuron`, [decision 0043](decisions/0043-a-neuron-that-calls-an-mcp-server.md)):
  a level 1 program (3.2) that calls the tools of one MCP server, on stdio or over HTTP. A network names it as a
  `serve` command, with `--tool` for each tool it may call. An input is `{"tool", "arguments", "carry"}` and the answer
  `{"tool", "result", "carry"}`, `carry` handed back unread. A request that was sent and whose outcome never came ends the
  process, so an `effect` is `unknown` (11.3) and never an `error`. The text does not specify it.
- **Process start failure** (no such executable) is an `exit` error, `exit 127:`
  then the reason; the table in 6.1 has no row for it.
- **The inside of a composed neuron** is not available from a run: its events are discarded (2.6). An operator's
  view of the inside is not specified.
- **Payloads over 2000 characters** are cut to a preview in the trace (TRACE.md);
  the program still gets the whole value.
- **POSIX only**: process groups, `kill(-pid)` and `sh`-style programs; no Windows.
- **Engine defaults** (decision 0001): when a call ends the engine kills its
  program's process group; a call settles 100 ms after the process exits even if
  a child still holds stdout open; the CLI kills every running group on SIGINT, SIGTERM or SIGHUP
  (unless SIGHUP was ignored as it started).
- **Ids** are numbered per run, and every trace says so in its header
  (`"ids": {"signal":"run-numbered","trace":"run-numbered"}`); they are opaque strings (TRACE.md).
- **`check` positions** point at the key of the offending member.
- **Level 1 (`serve`)** follows 3.2 and 6.1. Where the text is silent the engine chose:
  - a hung process (3.2) is killed with `term`, then `kill` after 2 s if anything of its
    group remains, and restarted; the calls still running fail with `crash`. The run is not over until a
    cancelled call's slot is free, so the trace records the kill. A serve process is noticed as down when it
    exits (after a 100 ms grace, so its last lines are read) or closes stdout;
  - the failed-start rule, the over-long line, junk and cancelled calls, and the `restart` note are
    specified in 3.2 and 6.3 (decision 0001 and 0004 give the reasons);
  - before `ready`, any first line other than a valid `ready` (junk, a wrong `v`, a bad
    `maxInflight`) is a failed start, and the message of an `error` without `re` is quoted in the reason; the engine does not restart a neuron whose first start
    fails, it refuses to start. After a later start fails, backoff and the limit of 5 apply;
  - `ping` is sent every 10 s while nothing is running (the text gives no interval;
    `run --ping <ms>` changes it); the time to answer is in 3.2;
  - the engine's clock starts when every serve neuron is ready, so `at` in an inputs file
    does not include start-up;
  - at the end of the run stdin is closed and a process that has not exited is sent SIGTERM
    after 2 s and SIGKILL 2 s later, silently; the run returns after the processes are gone.
- **Measured** on one machine before decision 0023, with the TypeScript reference engine (Apple M3, macOS,
  Python 3.14, an idle machine; not a benchmark, not asserted by any test): per signal, a level 0 Python neuron
  cost a process start, median 19.7 ms (p95 21.6 ms, 40 runs of `hypothesis.py`); a level 1 neuron cost a round
  trip over the pipe, median 0.04 ms (p95 0.07 ms, 300 calls of `hypothesis_serve.py` with a 0 ms model call,
  one thread per call included). Against the alert storm's detector budget of about 150 ms, a level 0 Python
  detector spent about 13% of it on start-up, a level 1 one under 0.1%. A level 1 neuron pays its start once,
  at engine start (about the same 20 ms). The numbers have not been taken again with the Rust engine.

## Appendix D. A page for `human` neurons (informative)

What the reference engine does for `human` neurons (3.4), written down so another engine's page can show the same
thing ([decision 0008](decisions/0008-human-neurons-on-a-page.md)). None of it is normative: 3.4 leaves the
interface to the engine.

- **One page per run**, opened at the first question, on 127.0.0.1 only, behind a random token; its address goes to
  stderr (stdout carries the answers). It closes when the run ends.
- **Each call is an item** showing the neuron, its `description` and the input.
- **Three answers.** *Approve* replies with the proposed text: the input's `proposal` field if it is a string, else the
  input itself if it is a string, else the input as JSON text. *Edit* replies with the person's text (never empty).
  *No* replies empty, which is quiet.
- **The `draft`/`proposal` convention.** An input that is an object with string fields `draft` and `proposal` is shown
  as the draft beside a word diff of the proposal against it. Any other input is shown as text or as JSON. A neuron
  that sends something else is not wrong; it is just shown plainly.
- **`title` and `notes`.** With the pair, a string field `title` heads the item (what the question is about, such as
  a passage's id) and `notes`, an array of strings, is listed under the diff (what the person should know before
  answering, such as the checks the proposal passed). They are shown, never sent: Approve still sends `proposal`.
  Other fields are not shown.
- **A plan.** An input that is a team's (2.12) is shown as steps: each neuron's id and helper, what it comes after, and
  the input. Approve sends the whole of it on. A plan that says anything the page does not know is shown as JSON, so
  that nothing is approved unseen.
- **Withdrawn.** A call cancelled by staleness (5.4), `timeout` or the end of the run takes its item down: the page
  says it is no longer waiting, and an answer to it is refused.
- **A table of people (the reference engine, [decision 0010](decisions/0010-the-desk-at-a-table.md)).** A run may be
  given grants: the people who may answer, each with their own address, the roles they hold and the human neurons
  whose items they may answer, one inside a composed neuron or a team by the path its item shows (`box/who`, `team/legal`:
  [decision 0051](decisions/0051-reaching-people.md)); an ask's `answerable_by` field, a role or a list of roles, narrows an item further.
  The page shows each person what waits on them and on the others, and the answers taken so far, with who gave them.
  An input with an `options` array of `{id, label, text}` is shown as its title, notes and one button per option (not
  as JSON); choosing one replies with its `text`, else its `id`. A one-line *why* may ride on any answer, for the record only: it is never sent.
- **Notices ([decision 0051](decisions/0051-reaching-people.md)).** A run may be given a neuron file (2.10) of kind `run` or `http`, outside the network, that is called once for
  each notice: a question opened (`asked`), waits still (`reminder`) or closed (`closed`), and the run ended (`ended`). A notice names the run, the neuron by its path, who may answer
  and until when. It has the question's text only when the run was told so, and never the page's address. What the notifier replies is dropped, its failures change nothing in the
  run, and none of it is in the trace. An approver's own page (Appendix F) may be given one too, for the questions that wait for that person.
- **Nothing is fetched from elsewhere.** The page uses the system's fonts and runs one inline script under
  a nonce; every value from an input is shown as text, never parsed as HTML.


## Appendix E. Where each rule lives (informative)

A map, not a rule: nothing here changes what an engine does, and no fixture pins it. It marks each
runtime rule of sections 2.6 and 3 to 11 by what must be known to apply it, so that the work of
[decision 0016](decisions/0016-the-self-describing-neuron.md) (the engine as the wrapper of one
neuron) can be read off the text. A **wrapper** is whatever applies the rules for one neuron; today
one engine is the wrapper of every neuron at once.

| Mark | Meaning |
|---|---|
| **local** | One neuron's wrapper can apply it from its own declaration, the inputs delivered to it, its program and its outgoing links. |
| **link** | The two ends of a link must exchange something besides the signal. |
| **global** | It needs state shared by neurons that no link joins, or a view of the whole network. |
| **static** | It reads files, not a run (`check`, 2.7). Not a runtime rule; listed where a section mixes the two. |

A composed neuron's wrapper contains its inside (2.6), so "global to the inside" is local to that
wrapper: the same four global things below recur at every boundary, one level down.

### E.1 The map

| Section | Rule | Mark | Why |
|---|---|---|---|
| 2.6 | One shared inner network per instance; steps 1, 2, 4, 5, 7; sealing | local | The composed neuron's wrapper holds its inside. |
| 2.6 | Step 3: the inside has nothing running, queued or held for the call | global (inside) | The end of a call's inner work, G2 below, one level down. |
| 2.6 | Step 6: `cost` and the inner `budget` bound the inside (10.5) | local | The boundary owns the inner trace's pool. |
| 2.4 | `may`: the shape, and a composed neuron covering its inside | static | |
| 2.4 | `maxInflight`: the places of one neuron, its waiting calls and their order | local | The wrapper counts its own calls. |
| 2.4, 6.2 | Rule 9: which waiting call starts first when places of several neurons come free in one step | global | One order across neurons (G3). |
| 2.4, 4.4 | `each`: the answer is an array, one forward per item, one emission | local | The neuron's own answer and links. Each item's draw is G4, its reserve G1. |
| 2.10 | A neuron named by its own file; narrowing | static | Read once, before anything runs; afterwards it is an ordinary neuron. |
| 2.11 | Count and group: an entry as its copies, a link as one per copy | static | Expanded once, as the file is read; afterwards the copies are ordinary neurons. |
| 2.10, 3.2 | `share`: the entries of one file are one process, `as` and `args` on a line, one `maxInflight` | global | The one process is held by no one of its entries: its slots, its restart and its crash belong to all of them. The mesh sidecar (decision 0016) would hold it as one wrapper of many neurons. |
| 2.9 | Confinement: the baseline, paths, connections, a proxy per neuron | local | The wrapper starts the program, and holds it. |
| 2.9 | A confined run is refused whole when one program cannot be held | global | One neuron's `may` decides for the network, as G6. |
| 3.1 | Level 0: input, output, failures, cancel, stderr | local | Wrapper and program only. |
| 3.2 | Level 1: framing, messages, `re`, slots, cancel, `timeout`, `silence`, ping, restart, junk | local | Wrapper and program only. |
| 3.2 | Readiness folds outward: a network is ready when every neuron it contains is | local | Each container decides from what it contains; the outermost one not being ready is the run refused (G6, answered by decision 0017). |
| 3.2 | Reply `to`: each id an outgoing link | local | The neuron's own links. |
| 3.3, 3.4 | `http`, `human` | local | Wrapper and endpoint, wrapper and person. Appendix D's one page per run is shared by every `human` neuron (informative, G7). |
| 4.1 | Injection: a root signal at a source, its `to`, its key | local | The source's wrapper. |
| 4.1 | A new id, and a `trace` that is that id | global | Ids must not collide across the network (G5). |
| 4.1 | An injection may lower the trace's budget | global | The pool (G1). |
| 4.2 | Delivery to each neuron in `to`; each is independent work | local | The sender's links. The order of `to` matters to others only through G1 and G3. |
| 4.3 | Reply to the sender | local | Carried by the input: its `from`, `id`, `trace`, `hops`. |
| 4.4 | Forward along outgoing links; key set, cleared or inherited; two hops per neuron | local | The neuron's links and the input's fields. |
| 4.5 | The ground: a value per place, deposits, evaporation | global | Any reply of the outer network may write any place, and a draw at one neuron reads its targets' places (G4). |
| 4.5 | One generator per engine, one draw per omitted-`to` reply | global | The sequence of draws follows the order of every neuron's replies (G4, G3). |
| 5.1 | Order at a delivery: hops, hold, wait for a place, run | local | |
| 5.2 | Threshold: groups by (neuron, trace), distinct senders, `within` | local | The receiver's own inputs; the sender is on the signal. |
| 5.3 | `maxHops` | local | `hops` is on the signal. |
| 5.4 | Staleness, when the newer signal reaches the same target | local | The target sees the newer (sender, key) input and cuts its own older work. |
| 5.4 | Staleness, when the newer signal does not reach a target that holds older work (a reply's `to` named a subset, or the ground drew another link) | link | The sender tells that target with a cut: a key reaches every outgoing link of its sender (5.4, decision 0017). |
| 5.4 | A stale answer is discarded; an effect call is not cut; a running threshold call is cut by any of its inputs | local | The receiver's own work. |
| 5.5 | Gather: returns held by emission; closes when every target call has ended, or at `within`; `late` | link | Replies come back to the sender (4.3); a target's drop or failure must be told it on the same link. |
| 6.1 | Every failure row but the three below | local | Wrapper and program. |
| 6.1 | `budget` | global | The pool (G1). |
| 6.1 | `inner` | global (inside) | 2.6 step 3. |
| 6.1 | `start`: an input to a failed neuron | local | The neuron's own state. |
| 6.2 | Rule 1: work due at one instant runs in the order it was scheduled | global | One scheduler and one clock across neurons (G3). |
| 6.2 | Rule 2: a signal's event, then the drops it caused, then each target's delivery effects in `to` order | global | It orders what several wrappers report in one list (G3). The order within one target is local. |
| 6.2 | Rules 3, 4, 5, 7: reply before forward; a running drop when the work goes stale; a call ending as its input goes stale is stale; an outcome at the timeout instant goes first | local | One wrapper's own events on its own clock. |
| 6.2 | Rule 6: when a run is over | global | Nothing open anywhere (G2). |
| 6.2 | Rule 8: where `finished` goes | global | G2 and G3. |
| 6.3 | `cancel`, `term`, `kill`, `restart`, `junk` notes | local | Facts about the wrapper's own process. |
| 6.3 | `reserve`, `commit` notes | local | Written by the call's wrapper. The reservation itself is G1. |
| 6.3 | `inject` note | global | An observer's act (G8). |
| 2.4 | `retry`: a failed call is started again, each attempt a call | local | The wrapper's own call. Its reserve is G1 and its place is the neuron's, as for any call. |
| 7.1 | The header: every neuron and link, one `demo`, one `engine` | global | A description of the whole network. |
| 7.2 | What each event carries; the payload cut; `phase`, `code`, `forwarded` | local | One wrapper's fact. |
| 7.2 | One event list; `t` in ms since the run started | global | One list and one clock (G3). |
| 7.2 | `finished`, its `status` and `remaining` | global | G2, and for `remaining` G1. |
| 8 | The virtual clock, the one compared list, normalisation by first appearance | global | Conformance is written for one list (G3). It stays the test of wrappers that share a host. |
| 9 | An observer reads the events and may inject into a source | global | A view of the whole network from outside it (G8). The injection itself is 4.1, local. |
| 9.1 | The stream is the trace | global | One stream (G3). |
| 9.2 | Tallies, by window, neuron and link | global | Read off the one stream (G3, G8). |
| 10.1 | `cost` on a neuron | local | |
| 10.1 | `budget` on the file; every neuron under it declares a `cost` | static | |
| 10.2 | One pool per trace; a forward draws from its trace's pool | global | G1. |
| 10.3 | Reserving; a refusal; targets of one signal draw in `to` order | global | G1; the draw order is also G3. |
| 10.3 | A held input reserves nothing; a queued call reserves when its slot frees | local | When the wrapper asks. |
| 10.4 | Committing: the reservation on every outcome, `ms`, `basis` | local | It returns nothing to the pool, so it writes nothing shared. |
| 10.4 | Committing a claim: the rest goes back, an excess is taken | global | G1. |
| 10.5 | The pool of a composed call's inner trace | local | Held at the boundary: the composed neuron's wrapper is the owner. |
| 10.6 | A loop ends at the pool or at `maxHops` | global, local | G1; 5.3. |
| 11.1 to 11.3 | An effect call is not cut; its answer is recorded; `unknown` | local | The wrapper's own call. |
| 11.4 | Reconciling | global | A producer or an observer, outside (G8). |
| 11.5 | A composed neuron states `effect` exactly when its file has an effect neuron | static | |
| 11.5 | A composed call with an effect started is not cut; its failures are `unknown`; a timeout cancels the inside | local | Held at the boundary: the composed neuron's wrapper is the owner, and it knows what its inside has started. |
| 11.5 | A trace waits for an effect call still running inside a composed call that has replied | global | G2. |
| 11.6 | A trace waits for a running stale effect call | global | G2. |

### E.2 The global things

Everything marked global above is one of these.

| | The thing | Where |
|---|---|---|
| G1 | The budget pool of a trace | 4.1, 6.1 `budget`, 7.2 `remaining`, 10.2, 10.3, 10.6 |
| G2 | The end: of a run, of a trace, of a composed call's inside | 2.6 step 3, 6.1 `inner`, 6.2 rules 6 and 8, 7.2 `finished`, 11.6 |
| G3 | One list on one clock | 6.2 rules 1 and 2, 7.2 `t`, 8, 9.1, the order of draws in 4.5 and 10.3 |
| G4 | The ground | 4.5 |
| G5 | Ids that do not collide | 4.1, 7 |
| G6 | The start: one `serve` neuron that is not ready refuses the whole run. Answered: readiness folds outward, so each container decides for itself | 3.2 |
| G7 | The desk: one page for every `human` neuron of a run | Appendix D (informative) |
| G8 | Observers: a reader of the whole stream | 9, 9.1, 11.4 |

And one thing a link must carry besides the signal: the cut of 5.4, to a target the newer signal
never reaches.

Decision 0016 answers G1 to G3 and leaves G4 to a record of its own. G5 to G8 and the link cut were
found by writing this map; decision 0017 answers the cut and G6 and parks G5, G7 and G8.

## Appendix F. A signed answer (informative)

A person's answer to a `human` neuron's question, as two files that can be checked anywhere
([decision 0040](decisions/0040-approvals-across-machines.md)). None of it is normative: 3.4 leaves the interface to
the engine. In the reference engine `run --grants <json> --asks <folder>` writes the questions and takes the answers,
`neuron-engine desk --asks <folder> --as <person> --key <file>` is the page an approver answers on, and
`neuron-engine approval verify <ask> <answer> --grants <json>` checks a pair with no run involved.

**The ask** is one JSON object with these fields and no other:

| Field | What it is |
|---|---|
| `v` | `1` |
| `network` | `sha256:` and a digest of the network's files by what they hold: the SHA-256 of the network file's own digest and then those of its composed files, sorted, each in hexadecimal on a line of its own. It covers the files, not the programs they name. A team's helpers file and the neuron files it names count as composed files (2.12) |
| `run` | The run's name, different for every run |
| `neuron` | The `human` neuron that asks |
| `nth` | From 1: which of the identical questions of this run it is |
| `input` | The neuron's input, any JSON value (Appendix D says how a page shows it) |
| `to` | Optional: the `id`s of the people who may answer, so that a page can show each person their own. The grants decide, not this |
| `again` | Optional: why an equal question is asked again after a restart, for the approver to read |
| `expires` | A UTC time, `2026-12-24T09:00:00Z` and no other spelling |

**The answer** is one JSON object with these fields and no other:

| Field | What it is |
|---|---|
| `v` | `1` |
| `ask` | `sha256:` and the SHA-256, in hexadecimal, of the ask file's bytes as they are |
| `by` | The person's `id` in the grants |
| `kind` | `approve`, `edit`, `choose` or `no`, as on the page (Appendix D) |
| `text` | With `edit` only, and then required: the person's text |
| `option` | With `choose` only, and then required: the `id` of one of the input's `options` |
| `why` | Optional: one line for the record, at most 500 characters |
| `at` | When the person answered, as they claim it, in the form of `expires` |

**The signature** is over the answer file's bytes, made by `ssh-keygen -Y sign -n agent-neuron-approval -f <key>
<answer>`, which writes `<answer>.sig`. The namespace keeps a signature made for something else from passing.

**The grants** (Appendix D) gain `keys` on a person: a list of SSH public keys, each as its `.pub` file has it.

**In the folder** a question is `<id>.ask.json`, where `id` is the SHA-256 of the question without its `expires`, and an
answer is `<id>.<who>.answer.json` with its signature beside it. The run keeps the bytes of its questions itself and
judges an answer against those, so a question rewritten in the folder is one nobody can answer. An answer is looked at
once both its files are there, and again when they change; a refused one leaves the question waiting. The first that
holds is taken, and later ones are refused.

**How a question stands** is `<id>.status.json`, written by the run when an answer is refused and when the question
closes: `status` (`waiting`, `answered`, `withdrawn` or `timed-out`), `by` when it was answered, and `refused`, a list of
`{file, answer, why}` where `answer` is the digest of the refused file. It is news for the approvers' pages. Nothing signs
it and the run never reads it.

**An approver's page** is the page of Appendix D on the approver's own computer, 127.0.0.1 only. It shows the open
questions addressed to its person, and with each the whole of what a signature covers, since the page's usual form
leaves some fields of the input out.

**A restart.** With `run ... --asks <folder> --run-file <file>` the file keeps the run's name and a line for each
question asked, taken, used and closed. A run started again with it begins from its inputs. A question it asks again
that is still open is the same file with the same `expires`, and an answer that came meanwhile is taken. The file is the
run's own and does not go in the shared folder: it holds the answers taken, each with its signature.

An answer is **used up** when an effect (11) it can lead to starts, or when it leaves the run as the answer of a neuron
with no link out; that is noted before either happens. Until then a run started again takes the same answer, checked
against the grants anew, so that a person whose approval led only to the next person's question is not asked twice.
After it, the question is asked anew, with `again`, so no answer lets something happen twice. An effect uses up every
answer in the run that can lead to it, another trace's included: that person may be asked once more after a restart.
So with a run file only `human` neurons may stand between a signed answer and an effect, and the engine refuses the run
when anything else that is not an effect can follow one ([decision 0046](decisions/0046-an-approval-that-outlives-a-restart.md)).
It also refuses a run file with a signed answer inside a composed neuron or a team, for now: what such an answer leads to is partly in another file.

**A neuron granted to anyone with `keys` takes signed answers only.** Its items are on the page to read, and no address
answers them, the owner's included.

An answer holds when its signature is by one of the person's `keys`, `ask` is the digest of the ask, `at` is not after
`expires`, the grants let the person answer that neuron and that input (`answerable_by` included), and `kind` fits the
input. That says who answered what. It does not say that the question is still open, that the answer came in time or
that it has not been used before: only the run that asked can know that.
