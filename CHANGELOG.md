# Changelog

One section per release (a tag `v0.N.P` on `main`, [decision 0029](docs/decisions/0029-release-identity.md)).
What each release speaks is in [docs/VERSIONS.md](docs/VERSIONS.md).

## v0.28.0 (2027-01-02)

Specification 1.0; network format 1.1; trace 1; level 1 protocol 1; peer wire 2. 560 fixtures.

A run can have machines of its own, for only as long as it needs them. Nothing changes for a run whose peers file has no `start`.

**A peers file can now start machines that cost money**, and only with `run --start-machines`. Give each machine a way to remove itself: after a crash nobody else does it for you.

- **Machines for one run** ([decision 0052](docs/decisions/0052-machines.md), step 4): beside its `through`, a peer may have a `start` and a `stop` command of yours and an `atMost`. With `run --start-machines` the engine starts
  them before the run and stops them after it, also when it fails or is interrupted. Without the option such a run is refused. An engine from before this refuses such a peers file.
- **`neuron-engine peers stop <file>`** stops what a crash left running.
- `examples/machines` has a script that makes a container for the run, and one that makes a machine at Fly.io. Both were tried, also with the engine killed: the machine removed itself.
- **A second engine, in C++** ([decision 0053](docs/decisions/0053-a-second-engine.md)), checks the fixtures in CI, so that a fixture has to be right for two engines. It starts no programs and is not among the downloads.

## v0.27.0 (2027-01-02)

Specification 1.0; network format 1.1; trace 1; level 1 protocol 1; peer wire 2. 560 fixtures.

A step can run on another machine that you reach with a command, such as `ssh`, and the engine comes ready built
([decision 0052](docs/decisions/0052-machines.md)). Nothing changes for a run without a peers file, or with peers at an address.

**Treat a peers file as you treat a script.** It can now name a command that the engine starts on your computer. Do not run with one you have not read.

- **A peer can be reached through a command**: `"through": ["ssh", "box", "neuron-engine peer --stdio"]` in the peers file, in place of an address and a token.
  The command carries the connection, so SSH, `docker exec` or a cloud's own tool protects it. No port is open, and nothing stays running on the machine when the run ends or is killed.
- **`neuron-engine peers <file>`** asks each peer whether it answers, its version and whether it confines, and runs nothing.
- **`peer --token-file <file>`** keeps the token out of the process list.
- **Ready-built engines** for Mac and Linux, on Intel and ARM, with each release: `curl -fsSL https://github.com/overfocus/agent-neuron/releases/latest/download/install.sh | sh`.
  A machine that runs neurons for you needs that one file, and no Rust.
- **An example and a guide for another machine** ([examples/machines](examples/machines/README.md), `npm run demo:machines`): one step of a network runs in a container, or on a Linux machine of yours over SSH.
- **Seven fixtures more** pin rules of `each`, `effect`, `silence` and level 1 that an engine could break unseen. No rule changed.

## v0.26.0 (2026-12-31)

Specification 1.0; network format 1.1; trace 1; level 1 protocol 1; peer wire 2. 553 fixtures.

A confined program can use any port of this computer, so that a project's tests can start their servers and still be held
([decision 0050](docs/decisions/0050-any-port-of-this-computer.md)).

**On macOS, `--confine` holds a listener's port and not its address.** A step that may `listen` on `localhost` can open its server to your network. This is so in every release since
v0.12.0. Linux is not affected. Treat such a step as reachable from your network. From this release the engine says so when the run starts. The Mac's sandbox offers no way to close it
([issue 152](https://github.com/overfocus/agent-neuron/issues/152)).

- **Any port of this computer.** In a `may`, `connect` and `listen` take `localhost:*` or `127.0.0.1:*`. With any other host `*` is refused. An engine from before this release
  refuses such a file. The format's version does not change: no field is new.
- **On Linux**, a held server that names no address is put on `127.0.0.1` under such a grant, and not refused.
- **A held program finds `localhost` by its name** on macOS: it may read `/etc/hosts`.
- **An example of a memory** ([examples/memory](examples/memory/README.md), `npm run demo:memory`): what one run is told, the next one knows, once a person has said yes. One step may write it, and
  `--confine` holds the others away from it. The engine is unchanged.

## v0.25.0 (2026-12-31)

Specification 1.0; network format 1.1; trace 1; level 1 protocol 1; peer wire 2. 549 fixtures.

A run can tell somebody that it needs them, through any program or web address; a person can approve a team's plan; and you can say who answers inside a team
([decision 0051](docs/decisions/0051-reaching-people.md)). Nothing changes for a run that uses none of it, but for a `desk owner:` line in a run with grants.

- **Notices: `run --notify <neuron file>`.** The program or web address the file names is told that a question opened, still waits or closed, and that the run ended. The engine knows no app.
  A notice leaves out what the question says, unless `--notify-text` is given, and never has the page's address. A notifier that fails or hangs does not hold up the run.
  Two examples are in [examples/notify](examples/notify/README.md).
- **Notices for an approver: `desk --notify <neuron file>`** does the same on their own computer, for each question in the folder that waits for them.
- **A person can approve a plan.** A `human` neuron may stand right before a team: the team takes the text that a yes sends on. The desk's page shows the plan as steps, with the helper of each.
- **Grants reach inside.** `answers` may name a person in a composed file or on a team's list by the path the page shows (`box/who`, `team/legal`). A run with grants says on stderr whom
  nobody was granted (`desk owner:`). A key on such a person does not go with `--run-file` yet.

## v0.24.0 (2026-12-31)

Specification 1.0; network format 1.1, up from 0.16; trace 1; level 1 protocol 1; peer wire 2. 548 fixtures.

The specification is no longer a draft, limits hold on Linux and on other machines, a budget can count what was really spent, and a team can be made during a run.

**Update if you use `--confine`.** In every earlier release that has it, a program that was missing when a confined run started, and that another neuron put there during the run, ran
held to nothing. It is not started now.

- **The specification is 1.0** ([decision 0048](docs/decisions/0048-version-1-0.md)). A network file that is valid stays valid and means the same in every 1.N. Files that say `0` or
  `"0.N"` keep working unchanged. An engine from before this release refuses `"1.0"`. The engine itself stays at 0.x: its commands may still change.
- **`run --confine` works on Linux** ([decision 0047](docs/decisions/0047-limits-that-hold.md)), with nothing to install and no root. It needs kernel 6.12 or newer and refuses an older one. There,
  a file or folder that a `may` names must exist before the run, and a program can start only programs it may read.
- **Confinement reaches other machines.** `peer --confine <file>` holds every program the peer starts, and `run --confine` now goes with `--peers`: the run is refused before anything starts if a peer
  does not confine or cannot hold one of its programs. A peer takes the caller's word for what a program may touch, so its token is still worth guarding.
- **What a call really used** (0047, format 0.17). With `"claims": true` on its entry, a `run` program may write `{"cents":127}` to descriptor 3 and a `serve` program may add `used` to its
  reply. The rest of the reservation goes back to the budget; more than was reserved comes out of what is left. A peer from before this release refuses such a call: update it.
- **A team made during a run** ([decision 0049](docs/decisions/0049-a-team-made-during-a-run.md), SPEC 2.12, format 1.1). A `network` neuron may take its file from its input: a plan that arranges helpers
  from a list you approved. It can add no program, permission or money, and a plan that breaks a rule fails with the new code `plan` before anything starts.

## v0.23.0 (2026-12-29)

Format minor 0.16, unchanged; trace 1; level 1 protocol 1; peer wire 2. 506 fixtures, unchanged.

A signed approval now outlives a restart ([decision 0046](docs/decisions/0046-an-approval-that-outlives-a-restart.md)).

**Before you update, if you use `run --run-file`:** a run is now refused when a neuron that is neither a person nor an effect can follow a
signed answer. The engine names it. Give that neuron `"effect": true`, or run without `--run-file`. Every other run starts as it did on v0.22.2.

- **Two approvals in a row.** After a restart, a person whose answer had led only to the next person's question is not asked again. An answer
  is used up when an effect it can lead to starts, or when it leaves the run as a final answer, and that is on the disk first, so nothing
  happens twice on one approval. A kept answer's signature is checked again against the grants.
- **It may ask once more than needed.** An effect uses up every answer in the run that can lead to it, another trace's included.
- **`examples/approval/keep.mjs`** stands in front of a `run` program and keeps its replies. Without it, a model asked again after a
  restart words its reply differently, and the signed answer no longer fits the question.
- **The run file** holds the signed answers now, so keep it to yourself. A file from an older engine is read as before. An older engine refuses
  one that has such an answer in it.
- SPEC Appendix F (informative) says all this. No rule of the format changed.

## v0.22.2 (2026-12-28)

Format minor 0.16, unchanged; trace 1; level 1 protocol 1; peer wire 2. 506 fixtures, unchanged.

A fix for the page where people answer. A network that ran on v0.22.1 runs as before.

- **The desk page keeps trying** (#112). Before, one request that failed stopped it for good, and with questions on the page
  it did not say so. Now it says that the desk is not answering and goes on by itself when it is back. After ten failures
  in a row it stops, and says that too. An answer you have typed and not sent stays in its box, and each answer you give no longer
  starts another round of requests. The page of `desk --as`, for signed approvals, has the same script and the same fix.
- **[Decision 0045](docs/decisions/0045-a-link-for-when-a-call-fails.md)**: a link for when a call fails is decided, and not built yet.

## v0.22.1 (2026-12-27)

Format minor 0.16, unchanged; trace 1; level 1 protocol 1; peer wire 2. 506 fixtures (1 new, in `threshold`; no rule changed).

A fix for whoever keeps an MCP server's key in a `.env` file. A network that ran on v0.22.0 runs as before.

- **The warning about a key that goes over plain `http`** now comes also when the key or the address is in the neuron's
  settings file. v0.22.0 looked only at the engine's own environment, and said nothing. If you use `--bearer-env` with an
  `http://` server on another machine and a `.env` file, its key has crossed the network in the clear: use `https`, and
  consider a new key. A neuron placed on a peer is still not warned about.
- **SPEC 5.2 says that an input left over by a `threshold` can count in the next round** of a loop, and how to keep rounds
  apart. It was so before.
- CI runs once for each pull request, on Linux; macOS is out for now.

## v0.22.0 (2026-12-26)

Format minor 0.16, unchanged; trace 1; level 1 protocol 1; peer wire 2. 505 fixtures, unchanged.

A network can use the tools of an MCP server, and reach `https`. A network that ran on v0.21.0 runs as before.

- **`neuron-engine mcp-neuron`** ([decision 0043](docs/decisions/0043-a-neuron-that-calls-an-mcp-server.md)): a neuron that
  calls the tools of one MCP server, on stdio or over HTTP. A network names it as a `serve` command, with each tool
  it may call and the name of the variable that holds its key.
- **`https`** ([decision 0044](docs/decisions/0044-https-through-curl.md)), for `http` neurons and `mcp-neuron`, through the
  system's `curl`: the engine still has no dependency. A network that needs it is refused where there is no `curl`. A key that
  `mcp-neuron` would send over plain HTTP to another machine is warned about.
- **A neuron that says why it cannot start is quoted.** An `error` without `re` as the first line was reported as
  "the first line is not a ready object".

## v0.21.0 (2026-12-25)

Format minor 0.16 (`silence`); trace 1; level 1 protocol 1; peer wire 2. 505 fixtures (18 new, in `silence/`).

Work that takes longer than an hour ([decision 0042](docs/decisions/0042-work-that-takes-longer-than-an-hour.md)).
Defaults do not change, and a network without `silence` runs as before.

- **`silence`, on a `serve` neuron**: the longest its process may leave the engine without an answer. The neuron is
  pinged while it works too, and any message it writes is a sign of life, so a hung program is found in seconds
  whatever its `timeout`.
- **Longer calls**: up to a week on `serve` with `silence` and on `network`, a day on `run` and `http`. `serve`
  without `silence` stays at an hour, and `human` at a day. `within` may be a week.
- **Peers**: a worker says the longest call it runs. A call of more than an hour is not sent to a worker of an earlier
  release, which would cut it short: it fails at once, never started. Update the workers first.

## v0.20.4 (2026-12-24)

Format minor 0.15, unchanged; trace 1; level 1 protocol 1; peer wire 2. 486 fixtures, unchanged.

- **A live run no longer dies after a peer comes back.** An input that waited for a `serve` on a peer that was away,
  and was answered once it was back, left a timer behind; when it went off, the engine looked up a record that a live
  run (`--inputs -`) had let go, and panicked. In releases since v0.18.0.
- **The approver's page says when a question has expired by its own computer's clock**, and opens it again when the
  clock is put right. It used to leave the question out, so with a clock two hours fast the page was empty.

## v0.20.3 (2026-12-23)

Format minor 0.15, unchanged; trace 1; level 1 protocol 1; peer wire 2. 486 fixtures, unchanged.

Approvals across machines and networks ([decision 0040](docs/decisions/0040-approvals-across-machines.md), SPEC
Appendix F). An approval is a signed statement by a named person about one exact question. A run without the
new flags is as it was.

- **`run --grants <json> --asks <folder>`**: a person in the grants may have `keys` (SSH public keys). A human neuron
  granted to anyone with keys takes signed answers only: its questions are files in the folder, a signed answer that
  arrives there releases it, and no address of the page answers it.
- **`neuron-engine desk --asks <folder> --as <person> --key <file>`**: the approver's page, on their own computer.
- **`run ... --run-file <file>`**: a run started again with it finds its open questions, takes the answers that came
  meanwhile, and never uses an answer twice.
- **`neuron-engine approval verify <ask> <answer> --grants <json>`**: checks an answer with no run involved.
- Signatures are made and checked by the system's `ssh-keygen`; the engine still has no dependency.
- `npm run demo:approval`, and [examples/approval](examples/approval/README.md) for two computers.

## v0.20.2 (2026-12-21)

Format minor 0.15, unchanged; trace 1; level 1 protocol 1; peer wire 2. 486 fixtures, unchanged.

- **The inspection stream** ([decision 0039](docs/decisions/0039-inspecting-a-composed-neuron.md), SPEC 2.6):
  `run --inspect <instance path> --inspect-stream <path>` writes, for an operator, the events inside the named
  composed neurons (and what is nested in them), each tagged with the `instance` it belongs to. The outer
  trace, the stream, the tallies and the answers are unchanged, and no format moves. A path that names no
  composed instance, or one placed on a peer, refuses the run before it starts.
- **On macOS a program no longer inherits another call's pipe** (issue #116): macOS makes a pipe and marks it
  close-on-exec in two steps, so a program a peer started between them kept another call's input open, and that
  call did not see its input end until the program exited. Starts now take turns on macOS; one that hangs holds
  the others up for a second in all.
- **Peer, serve and clock tests no longer depend on the machine's speed** (issue #106).

## v0.20.1 (2026-12-20)

Format minor 0.15, unchanged; trace 1; level 1 protocol 1; peer wire 2. 486 fixtures, unchanged.

- **A refused thread no longer loses a call's outcome** (issue #111): when the system refused the engine a thread, a
  level 0 or level 1 call could wait for its timeout though its program had finished. Both now take their threads
  before the program starts, so a refusal fails the call at once (`exit 127: the system refused a thread`) with
  nothing run. It took well over 1,000 programs at once to see it on a Mac. Every other thread the engine starts
  (peers, http, MCP, the desk, the proxy, the trace) now decides what a refusal ends.
- **CI passes on macOS again** (issue #110): it runs every test binary after a failure (`--no-fail-fast`), and the
  peer tests with large counts are sized for the macOS runner.
- One new mutant (43 in all), caught.

## v0.20.0 (2026-12-19)

Format minor 0.15, unchanged; trace 1; level 1 protocol 1; peer wire 2. 486 fixtures (six new, one renamed).

- **A group link between two counted entries** ([decision 0037](docs/decisions/0037-a-group-link-between-counted-entries.md),
  SPEC 2.11, issue #102): when both ends have the same `count`, the link pairs copy i with copy i (`deer-3` to
  `grass-3`) and nothing else. Different counts, and a group link from a counted entry to itself, are refused. No new
  field. Engines before this one refuse such a file. The fixture `count/refuses-a-group-link-between-two-counted-entries`
  is now `count/refuses-a-pair-of-counted-entries-of-different-counts`.
- **A network node placed on a peer is not read by the driver**
  ([decision 0038](docs/decisions/0038-a-placed-network-node-is-not-read.md), SPEC 2.6, issue #107): its file stays
  with the peer, and the node's declared `may` and `effect` stand for it. No placeholder file is needed.
- **`neuron-engine check --peers <json>`** skips placed nodes as a run does. Without it, a missing composed file is
  now a warning (an error over MCP, as before); `run` without `--peers` still refuses it.
- **Compressed traces and streams** (issue #109): a `--trace` or `--stream` name ending in `.gz` is written as gzip,
  about 4.8x smaller on a 200-a-side battle's stream, and the engine reads traces in either form.
  `examples/trace/read.mjs` reads both, and a stream cut mid-run up to the cut. The content is unchanged (TRACE.md,
  "Compressed files"). Decision 0030's step 2, the trace that refers instead of copying, is deferred.
- The docs say where `serve` belongs (issue #108): a neuron called many times a second, since each `run` call costs a
  process start and a 100 ms settle.
- Six new mutants (42 in all), each caught.

## v0.19.1 (2026-12-19)

Format minor 0.15, unchanged; trace 1; level 1 protocol 1; peer wire 2. 480 fixtures, unchanged.

- **The journal on the page** ([decision 0036](docs/decisions/0036-the-journal-on-the-page.md)): the page host
  (the engine as WebAssembly) carries a ground between visits. `openPage(..., { journal })` takes the text the page
  stored (`''` or `null` for a new journal), `page.journal()` hands back the whole text to store, or `null` when
  nothing changed, and `carry` opens a second tab read-only: it carries the trail and keeps nothing. The engine
  applies every rule about lines (SPEC 4.5.1, 4.5.2: refusals at open, compaction, the `run` and `ground` lines);
  the page stores. `now` is the run's wall start. SPEC Appendix C only (informative). The seven running journal
  fixtures now run on the page host too, and it refuses the nine that refuse; `npm run engine:page:test` (Node)
  covers a reopen a day later.
- **The page host builds for WebAssembly again** (issue #105): v0.19.0's journal lock used unix-only calls.
  `npm run check` now checks the page host for wasm32 where that target is installed.

## v0.19.0 (2026-12-19)

Format minor 0.15, unchanged: no network file needs a new version. Trace format 1 (one additive header member,
`carried`); level 1 protocol 1; peer wire 2. 480 fixtures (18 new, 17 of them under `spec/fixtures/journal/`).

**The journal** ([decision 0035](docs/decisions/0035-the-journal-for-the-brain.md), decided): a network's
`ground`, its salience trail, can now outlast the run. This is the memory of the brain, many owned vaults
wired as one network (neuron.kevinferron.com/brain).

- **A place is a string** (SPEC 4.5): a deposit may name a place that is no neuron, such as a note's path.
  The engine already did this; one fixture pins it.
- **A carried ground** (SPEC 4.5.1): a run may start from the ground of an earlier one. A carried entry keeps
  ageing by the wall clock across the gap between runs, so a trail left a week ago has faded a week's worth.
  A ground carried from another network `name` or another `evaporate` rate is refused before any process
  starts, as are malformed journals. The trace header says how many places were carried (`carried`).
- **The journal file** (SPEC 4.5.2): `--journal <file>` on `run` and on `peer --network`. Each deposit is
  appended as one line as it happens; a held journal refuses a second engine; a load compacts the file to one
  line per place; a torn last line from a killed run is ignored. A network needs a `name` to keep a journal.
  MCP's `run_network` takes no journal path.
- **A hosted file may declare a `ground`** (answers decision 0020's question 4): a vault run as a peer keeps
  its own salience and its own journal. A file composed inside another network still may not (4.5), so a
  hosted vault's driver keeps a copy that declares none. A hosted file's `exit` deposits like any other reply.
- CONFORMANCE: two fixture fields, `journal` (a carried ground) and `expectJournal` (the lines a run appends).
- Eleven new mutants (36 in all), each caught.

## v0.18.3 (2026-12-18)

Format minor 0.15, unchanged; level 1 protocol 1; peer wire 2. 462 fixtures (2 new). Two things that ran before
are now refused: a network whose composed files nest deeper than 128 (#72), and a grants file with a `$schema`
key (#98). None of the agent-neuron repos has either.

- **Composed files nest at most 128 deep** (issue #72): a long chain of composed files aborted `check` and `run`
  with a stack overflow, and an abort skips `--mount`'s cleanup. A tree deeper than 128, counted along its
  longest path, is refused now: `run` before it starts, `check` with an error at the `network` key that crosses
  the limit. An engine limit, like the JSON nesting limit, not a SPEC rule (rust-engine/README.md).
- **A composition cycle through a file loaded on another path is refused** (found reviewing #72): the outer
  file names `b` and `c`, which name each other. `check` reported it; `run` overflowed the stack planting it.
  It is refused with the cycle message of SPEC 2.6.
- **The desk answers before it wakes the engine** (issue #94): POST /answer wrote its 200 after waking the
  engine, so a run that ended on that answer could exit first and close the person's connection with no
  response. A browser saw a failed request for an answer that was taken. The reply is written first now.
- **The grants file refuses `$schema`** (issue #98): decision 0010 gives it `version` and `people` only, and the
  reader took a `$schema` of any value. It is now a field the grants do not know, like any other.
- **Three engine rules pinned** (issue #99): two fixtures (`ground/select-follows-the-power`,
  `ground/select-inside-a-composed-neuron-forwards-every-link`) and three mutants, each caught; the mutation
  runner can name an engine test for a rule no fixture can reach (an `http` call timed out gets its `cancel`
  note). SPEC 4.5 now says outright what it implied: a reply inside a composed neuron forwards as if no `ground`
  were declared (2.6).

## v0.18.2 (2026-12-18)

Format minor 0.15, unchanged; level 1 protocol 1; peer wire 2. 460 fixtures (4 new). A file or a program's output
that repeats a key in an object is now refused (#96): none of the agent-neuron repos has one, but check yours.

- **A repeated key is not JSON** (issue #96, SPEC 2): an object that names one key twice was read as its
  first, where most other readers (and so a schema validator) keep its last, so `check` passed files the
  published schema refuses. The reader refuses it now, everywhere: a network or neuron file with one is
  refused (`not JSON (the key "version" is repeated at byte 13)`), a program's output with one is `junk`,
  and an input line, a peer message or an MCP request with one is not JSON, as a malformed one is. A file that relied on the first of two keys
  must drop the other. Two fixtures (`json/`); 460 fixtures.

- **A worker whose hosted graph's engine panics ends, for its supervisor to start again** (issue #88): it stayed
  up and listening with the graph's thread gone, so every later call answered "the graph's engine is gone" and
  every injection was dropped without a word. Its programs still end (#85) and the calls it held still fail,
  and then the worker says why on stderr and exits 1. `peer --network <f> --replant` plants the file again in
  the same process instead: a new instance (its serve programs start again), and what was queued goes to it.
  An injection the worker cannot take is said on its stderr.

- **A call costs about half as much, and an `itemsTo` answer no longer costs the square of its items** (the
  page host's swarm, measured with `examples/page_bench.rs`; no behaviour changes, 456 fixtures as before).
  An `each` answer of n items, each with its own `to`, looked every id up along every link and filtered every
  link for every item: now one index of the links a reply. Payloads move from the program's reply to the
  forwards instead of being copied at each step (the call entry, the reply line, `validate_reply`, the
  outcome, the items), an event moves to the stream when the engine keeps no copy, and the trace's 2000-
  character cut no longer writes a payload as JSON to measure it when it is surely shorter (and writes no
  more than the start of one that is longer). At 800 drones, a tenth of a second a tick: 504K instructions a
  call before, 187K now; in the WebAssembly page host under Node, 870 ms of work a second of flight before,
  about 400 now. `stats()` also gives `wakes`, the engine's pending wake-ups.

- **The page host refuses a `pingEvery` under 1 ms**: 0 (or a negative number, NaN or Infinity, which
  became 0) made a `serve` program's ping fall due at the instant it fired, and the page's first `advance`
  never returned. `openPage` now refuses it as `run --ping` does, and the engine takes at least 1.
- **A live run lets go of its process records too** (issue #101): one record per level 0 call was kept for
  the whole run. It now goes, like the work records of v0.18.0, once its work record has and nothing of its
  process is left (no leader, survivor, cap place or live group). The work list's front-dropping list is
  now one type for both.

- **A timed-out call is not reported again when its input goes stale** (issue #79, SPEC 5.4): a call whose
  timeout's `error` was out, but whose program was still being stopped (a level 1 cancel unanswered, a level 0
  program ignoring its term), was also dropped as `replaced`, with a second `cancel` (and `term`). One call
  has one outcome: staleness now leaves it alone. 2 fixtures.

- **The desk's error replies are always JSON** (issue #89): they were built by hand, escaping only a quote, a
  backslash and a line feed, so a tab in an answer's `kind` (or a person's name, or an option) made a 400
  whose body was not JSON, and the desk page showed no message. The JSON writer builds them now.

- **The MCP server survives a stderr it cannot write** (issue #86): its log lines were `eprintln!`, which
  panics when stderr is gone (a closed terminal, a closed pipe), so the server ended with 101, at its start
  or its exit, and a read error on stdin could skip killing an open run's programs. Every line goes through
  `host::say` now, which loses a line it cannot write and changes nothing else.

- **A peer worker survives a stderr it cannot write**, as the MCP server does (#86): its readiness line
  (`listening on ...`) was `eprintln!`, so a worker started with its stderr pipe already closed panicked
  before it listened. Its lines go through `host::say` too.

- **`check` says a bad id once, and nothing else of it** (issue #91): two neurons whose ids were not ids were
  one neuron `""` to the graph checks, which then reported a duplicated link ` -> ` and a cycle without
  `maxHops` the file never wrote; and an entry whose neuron file was refused hid its own bad id. The graph
  now passes over ends already reported, and a refused entry's id is said as an inline neuron's is.

- **A junk line or a desk answer goes before a call's timeout only when it ends that call** (issue #73, SPEC
  6.2 rule 1): read in the timeout's own millisecond, a junk line of a `serve` process with several calls
  running (only a note) went first, and so did the desk's tick when it held an answer to another item. Now
  junk goes first only when exactly one call holds a slot (it fails that call), and the desk only with an
  answer to the call's own item.

## v0.18.1 (2026-12-17)

Format minor 0.15, unchanged; level 1 protocol 1 (`itemsTo` is an optional field); peer wire 2. 456 fixtures (5 new).

- **`itemsTo`: a `to` for each item** (decision 0034, SPEC 3.2 and 4.4; no format minor, level 1 `v` stays 1): a
  level 1 reply on a neuron with `each` may give `"itemsTo"`, one entry per item, each a `to` (counted entries
  included) or `null` for the reply's own routing. A busy neuron sends each item only where it belongs. A
  wrong length, `itemsTo` without `each`, or an entry naming a neuron that is not a link is a `protocol`
  error; an older engine ignores the field. 5 fixtures. A scripted reply's short form (CONFORMANCE 5.1, page.mjs) carries
  `itemsTo` as well as `send` does.

## v0.18.0 (2026-12-17)

Format minor 0.15, unchanged; level 1 protocol 1; peer wire 2. 451 fixtures.

- **The page host** (decision 0033, SPEC Appendix C): the engine in a web page, built as WebAssembly
  (`rust-engine/web/`, `npm run engine:page`; `web/page.mjs` drives it from a page or Node, `npm run
  demo:page`). The page answers the calls of `run` and `serve` neurons; counted entries and the ground run as
  they do anywhere. It refuses `http`, `human`, composed files and shared processes. `tests/page.rs` runs every
  fixture it can host on both hosts and requires the same events. A page is never over, so it lets go of the
  work records of forgotten traces; `page_stats` (`stats()` in page.mjs) shows what it holds.
- **A live run lets go of finished work** (decision 0020, as the page host of decision 0033 does): the work
  records of forgotten traces go while the producer may still inject, so a long `run --inputs -` no longer
  grows by a record per call. A run whose inputs are all known keeps every record until it ends.

## v0.17.0 (2026-12-17)

Format minor 0.15, unchanged; peer wire 2. 451 fixtures (2 new).

- **A reply's `to` may name a counted entry** (SPEC 2.11 and 3.2; no format minor, it is not a file field):
  every copy of it the neuron links to, in link order, each once, with any other ids the `to` names. A nest
  answers `to: ["ants"]` instead of listing every copy; a counted entry none of whose copies is linked is the
  same `protocol` error as a neuron that is not. 2 fixtures.
- **`describe_network` gives the file's `ground`** (SPEC 4.5), every default filled in, so a client ages a
  place's value as the engine does.
- **A program's output is never lost to a late reader** (issue #100): stream readers take what the pipe holds
  when the settle ends, and the outcome (or a serve's down) waits for them; its moment is unchanged.
- **Idle in the tallies** (SPEC 9.2): `run --tally` writes `{"type":"idle","t"}` when a trace's `finished`
  leaves no trace open, once each time the run goes idle. A live run's driver waits for it instead of counting
  open traces itself.

## v0.16.0 (2026-12-17)

Format minor 0.15 (`share`); peer wire 2. 449 fixtures (18 new under `spec/fixtures/share/`).

- **Share** (decision 0030 step 3, SPEC 2.10 and 3.2, format minor 0.15): a `serve` neuron's file may say
  `"share": true`. Every entry of one network that names that file, and every copy of a counted entry that
  does, is then one process: one `hello`, one `ready`, one ping and restart, and the `maxInflight` of its
  `ready` counts calls across all the entries. Each signal line carries `"as"`, the entry's id, and the
  entry's `args` in `"args"` (they are not added to the command); the program keeps a state for each `as`.
  A crash fails every open call of every entry, each as its own error. 1,233 drones can be one process.
  Entries sharing a process must agree on `timeout`, `env` and `may` (`check` refuses the one that
  differs); where they run is the peers file's, one process for each place (decision 0032). Without `share`
  nothing changes. Fixtures may say `as` and `args` on a scripted call (CONFORMANCE 5.1).
- **Copies across peers** (decision 0032; no format minor, no fixture): the peers file's `placement` takes a
  counted entry's id (`"d": "b"`, all its copies) and a range of copies (`"d-0..d-249": "b"`, inclusive), as well
  as one copy or a node path. The most specific key wins (copy, range, entry); two ranges that share a copy, a
  reversed range, one that spans two entries, one out of the count and one over an entry that is not counted
  are refused with a message that says which. A shared `serve` file's entries placed apart are now one process
  for each place (each peer, and this machine if any are here), each carrying only its place's entries, with its
  own `maxInflight`, restart and crash; the refusal is gone. A thousand copies over four peers are four keys
  and four connections.
- **The peer wire carries many calls** (decision 0030 step 4, wire version 2; no format minor, no fixture): the
  driver offers `v` 2 and holds one connection to a peer for all its calls, answered in any order, `cancel` by
  id, never more open than the worker's `maxInflight` (its `--at-once`; a worker without it states none and the driver sends everything). A forward to many neurons on
  one peer crosses as `calls` lines of up to 1,024 targets (with a stated `maxInflight`, as places free), and a shared serve's signals of one forward as one `signals` line, each
  delivery still its own call and trace events. A peer that answers only version 1 is driven as before; a version
  2 worker still takes a version 1 driver. 1,000 counted neurons on a peer use one connection. `--version --contract`
  reports wire 2, the highest the engine speaks.
- The neuron file schema's `serve` branch takes a version `"0.N"` as the `run` branch does.

## v0.15.0 (2026-12-16)

Format minor 0.14, unchanged: no network file needs a new version. 431 fixtures.

- **Tallies** (decision 0031 step 4, SPEC 9.2): `run --tally <path> [--tally-every <ms>]` writes, every
  window of the run's clock (a second unless said), one `tally` line for each neuron and link that had
  traffic: counts by event type, error code, drop reason and note, and the least, median and most call
  time. A counted entry's copies are one line with how many had traffic, so a big swarm's tallies stay a
  handful of lines. An observer, worked out from the events after they are written: not in the trace or
  the stream, and the run is the same with it or without. No format version moves.

## v0.14.0 (2026-12-16)

Format minor 0.14. 431 fixtures (19 new under `spec/fixtures/count/`).

- **Count and group** (decision 0031 step 2, SPEC 2.11, format minor 0.14): `"count": n` on a run, serve
  or http entry declares *n* neurons, `<id>-0` ... `<id>-<n-1>`, with `{i}` in the command or URL the
  copy's number; a link with `"group": true` that names the entry is one link per copy. `check` says a
  counted entry's problem once; `describe_network` gives each copy with `copyOf`. One file declares at most
  100,000 copies.
- The schema's entry that names a neuron's file takes `gather` (and `within` with it), as the engine has
  since v0.13.0.

## v0.13.0 (2026-12-16)

Format minor 0.13. 412 fixtures (17 new under `spec/fixtures/gather/`).

- **Gather** (decision 0031 step 1, SPEC 5.5, format minor 0.13): `"gather": true` on a run, serve or
  http neuron holds what its targets send back for each of its answers and gives it to the neuron as one
  call, `{"payload", "inputs", "from"}`, when every target call has ended or at `within`. A return after
  that is dropped, reason `late`. The join for an `each` answer that Appendix B listed. One gather's returns
  never make each other stale, and `gather` sits on an entry that names a neuron's file, as `within` does.

## v0.12.0 (2026-12-16)

The first release with a name.

- **Format minors** (SPEC 2.1.1): a network or neuron file may say `"version": "0.N"`, and is then held to
  the fields of minors up to N. Every field has its minor, from 0.0 (decision 0001) to 0.12 (a link's
  `label`, decision 0026). `0` accepts every field, as before; `0.0` is the number `0` (#97's `version` half).
- **The contract in the binary**: `neuron-engine --version --contract` prints the engine version, commit,
  format, trace, level 1 and wire versions, and the SHA-256 of the SPEC, CONFORMANCE, TRACE and both
  schemas it embeds; MCP's `initialize` carries the same in `serverInfo.contract`. `--version` keeps its
  one line of three words.
- The engine, the package and a trace's `library` field report `0.12.0`, not `0.0.0`.
- **The http client keeps its connections** (decision 0030 step 1): a kept connection per worker, reused
  call after call, instead of a thread and a new connection per call. No call waits for a connection, a
  kept one is checked before use, and an effect call is never sent twice. A thousand calls a second to one
  server no longer run the machine out of local ports.
- A mutation check (`npm run mutants`, #56): 22 deliberate engine bugs, each caught by a fixture.
- 395 conformance fixtures (a `version/` area and two neuron-file fixtures added), 10 probes.
