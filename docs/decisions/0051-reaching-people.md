# Decision record 0051: reaching people (2026-12-31)

**Status: decided (Kevin, 2026-12-31):** yes to all five questions at the end.

A run can stop and ask a person, however deep the question sits. Three things are missing around that: nothing tells the person, a person cannot approve a plan before its team starts
([decision 0049](0049-a-team-made-during-a-run.md) left this open), and a run cannot say who may answer a question from inside a composed network or a team.

The engine should know that somebody is needed. It should know nothing about the app that tells them.

## Measured (2026-12-31, engine v0.24.0, macOS)

`lead → boss (a person) → team`, with made-up plans, and Approve pressed through the page's own address.

| Case | What happened |
|---|---|
| Approve a plan, the team next | **refused**, code `plan`: Approve sends the plan on as text, and a team wants an object |
| The same, with a small program between them that reads the text as JSON | runs |
| A person inside the team, no grants | asked, as `team/who` |
| Grants that let `ann` answer `team/who` | **the run is refused**: "not a human neuron of the network" |
| Grants that name only `boss`, and a person inside the team | asked, and **only the run's owner can answer** |
| An `http` neuron, against a local server | the server gets the value as it is, `application/json` |

Two more, from the code and the SPEC and not from a run:

- The small program in the second row does not go with `--run-file`: only people may stand between a signed answer and an effect (Appendix F).
- An `http` neuron fails on a 2xx whose body is not JSON (3.3), and it has no way to take its address from a variable.

## A. Notices

```sh
neuron-engine run net.json --inputs in.jsonl --notify tell.neuron.json
```

`--notify` names a neuron file (2.10) of kind `run` or `http`: a program, or a web address. The engine calls it once for each notice, outside the network. Changing apps means changing this
file. The network file says nothing about it, since who is told belongs to a run and not to the work.

**Four notices**, one closed JSON object each:

```json
{ "notice": 1, "what": "asked", "run": "r-1", "network": "release", "item": "i-2", "neuron": "team/legal",
  "description": "Legal reads the text", "to": ["ann"], "until": "2027-01-04T09:00:00Z" }
```

| `what` | When | Adds |
|---|---|---|
| `asked` | a question opens | |
| `reminder` | once, when a quarter of the wait is left, for a wait of 10 minutes or more | |
| `closed` | the question is answered, withdrawn or timed out | `status`, and `by` with grants |
| `ended` | the run is over; it has no `item`, `neuron`, `to` or `until` | `ok`: true or false |

- **`to`** is who may answer, by their `id` in the grants. It is left out without grants. Turning `ann` into an address is the notifier's work.
- **`description`** is the asking neuron's own, from the file.

**What it does not carry.** Not the question's text, unless the run also has `--notify-text`, which adds `title` and `text`. Never the page's address, which holds the token that answers.
A notice often goes to somebody else's server.

**What it cannot do to a run:**

- It is told in a thread of its own, one notice at a time and in order. The run never waits for it, except at the end: up to 10 seconds, so that `ended` can leave.
- Its `timeout` and `retry` are those of its file. When it still fails, stderr has a line `notify failed: {what, item, why}`, and the question stays on the page.
- What it replies is dropped. For `http`, any 2xx is delivered, whatever the body: many webhooks answer with the word `ok`.
- It is not in the trace, and costs nothing from a budget. A run with `--notify` has the trace it would have without.
- With `--confine` it is held to its own `may` like any program.

**Webhook addresses are often secrets**, and an `http` neuron's address stands in its file. So the guide says: keep that file out of the repository, or use a program that takes the address from
a variable named in `env`.

**The approver's own computer.** `neuron-engine desk --asks <folder> --as ann --key <file>` already watches a folder of questions. The same `--notify` there tells Ann on her own machine that
one arrived, with no server between the two.

### Other ways, and why not

| Way | Why not |
|---|---|
| Support for named apps in the engine | Each has its own format, sign-in and changes. The engine would follow them for ever |
| A notifier in the network file | It would have to be wired to every person, and cannot be told that a question closed. It also changes the trace |
| Leave it to who reads stderr | Works today (`desk item:` says a question opened). It has no line for a reminder, and everybody writes the same reader |

## B. Approving a plan

**A team also takes its input as text that holds the same JSON.** One rule in SPEC 2.12, and no option. Then `lead → boss → team` works as drawn:

- *Approve* sends the plan on. *No* is quiet, and the team never starts. *Edit* sends the person's text.
- An edited plan is judged as any other: a person cannot get more past the list than the lead can.
- With a signed answer the plan that runs is the one that was signed, with no program between. For `--run-file` the team has to be marked `effect`, as Appendix F asks of whatever follows
  an approval.
- **The page shows a plan as a plan**: each neuron's id and helper, who follows whom, and the input. The JSON stays there to open. Today a person would read raw JSON, and so would press
  Approve without reading.

The other way is a new kind of answer that passes the input on as it was. It is neater, and it changes what a `human` neuron is (3.4) for every network, to serve one case.

## C. Who may answer inside

**The grants name a person by the path the page shows**: `"answers": ["boss", "team/legal", "box/who"]`.

- For a team, the second part is the name on the approved list and never the plan's id. A lead cannot choose who is asked.
- A path that is no person of the network, its composed files or its helpers' list is refused at the start, as now.
- A person inside whom nobody is granted is the owner's to answer, as now. The run says so in one line at the start, where today it says nothing.
- Signed answers work inside too, with `--asks`. With `--run-file` a key on an inside person is refused at first: what such an answer lets happen lies partly in another file, and the rule of
  decision 0046 looks at one file.
- A `network` neuron placed on a peer is not read by this run, so its people cannot be named.

## What this would not give

- **Answering from a phone or a chat.** Notices go one way. An answer has to prove who gave it, and that needs a record of its own; passkeys are the likely way (0040).
- **Proof that somebody saw it.** Delivered means the notifier took it.
- **Notices from a run that is killed.** `ended` is sent by the engine, so a crash or a power cut is silent. Whatever starts the run has to watch for that.
- **All of the Workshop's notifier.** It also says that checks failed on GitHub, which is no question of a run. It could hand that to the same file, in its own words.

## Order of work, if decided

Each step is useful alone and stops for a yes.

1. **C, the grants**: the smallest, and `to` in a notice depends on it.
2. **B, approving a plan**: SPEC 2.12, fixtures for a plan as text, and the page's view of a plan.
3. **A, `run --notify`**, with two examples: a macOS notification, and a program that posts to a webhook named in a variable. Tests with a local server and with a notifier that fails, hangs or
   is slow.
4. **`desk --notify`**, and the Workshop on the same file.

## Step 1, as built

- `net::is_person` follows a path file by file. The refusal names the form: "one inside is named by its path, as in 'box/who'".
- **`desk owner: {"neurons": [...]}`** on stderr names every person nobody was granted, the network's own included and not only those inside.
- A run file with a key on an inside person is refused before the run file is made.

## Step 2, as built

- **Text that is not such JSON is refused as before**, with the same message. So "use fewer helpers" as an edit ends that call with code `plan`; a lead that should hear it needs a link of its own.
- **The page draws only what it fully knows.** A plan with any other member, a link to nowhere or an id twice is shown as JSON. The team would refuse such a plan, but the person sees it first.
- **The steps are in the order they can start**, not the order the lead wrote them, and the whole JSON is one click away.
- **The network format does not change**: no field is new. An engine of v0.24.0 refuses at the team what this one runs.

## Step 3, as built

- **The notifier is a second engine**, live, with the one neuron in it. So `timeout`, `retry`, `env` and `may` are the ones it has anywhere, and Ctrl-C ends it with the run.
- **One notice at a time, its retries too.** The first version let a retried `asked` arrive after its `closed`. A notifier that is down therefore holds up later notices, never the run.
- **A reply need not be JSON**, from a program either: exit 0 is delivered.
- **`ended` leaves after the answers and the trace are written**, and the 10 seconds count from there. `ok` is false when a call ended in an error or an unknown, as for `--result`.
- **`run`** is the name in a run file or a signed question, and otherwise a random one.
- **`text`** is what Approve would send, at most 2000 characters.
- `serve`, `human`, `each` and a file that is not there refuse the run before the desk opens. A run refused at its start tells nobody.

## Step 4, as built (the desk; the Workshop is later)

- `desk ... --notify <neuron file> [--notify-text]` is told of `asked`, `reminder` and `closed`. There is no `ended`: a folder can hold questions of many runs, and does not say that one is over.
- **`network` and `description` are left out.** The signed question has a digest of its network and no name. `item` is the question's id in the folder, the same when the desk is opened again.
- **A question whose answer the run refused is told again**, for it waits for that person again. An answer counts as given once it is signed and in the folder.
- **Opened again, the desk tells what still waits**, and nothing of what is over or already answered there.
- `--confine` is not on `desk`: the notifier is a program of the person whose machine it is.
- Whoever can write to the folder can have its approver told, as they can already put a question on the page.

## Questions for Kevin

| # | Question | Proposed | Decision |
|---|---|---|---|
| 1 | Is the notifier a neuron file given to the run, with no app known to the engine? | **Yes** | **Yes** (2026-12-31) |
| 2 | Leave the question's text out unless `--notify-text` is given? | **Yes** | **Yes** (2026-12-31) |
| 3 | Notices one way only, and answers from a phone in a later record? | **Yes** | **Yes** (2026-12-31) |
| 4 | May a team take its plan as text, so that a person can stand right before it? | **Yes** | **Yes** (2026-12-31) |
| 5 | Do the grants name inside people by path, with `--run-file` refused for their keys at first? | **Yes** | **Yes** (2026-12-31) |
