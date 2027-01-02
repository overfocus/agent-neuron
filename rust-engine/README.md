# agent-neuron engine (Rust)

**Since [decision 0023](../docs/decisions/0023-one-engine.md) (2026-11-12) this is the only engine in the
repository, and the reference.** It began as the second implementation, beside a TypeScript reference engine and a
Python engine that are now deleted. The sections below were written milestone by milestone and keep their dates and
their measurements; where one names the TypeScript or Python engine, `node dist/engine/cli.js` or `py/probes`, it
describes the tree of its day (the probes are in `spec/probes/` now).

This crate is the Rust engine of [`agent-neuron`](../), milestones M0-M3: the
M0 sans-IO conformance core, the process layer (real `run`, the `check`
command, the trace file and the live stream), real `http` neurons and the desk
of M2, and the MCP interface of M3 — a stdio JSON-RPC server speaking Model
Context Protocol's stable core subset. It is written from
[SPEC.md](../docs/SPEC.md), [CONFORMANCE.md](../docs/CONFORMANCE.md),
[spec/network.schema.json](../spec/network.schema.json), the fixtures
themselves and [TRACE.md](../docs/TRACE.md)
(`docs/conformance-python.md`, the Python engine's account, since deleted with it, was an engine's
documentation, not engine source). The TypeScript and Python engines were used
only as black boxes: `node dist/engine/cli.js conform <dir>` and probe fixtures
of my own, written into a scratch directory outside the repository.

## M0 scope (the conformance core, closed)

- `neuron-engine conform <dir> [--only <text>]`, the command-line contract of
  CONFORMANCE 8: one line per fixture, `pass`/`fail` (first difference, two
  more indented lines)/`pending`, a last summary line, exit 0/1/2.
- The engine core of SPEC 4-11 on a virtual clock with scripted programs:
  routing, threshold and staleness, `maxHops`, level 0 and level 1 (with all of
  SPEC 3.2 and 6.1), composed neurons (sealing, scopes per call, 10.5 pools),
  human neurons (the scripted person of CONFORMANCE 5.5), budgets (10), effects
  (11), observers (9), the live stream (9.1) and `finished`.
- `check`-strength validation of network files (the errors of 2.7, needed for
  the refusal fixtures); a file failing them, or a network with an `http`
  neuron, refuses to run.
- Every JSON ingress uses the one parser in `src/json.rs`, with a nesting limit
  of 128 arrays and objects in any combination. A value at the boundary is
  accepted; one container deeper returns a parse error at that container's byte
  offset. The limit covers network and side files, inputs, process and HTTP
  output, MCP and peer wire input, so deeply nested JSON cannot abort the engine
  with a stack overflow. Numbers outside the finite `f64` range are parse errors;
  underflow to zero is accepted, and finite values always write as valid JSON.
  A `\u` escape that is half of a surrogate pair is a parse error too. Composed
  files nest at most 128 deep (`MAX_COMPOSED_DEPTH` in `src/net.rs`), counted
  along the longest path from the outer file, whose direct files are at depth 1:
  `run` refuses a deeper tree before it starts, and `check` reports an error at
  each `network` key that crosses the limit, so a long chain of composed files
  cannot abort the engine either (#72). `run` also refuses a composition cycle
  that closes through a file already loaded on another path (2.6).
  Apart from
  these limits the parser takes the grammar of RFC 8259, with only JSON's own
  whitespace around a value.

## M1 — the process layer

- `neuron-engine run <file> --inputs <jsonl> [--trace <out.json>]
  [--stream <path>] [--ping <ms>] [--peers <json>] [--at-once <n>]` (SPEC 9.1's command form): the producer's
  injections at their `at` ms from time zero (the instant the last serve
  program said ready, CONFORMANCE 4.2's real analogue), the answers of the
  neurons with no outgoing links on stdout, one per line. Exit 1 on a run the
  engine refused; the streams and traces are written even in that case only
  when the run had events to report. Exit 1 too when the answers, the trace
  or the result could not be written; the run's mounts are torn down all the
  same. A live run (`--inputs -`) is the exception: an answer nobody reads is
  dropped and the run goes on, its stream the record.
- The trace file (`--trace <out.json>`), format v1 per
  [TRACE.md](../docs/TRACE.md): the header (`format`, `version`, `library`,
  `engine` = `agent-neuron-rust`, the `demo` name, `ids`, `neurons`, `links`)
  and the events, one value per line inside. The `run` self-checks after
  writing: the header's `ids` and the events read back from the file are the
  writer's own, and (with a stream) the stream's lines are the same events in
  the same order — P2's gate.
- The header's `ids` field, written on every trace this engine writes (the
  MCP `keep_trace` route and `run` share the one trace builder): an object
  `{ "signal": <scheme>, "trace": <scheme> }` after `engine`, the ids scheme
  of the file's events under the format's two id kinds (`signal` ids,
  `trace` ids), so the header declares the file's ids as it declares its
  neurons and links up front, while TRACE.md's own rule stands: the ids
  themselves are opaque strings, compared, never parsed. This engine writes
  `"run-numbered"` for both kinds — its ids are the run's own sequential
  decimal numbers, 1, 2, 3, ... from the one counter the whole run draws on,
  in the order signals exist, a chain's `trace` id its first signal's id;
  ids never reach a program (SPEC 11.1), and inner signals are sealed
  (SPEC 2.6), so the file's ids name nothing inside. A v1 reader ignores the
  field, so it stays optional for them (`read_trace` reads a trace without
  one); the engine's two trace routes cannot write a trace without it, and
  both self-checks say so. Interpretation, recorded while the item was open:
  docs/TRACE.md names ids only in its compatibility rules, not as a header
  field, and SPEC 7.1 lists the v1 header without one — the shape above is
  this engine's minimal reading of an optional v1 field, added (not renamed),
  set down here because the trace format's doc lives outside this crate's
  tree; the values name the family's schemes (the TypeScript recorder's ids
  were random UUIDs, the TypeScript reference engine's were numbered per scope: decision
  0001).
- The live stream (`--stream <path>`): a file or a pipe fed one event per line (gzip-compressed when the path
  ends in `.gz`, as is a `--trace` path: `rust-engine/src/gzip.rs`, TRACE.md)
  as they happen, never holding the run up. A pipe with no reader is off,
  with one message on stderr (9.1), and the run is untouched by it. What a
  full pipe does not take is kept and written as the reader resumes, so its
  lines are always whole; a reader that takes nothing for 1 s, has not taken
  the rest 1 s after the run ends, or falls 64 MiB behind is cut off.
  The same holds for a pipe or socket the engine inherits open (`--stream
  >(cmd)` in a shell), whose flags it never changes: others may hold it, and
  what they write can land between the engine's lines, or inside one while the
  pipe is full. When it is the run's own stdout or stderr
  (`--stream /dev/stdout | consumer`), what the run says is mixed in between
  the events, each line whole. The run's own output still waits for a reader
  that stopped, and the stream fills the pipe they share: one that never
  resumes keeps the run from exiting and, on stdout, from writing its trace.
  A write that fails (a full disk) ends the stream, not the run, with one
  message on stderr and the reason; a reader that closes its end gets none.
- The inspection stream (`--inspect <instance path>`, given once for each path, with `--inspect-stream <path>`,
  SPEC 2.6, decision 0039): the events of the inside of the named composed neurons and of everything nested in
  them, one per line as the engine builds them, each with an added `"instance"` (their instance path). A file or
  a pipe, gzip for `.gz`, failing open, as `--stream`. Only the operator's file has them: the outer trace, the
  stream, the tallies and the answers are as they are without it. An unknown path, a composed neuron placed on a
  peer, or one flag without the other refuses the run before it starts. The `exit`'s reply is the composed
  neuron's own reply, in the outer trace, and is not an inner event.
- Tallies (`--tally <path>`, `--tally-every <ms>`, SPEC 9.2, decision 0031 step 4): for watching a big run,
  one line a window (a second unless said, a day at most) for each neuron and link that had traffic: counts
  by event type, error code, drop reason and note, and the least, median and most call time. A counted
  entry's copies are one line, with how many had traffic, so 1,233 drones are one neuron `d` and the links
  `world`-`d` and `d`-`world`. Worked out from the events after they are written (`src/tally.rs`), to a
  file or a pipe of its own, never the trace or the stream (one path for both is refused). It fails open as
  the stream does, and its messages call it "the tally stream". A window is written when the first event
  of a later one is, or when the run ends: a live run that goes quiet holds its last window back, and a
  signal (Ctrl-C) ends the run without it. A call that ends with no event of its own (an input a threshold
  or gather call held) is let go of when its trace finishes, or after a minute. A live run still needs
  its `--stream` open: the tallies alone keep none of its events.
- `neuron-engine check <file> [--peers <json>]` (SPEC 2.7; `--peers` skips a `network` node the placement puts on a peer, and without it a composed file that is not there is a warning, decision 0038): the closed schema's errors
  (duplicate ids, a link naming an unknown id with the nearest-id suggestion,
  a duplicated link, a link into a source, the composed-file rules —
  missing/invalid file, entry/exit pairing and existence, a source inside, an
  exit with outgoing links, a composed neuron that states `effect` over a file with
  none or leaves it out over a file with one), a cycle in which
  no neuron has `maxHops`, the budget rules (whole numbers 0..2^53-1, a cost
  unit the file's budget lacks, an empty `budget` or `cost`, a budget
  demanding a cost on every non-source, composed included), and the warnings
  (a cost above the file's ceiling, a composed file whose neurons cost a unit
  the declaring cost does not name — 10.5 —, an executable not findable on
  `PATH`, an `http` neuron: a warning here, a refusal to run). Exit 1 on any
  error, 0 with none, 2 for usage and for a file that cannot be read. Every
  composed file is checked, relative to the file that declares the neuron
  (2.4); a tree that loops back on itself is visited once.
- The real host (`host.rs`), std library plus `kill`, `pipe`, `read`,
  `signal` and `write` (extern "C", POSIX): one process per call in its own
  process group (`process_group(0)`), one JSON value to stdin then closed
  (never a blocking step: the write happens in a thread of its own), the 1 MiB cap on a level 0 output and on a
  level 1 line, every thread of a call taken before its program starts (a thread
  the system refuses is an `exit 127:` error, with nothing run), one long-lived process per serve
  neuron with slots, the `re` counter, queues, pings and the restart backoff
  of SPEC 3.2 (`f` counts: not ready, a life under 1000 ms after ready, or
  killed as hung; a pong or a life of at least 1000 ms that does not end in a
  hang clears it; 5 is failure). SIGTERM to a group, SIGKILL 2 s later, with
  the `term`/`kill` notes of 6.3; the notes of a cancelled level 0 call land
  at its timeout. SIGINT, SIGTERM or SIGHUP to the CLI, read through a
  self-pipe, kills every registered group and ends the engine; a SIGHUP that
  was ignored at the start, as under `nohup`, stays ignored. A group stays
  registered until its last member is gone, and only a registered group is
  waited for or signalled: the id of one that ended may be another program's
  by now. A panic in the middle of a run ends the run's programs as well; the
  MCP server answers it as that run's error and goes on. A program being started
  as the engine ends is waited for, up to 2 s, and killed too (one that takes
  longer may be left). What a level 0 program left in its group is killed as
  its call ends, here and on a peer, without a note; a child that should
  outlive the call has to leave the group (`setsid`).

### How to run everything

```sh
cargo fmt --check                                   # max_width 140 (rustfmt.toml)
cargo clippy --all-targets -- -D warnings           # zero
cargo test                                          # all of them; tests/confine.rs needs a Mac, or Linux 6.12
cargo run --manifest-path rust-engine/Cargo.toml -- conform spec/fixtures   # 506, 0, 0
cargo run --manifest-path rust-engine/Cargo.toml -- conform spec/probes     # 10, 0, 0
target/debug/neuron-engine run spec/examples/alerts.network.json --inputs spec/examples/alerts.inputs.jsonl --trace alert.json
target/debug/neuron-engine run spec/examples/alerts-python-serve.network.json --inputs spec/examples/alerts.inputs.jsonl
target/debug/neuron-engine run spec/examples/alerts-budget.network.json --inputs spec/examples/alerts.inputs.jsonl
target/debug/neuron-engine check <file>
target/debug/neuron-engine run <file> --inputs <jsonl> --confine <json>   # every program held to its neuron's `may` (decisions 0018 and 0047, macOS and Linux)
neuron-engine desk --asks <folder> --as <person> --key <file>  # the approver's page (decision 0040)
neuron-engine approval verify <ask> <answer> --grants <json>   # a signed answer, checked with no run (decision 0040, SPEC Appendix F)
neuron-engine --version                             # `neuron-engine <version> <commit>`: the release and the commit it was built from
neuron-engine --version --contract                  # one JSON object: versions, format minor, the SHA-256 of the contract it embeds (decision 0029)
neuron-engine mcp                                   # the M3 server on stdin/stdout
neuron-engine mcp-neuron --tool <name>... (--url <url> | --url-env <NAME> | -- <command>) [--bearer-env <NAME>]  # a neuron: a client of one MCP server
neuron-engine peer --listen 127.0.0.1:7301 --token <hex> [--name b]   # a peer (P0, decision 0013); programs start where it was started
neuron-engine peer --listen 127.0.0.1:7302 --token <hex> --network f.network.json [--peers g.json]  # a peer that is one neuron (P0.5)
neuron-engine peer --stdio                                            # a peer on its own input and output, for a `through` (decision 0052)
neuron-engine peers <peers.json>                                      # who answers, without running anything
cd .. && npm run demo:p2p                            # three peers + a driver, the nested graph demo
```

Results when M1 closed, re-run the commands above to check: `spec/fixtures`
201 passed, 0 failed, 0 pending (the M0 numbers, identical over 5 consecutive
runs, still good); `py/probes` 10 passed, 0 failed; `cargo test` 27 real + 11
check + 1 probe, 0 failed; `cargo fmt --check` clean at `max_width = 140`;
`cargo clippy --all-targets -- -D warnings` clean. The three alert smoke runs
work end to end with written traces and self-checks, and their event counts on
this machine are machine-dependent: the storm's programs are real processes,
and a scheduler that coalesces small timer sleeps (this machine: a 10 ms sleep
at ~45 ms) stretches process starts, so the count of `note term` findings
moves by a handful of events per run (313-319 for the plain alerts network
with the same 40 traces, no errors and no timeouts in any run). The
conformance suites are the deterministic gate; the smoke runs are the
end-to-end one.

## What is deliberately NOT in M1

- The `http://` and human *page* surfaces: these are M2 (the next section);
  at M1 an `http` neuron refused to run and `run` refused a file with a
  `human` neuron in it ("no desk for a person").
- Windows: the process layer is POSIX. The engine's platform list in
  `signal_name` covers darwin and linux.

## M2 — `http` neurons and the desk

### The `http` kind, real

- `src/http.rs`: a std-only HTTP/1.1 client. It POSTs the 3.1 input value
  (the bare payload, or `{"payload", "inputs"}` above 1) as
  `application/json`, reads `Content-Length`, `chunked` and EOF bodies with
  the 1 MiB cap, follows no redirect (3.3), and authenticates with nothing.
- 3.3's outcomes: 2xx with a JSON body is an answer (the reply keeps its
  whole shape in the engine's accounting; the trace cuts over 2000
  characters, TRACE.md); 204 and an empty 2xx body are quiet; a non-2xx
  status, a connection failure, or a non-JSON body is an error, code `http`;
  the failures read as one `http:` prefix whatever the errno.
- Cancel ends the socket at once (`shutdown` both ways) — staleness and
  timeout both. The client reports nothing at the call's own deadline (a
  socket wait that runs out there is the engine's timeout, not an `http`
  error), and a reply read at the timeout's instant is in time (6.2 rule 7).
- **Connections are kept** ([decision 0030](../docs/decisions/0030-many-calls-few-connections.md)
  step 1): per host and port, a worker thread per kept keep-alive connection.
  A call takes an idle one or opens a new one, never waits (SPEC 2.4). A
  connection is kept after a `Content-Length`, a 204 with no body or a chunked
  body read through its trailers, unless it said `Connection: close` or was
  HTTP/1.0; a cancelled call's connection is closed. A kept connection is
  peeked before use and dropped if the server closed it or sent something
  unasked. A request that still failed on a kept connection before any byte of
  a response is sent once more on a new one, only without `effect` (11.3).
- **`https://` goes through the system's `curl`** (`src/curl.rs`, decision
  0044), one process a call: a std-only crate has no TLS. The request goes in
  on its standard input, so no key or body is on a command line. Without a
  `curl` that speaks `https` the run is refused at plant time.
- `check` keeps its `http` warning (2.7's table; an engine cannot reach the
  network without asking for it), and `run` now RUNS it — the M2 choice,
  where the TypeScript reference engine of the day refused.
- Covered by `tests/http.rs` (11): answers, quiet, errors, refusal,
  timeout/error and timeout/`unknown` for an effect, staleness cancel with
  the late reply discarded, the threshold body shape, a composed instance,
  and a no-link neuron's answer on stdout.

### The desk: `human` neurons run for real

- `src/desk.rs`: one page per run (Appendix D), bound to 127.0.0.1 only, a
  random 128-bit token (checked in constant time everywhere), exact `Host`
  and `Origin`, a nonce CSP with no outside request, every payload value
  rendered as text. The address line `desk: <url>` goes to stderr.
- The API behind the page: `GET /?token=…` (the page, its script inline and
  nonced), `GET /state` (the items in ask order with their instance paths,
  titles, notes and statuses — `waiting`, `withdrawn`, `timed-out`,
  `answered` — and the run's `over`), `POST /answer` (`approve` sends
  `proposal`, else a string input, else the input as JSON text; `edit`
  sends the person's text, an empty one refused 400; `no` sends quiet).
- What a *host* recording a run needs, which the page itself never reads:
  the ask, whole — the state's item carries the `payload` (the input value
  as the engine received it) and its `t`, the run's millisecond at the ask —
  and the answers: the desk closes with the run, so a last answer can only
  be read live, and every accepted answer lands as one `desk answer: {item,
  kind, text}` line on the run's stderr at the moment of its POST, as the
  run will carry it (an approve's text is the proposal the engine computed,
  an edit's the person's, a `no`'s empty). The page fields stay as Appendix
  D has them; these ride beside them, and the page is unchanged.
- The page asks for `/state` every 700 ms, one request at a time. A request
  that fails, or takes over 5 s, is tried again, and the page says the desk
  is not answering. It stops when the run is over, when its token is
  refused, or after ten failures in a row, and says which. What a person
  has typed and not sent stays. The desk closes with the run, so at a normal
  end the page mostly sees failures: it says the desk has most likely closed.
  The approver's page (`neuron-engine desk`) is the same page.
- A human neuron inside a composed instance asks on the same page, its item
  named by instance path (`box/who`); `effect` human calls behave as the
  fixtures of M0 prove (a timeout is `unknown`); withdrawn and timed-out
  items refuse answers (410) as Appendix D says.
- The M0 fixtures are unchanged: the virtual host still refuses `human`
  without its scripted person, and `conform` never serves a page.
- Covered by `tests/desk.rs`: the three answers with the page's rules,
  a withdrawn item, a timed-out effect, the credential and path refusals,
  the page's CSP and values-as-text, the composed instance — all driven
  through the API the browser uses, no browser needed — and the host
  surface's ask (the state's `payload` and `t`) and answer (the stderr's
  `desk answer:` line).

### The desk at a table: grants, choices and the record (decision 0010)

- `run … --grants <grants.json>`: `{"version": 0, "people": [{id, name?,
  roles?, answers}]}`, closed; every `answers` entry must be a human neuron
  of the network, or the run is refused before the desk opens. One inside is
  named by its path, `box/who` or `team/legal` (decision 0051). A line `desk
  owner: {neurons}` names those nobody was granted. Each person
  gets a token of their own, printed as `desk person: {id, name, roles,
  url}` after the `desk:` line; the run's token stays the owner's.
- The POST checks the grants: the item's neuron must be granted and the
  ask's `answerable_by` (a role or a list), when present, must name a role
  of the person's; otherwise 403 and a `desk refused: {item, neuron, by,
  why}` line. `desk answer:` carries `by` when the run has grants, and
  `option` and `why` when given.
- `kind: "choose"` answers an ask with `options: [{id, label?, text?}]`: the
  reply is the option's `text`, else its `id`. `why` (one line, at most 500)
  rides on any answer, on the record only — never into the network.
- `/state` adds `record` (every accepted answer: item, neuron, kind, text,
  by?, option?, why?, ms), each item's `yours` and, with grants,
  `answerable_by` (the people who may answer it), plus `me` and `people`
  with each one's waiting count. The page shows the table, the option
  buttons, a why line, other people's items read-only ("waiting on …"), the
  record, and the viewer's waiting count in its title.
- Covered by `tests/desk.rs` (4 more, 16 in all).

### Notices: `run --notify <neuron file> [--notify-text]` (decision 0051)

- `src/notify.rs`: a clerk that turns the desk's news into notices, and a second live engine with the notifier in it. `drop_replies` lets that neuron answer with
  anything. A notice that no attempt took is one `notify failed: {what, item, why}` line.
- `desk --notify` is the same on the approver's machine: `src/approver.rs` tells the clerk when a question in the folder starts or stops waiting for that person.
- Covered by `tests/notify.rs` and `tests/asks.rs`, and the reminder by the unit tests: its shortest wait is 10 minutes.

### A signed answer: `approval verify` (decision 0040, step 1)

- `src/approval.rs`: `approval verify <ask> <answer> --grants <json>` checks an answer made on any machine, with no
  run involved: the signature beside it (`<answer>.sig`) by one of the person's `keys` in the grants, the digest of the
  ask, its expiry, the grants, and that the kind fits the question. The formats are SPEC Appendix F.
- It starts the system's `ssh-keygen` (`-Y verify`); the crate still has no dependency.
- Valid: one JSON line with the `reply` the neuron would send, exit 0. Refused: `refused: <why>` on stderr, exit 1.
  Not checkable: `cannot verify: <why>`, exit 2.
- Covered by `tests/approval.rs`, with real keys made for the test.

### Signed answers in a run: `--asks <folder>` (decision 0040, step 2)

- A human neuron granted to anyone with `keys` takes signed answers only. `src/asks.rs` writes each of its questions to
  the folder; the desk's thread looks there five times a second, checks what arrives as `approval verify` does, and
  releases the neuron. How the folder reaches the approver (a share, a synced folder, a repository) is not the engine's.
- stderr gains `desk ask: {item, neuron, file, expires}` for each question written, `ask` (the digest signed) on
  `desk answer:`, and `file` on `desk refused:`. `/state` gains `signed: true` on such an item and `ask` in the record.
- The run is refused at the start when no answer could ever be taken (the reasons are in the decision).
- Without `--asks` and `keys`, nothing changes.
- Set the neuron's `timeout`: the default is 30 seconds, too short for a person elsewhere (at most a day).
- Covered by `tests/asks.rs`.

### A restart: `--run-file <file>` (decision 0040, step 3)

- With `--asks`, the file keeps the run's name and a line for each question asked, used and closed, each synced before
  what it notes happens. Started again with it, the run begins from its inputs, finds its open questions with the time
  they had left, and takes the answers that came meanwhile. A used answer is never used again: the question is asked
  anew and says why.
- The file is made owner-only, locked while a run has it, and refused inside the `--asks` folder. Without it a restart
  asks everything anew, as before.
- Covered by `tests/asks.rs`, with engines killed while they wait and after they used an answer.

### The approver's page: `neuron-engine desk` (decision 0040, step 4)

- `desk --asks <folder> --as <person> --key <ssh key file>` opens the desk's page on the approver's own machine (its
  address on stderr, 127.0.0.1 only) and runs until it is stopped. `src/approver.rs` reads the folder twice a second,
  shows the open questions addressed to that person with all that a signature covers, signs an answer with
  `ssh-keygen -Y sign` and puts it in the folder.
- The run says in `<id>.status.json` when it refused an answer or closed a question; the page shows it, and a refused
  question can be answered again.
- A question whose time is over by this computer's clock stays on the page and says what the clock shows. It cannot be
  answered, and opens again if the clock is put right.
- Covered by `tests/asks.rs`, a run and a page on one folder.

### Gates measured when M2 closed

- `conform spec/fixtures` 201/0/0 and `conform py/probes` 10/0/0 — unchanged.
- `cargo test`: unit 1, check 11, desk 11, http 11, real 27, all green over
  four consecutive full runs; the http tests are serialized per binary
  (`.cargo/config.toml`: real ports and real deadlines are timing-sensitive,
  and one test at a time keeps them deterministic).
- `cargo fmt --check` and `clippy --all-targets -- -D warnings` clean.
- The three alert smokes still write their traces (324/316/580 events —
  counts vary run to run with the machine's load, as the M1 section notes).

## M3 — the MCP interface (`neuron-engine mcp`)

An MCP server on stdio, `src/mcp.rs`, hand-rolled on `json.rs` and the
standard library: newline-delimited JSON-RPC 2.0, one request per line, one
response per line; logs and diagnostics go to stderr only (stdout is the
protocol, nothing else writes there). It speaks the stable core subset of
Model Context Protocol and nothing beyond it: no sampling, no elicitation, no
prompts, and `conform` and the fixtures are not exposed anywhere on this
surface.

- The handshake: `initialize` answers `{"protocolVersion", "capabilities",
  "serverInfo"}` — the client's version echoed when the server speaks it
  (`2024-11-05` and `2025-06-18`), else the first stable protocol's;
  `capabilities` advertise `{tools: {listChanged: false}, resources:
  {subscribe: true, listChanged: false}}`; `serverInfo` is `{"name":
  "agent-neuron", "version": "<the engine's version>", "contract": {...}}`, the contract being
  `--version --contract`'s object (decision 0029). `notifications/initialized` closes it
  silently; a second `initialize` on the same session is refused. `ping`
  answers `{}` at any time. Protocol errors keep JSON-RPC's semantics:
  malformed JSON is `-32700` (a fresh server survives it), an unknown method
  `-32601`, bad params on the wire `-32600`/`-32602`. Tool failures that are
  the subject's fault — a check that found errors, a refused run, a timed-out
  one — are RESULTS with `isError: true`, not wire errors.
- `tools/list` carries six tools (five at M3; `describe_network` came after), each with its description and a closed
  JSON-schema `inputSchema` (`required` marked, `additionalProperties`:
  false); the schemas are built, not guessed — an unknown field of the
  arguments is refused as the schema promised. `tools/call` answers
  `content` (one text block, the compact JSON of the body, byte-identical to
  it) plus `structuredContent` (the same object); an unknown tool name is a
  protocol error, as the spec's error table has it.
- `check_network {file}` — the `check` command's whole surface (same error
  set, same wordings, positions; one exception: a missing composed file is
  an error here, a warning on the command line without `--peers`, which
  these tools do not take), the file resolved as a path of the
  server's working directory: `{ok, errors, warnings}`, each diagnostic with
  its file, line, column and message. A check with errors is `isError` too:
  the subject is the thing at fault.
- `describe_network {file}` — the shape of a network file tree, for a
  client that draws the network before any traffic: the file is checked
  first (the `check_network` surface: a tree with errors is `isError` with
  `{ok: false, errors, warnings}`), then `{ok: true, warnings, network}`
  where `network` is `{file, name, description, entry?, exit?, budget?,
  neurons, links}` — `file` the name as the caller or the declaring file
  wrote it (never a resolved path), every neuron in the v1 trace's own shape
  (TRACE.md "neurons", built by the one function the trace writer uses),
  plus `effect: true` on a neuron the file declares `effect` (SPEC 11: the
  trace's neuron shape does not carry it, and a drawing needs to mark the
  calls that are never cut) and `at: [x, y, z]` where the file gives one
  (SPEC 2.2, decision 0011), and every link. A composed neuron carries its inner file the same way under
  `network`, resolved against its declaring file's directory as the runner
  resolves it; a file already open further up the tree is marked
  `{file, cycle: true}` instead of described again (`check` passes a
  composed file that composes itself, so the description has to end the loop
  itself). Static only: a run's events never name inner neurons (TRACE.md:
  a composed neuron is one neuron).
- `run_network {file, inputs, timeout_ms? = 60000, cap 600000,
  keep_trace? = false}` — a synchronous run through the engine's real route:
  `{status: "done"|"refused"|"failed", answers, summary, events}` where the
  summary says the whole counts and `events` carries a run's events whole to
  300, else the first 299 plus a `{"truncated": <total>}` marker. A refused
  run (checking included) is `refused` with the engine's refusal wording; the
  deadline reached is `failed` with the reason `timed out at N ms`, and the
  run is torn down by the engine's own end-of-run discipline (stdin closed,
  then the SIGTERM/SIGKILL of 3.2 — the deadline inside the engine loop, so
  the teardown is the one every real run ends with, not a kill from outside).
  `keep_trace` writes a v1 trace (with the P2 self-check, as `run` writes
  its traces) into a temp directory the server manages (removed at the
  server's own exit; a server killed by a signal leaves it to the OS's temp
  cleaning), returned as `{trace_path}` with its trace:// resource. The
  run's events are its facts up to the deadline: an event read at the
  deadline's own instant is past it.
- `start_run` — the same arguments, non-blocking: the run goes in a job's
  own thread; the answer is `{job_id}` at once. `poll_run {job_id,
  wait_ms? = 0, cap 30000}` waits for the end and returns the run result (or
  `{status: "running"}`); an unknown job is `isError`, and a finished one is
  `isError` exactly when `run_network` would say so for the same run: refused,
  timed out, or a kept trace that could not be written (`status: "done"` with
  `trace_error`). The Engine runs two
  jobs' engines at once honestly: the instances are per-job, and the only
  process-wide bits are the live-group registry and the start instant that
  the signal/teardown machinery owns.
- `read_trace {path}` — the records of a v1 trace file: `{header, events}
  from the trace's own readers' wordings; an unknown version or an
  unreadable file is `isError`.
- The resources: `resources/list` shows the four spec resources —
  `spec://SPEC.md`, `spec://CONFORMANCE.md`, `spec://TRACE.md`,
  `spec://network.schema.json` (mime text/markdown or application/json, a
  title each) — plus every job's live `run://{job_id}` (mime
  application/json) and every kept trace's resource
  (`trace://{job_id}`, or `trace://sync/{n}` for a synchronous run's). The
  spec resources are build-embedded (`include_str!`): the text a
  client reads is this public repo's normative text at the build the binary
  came from, byte for byte (`resources/read` equality is a test), and it is
  version-stamped by the binary itself rather than read from a filesystem
  that may have moved on. A job's state is `{job_id, status: "running",
  events_so_far, answers_so_far}` while the run goes and the run's result
  plus its trace path once it ended; jobs live for the server's lifetime —
  nothing is dropped when a result is collected, so a client may read back
  what it saw, and a job the client never collects is dropped only when the
  whole server exits. `resources/subscribe {uri}` stands (unknown uris are
  refused, for a subscription that would never fire is a lie); the updates
  come as `notifications/resources/updated` (params `{uri}`) when a
  subscribed job's state changes — coarse, at most one per second per job
  while it runs, with the run's end announced immediately against the limit
  (it is the one change a subscriber must not miss; a client who misses it
  still has `poll_run`) — and `resources/unsubscribe` takes a subscription
  back off. No list-changed notifications: the capability promises none, and
  none are sent; a new job's resource simply appears from the next list on.
- The two honest exclusions, enforced rather than documented: a network with
  `human` neurons is refused by the run tools — the engine's no-desk route
  refuses at plant with the M1 wording carried by an extra clause (the desk
  is the person's surface, not an MCP surface), because a person answers at
  a desk and an MCP result never holds that page; and a network with an
  `https://` neuron is refused where there is no `curl` (decision 0044). `conform` and the fixtures are not exposed.
- Pointing a client at it: run `neuron-engine mcp` as a child process and
  speak the protocol to its stdin/stdout — the tests do exactly that
  (`tests/mcp.rs`, a subprocess with a buffered reader, no MCP client
  dependency).
- Covered by `tests/mcp.rs` (14): the handshake with both protocol-version
  answers and the second-initialization refusal, ping, unknown method,
  malformed line, tools/list with the inputSchemas, resources/list with the
  four spec resources then a live run's entry, resources/read for every
  embedded text (byte for byte) and the unknown-uri refusals, check_network
  on an example (ok) and on a bad network (errors with file/line/col) and
  the unreadable and no-file refusals, run_network sync (answers, events,
  summary), the three refusals (a failing file, `https://`, the human
  clause), timeout_ms honored, poll_run of an unknown job, start_run +
  poll_run to completion with the live resource's two states and its trace,
  the subscription's announcements, read_trace round trip and its two
  refusals, and the server leaving cleanly when the client closes stdin
  (killing any live group first, and empty of stray stdout lines).

### Gates measured when M3 closed

- `conform spec/fixtures` 201/0/0 and `conform py/probes` 10/0/0 — unchanged.
- `cargo test`: unit 2, check 11, desk 11, http 11, mcp 14, real 27, all
  green (the mcp suite runs its many short servers one at a time with the
  rest, as the crate's config already holds).
- `cargo fmt --check` and `clippy --all-targets -- -D warnings` clean.
- The three alert smokes still write their traces through the unchanged CLI
  (this machine's closing run: 316/316/587 events — counts vary run to run
  with the machine's load, as the M1 section notes).

## P0 — one call on a peer (decision 0013, docs/P2P.md)

The seam of a peer-to-peer run, not yet the protocol: `run --peers <file>` names
the machines that execute some of the network's neurons, and
`neuron-engine peer --listen <addr> --token <hex> [--name <n>]` is the worker, or `peer --stdio` at the
other end of a command ("Reaching a machine through a command", below). `neuron-engine peers <file>` asks each peer
of a peers file who it is, runs nothing, and exits 1 if one does not answer.

- **The peers file** is a side file, as `--grants` is (decision 0010):
  `{version: 0, self?, peers: [{name, address, token}], placement: {key:
  peer name}}`, closed, a key being a node path, a counted entry (`"d"`: all its copies), or a range of
  its copies (`"d-0..d-249"`, inclusive); the most specific key wins (a copy, then a range, then the
  entry), two ranges that share a copy are refused (decision 0032), the token 16 to 128 hex characters compared in constant
  time at the handshake. Errors name the file. A placement that names a neuron
  the network does not declare, or one that is not `run`, `serve` or `network`,
  or a range that is out of the entry's count or over an entry that is not counted,
  refuses the run at the plant. The entries of a shared `serve` file (SPEC 2.10)
  placed apart are one process for each place, not a refusal.
- **The wire** is newline-delimited JSON over TCP: a `hello`, then
  `call` / `done` pairs. Version 1 has one call at a time per connection. Version 2
  (decision 0030, step 4) has many: calls tagged with an id and answered in any order,
  `cancel` a message about an id, the worker's `maxInflight` in its hello answer (`--at-once`; none stated without it, and nothing waits at the driver), and a forward to many neurons on one peer as one `calls` line (at most 1,024 targets; with a stated `maxInflight`, the waiting calls that share an input go out together as places free) (a hosted serve's signals of one
  forward as one `signals` line). The driver offers 2 and speaks 1 to a peer that answers only 1. The call carries
  what the local host would give the program (argv, the `env` names, the one
  stdin value, the timeout), and where it starts (below); the peer executes it with the same
  `host` code (its own process group, the 1 MiB cap, the 100 ms settle) and
  returns the outcome classified — `answer`, `quiet`, `junk`, `exit`, `signal`,
  `overlong` — so 6.1 applies to one machine's program and another's
  identically.
- **The engine's side** is one queue entry (`Ev::L0Done`, reused: a peer's
  outcome is a program's outcome) and one place per call a cancel reaches: the
  socket's shutdown, as the http client's cancel is. A cut call writes `term`,
  asks the peer to stop, and keeps the run open through the 2 s grace, as a
  group's kill does; a peer that cannot be reached fails the call `exit 127`,
  as a missing executable does.
- **A placed program starts in the peer's copy of its directory.** The driver
  sends the way from the network file's directory to the neuron's working
  directory (`agents`, `../shared`, or nothing when they are one), and the
  worker follows it from the directory **it was started in**. So put the same
  tree of files on both machines, refer to neuron files and composed files by
  relative paths, and start the worker where the network file would be (for a
  file hosted with its own `--peers`, where that file would be); the driver's own paths are never sent. Only a `cwd` written
  absolute in the file crosses as it is. A directory that is not there fails
  the call (or the start) as `no working directory <path>`. Update workers with
  the driver: one from before 2026-12-13 cannot start a relative executable
  (`./tool`) in a directory below its own.
- **A quiet connection is not a dead one.** Once the handshake is over (5 s),
  the worker sets no limit on how long a driver may say nothing: an idle
  `serve` goes on, and so does a long call. A driver that closes its
  connection ends what it started on it, and so does one that has stopped
  reading, once a line for it cannot be written. One that vanished
  without a word (asleep, unplugged, its VPN down) is noticed by TCP's own
  keepalive about 30 s after it was last heard, and its call or
  `serve` ends then; a shorter outage goes unnoticed. On a system other than macOS and Linux (x86-64, ARM64) the
  worker does not ask.
- **Reaching a machine through a command** (decision 0052, `src/through.rs`). Instead of `address` and `token`, a peer may have
  `through`, a command whose input and output carry the wire:

  ```json
  { "name": "box", "through": ["ssh", "-o", "BatchMode=yes", "-o", "ServerAliveInterval=10", "box", "cd shop && exec neuron-engine peer --stdio"] }
  ```

  The command protects the connection and says who may use the peer. No port is open, there is no token, and when the connection ends the peer stops its programs and ends.
  - It is started in the peers file's folder, once for each connection: one for all `run` calls and hosted networks, one more for each
    `serve` process, and one for what a confined run asks first. So `--at-once` counts for one connection.
  - It gets 30 s to answer, where an address gets 5. It cannot ask you anything: use keys that an agent holds, and `BatchMode`.
  - What it writes to stderr comes out on the engine's with the peer's name, a repeated line once. When it ends early, the call's error has its status and its last line.
    Anything it prints on stdout before the peer does, such as a login's greeting, breaks the wire, and the error shows it.
  - When its input has ended it has 2 s to end, then gets SIGTERM, and 2 s later SIGKILL, with its process group.
  - A machine that freezes, or a link that goes silent, is for the command to notice: that is what `ServerAliveInterval` does. Without it a call fails at its `timeout`.
  - **A peers file with a `through` is a program you run,** outside `--confine`. Do not run one you have not read.
  - A machine without Rust gets the engine from a release (`install.sh`, in the README). It lands in `~/.local/bin`, which a command over SSH often does not search:
    write `.local/bin/neuron-engine peer --stdio`.
- **A machine for the run only** (decision 0052, `src/machines.rs`). Beside its `through`, a peer may say how its machine is started and stopped, with two commands of yours:

  ```json
  { "name": "big", "start": ["./machine.sh", "start"], "stop": ["./machine.sh", "stop"], "atMost": 7200000, "through": ["./machine.sh", "through"] }
  ```

  - **Only with `run --start-machines`**, since it may cost money. Without it the run is refused. Only machines that the placement uses are started, and only after everything that could refuse the run for
    nothing was checked. A worker with a `--peers` file of its own starts none.
  - **All of them first, side by side**, and each gets 5 minutes to answer after its `start` has ended. If one fails, the others are given up and the run is refused.
  - All three commands run in the peers file's folder with your environment, and get `NEURON_MACHINE` (a name made for this machine: `neuron-` and 12 hex digits), `NEURON_MACHINE_UNTIL` (when it must be gone, in
    seconds since 1970) and `NEURON_MACHINE_AT`: the last line that `start` printed, for example an address. It is empty for `start`, and for the `stop` of a start that failed.
  - **`stop` runs on every way out**: the run is over, failed or refused, or the engine got SIGINT, SIGTERM or SIGHUP. It also runs when `start` failed, which may have made something. It gets 2 minutes and three tries. If all
    fail, the run says that the machine may still be running and exits with 1. So `stop` has to end well when there is nothing to stop, and badly when it cannot know.
  - **`atMost`** (ms, a week at most) counts from before `start`. Then the calls on the machine fail, it is stopped, and the run goes on without it.
  - **The list.** `<peers file>.open/` has a file for each machine, written before `start`. What a crash or `kill -9` leaves is there: `neuron-engine peers <file>` shows it, the next run says it,
    and `neuron-engine peers stop <file>` stops it. It leaves alone what another run is using.
  - **The engine stops nothing while its computer is asleep or off.** Make the machine so that it removes itself at `NEURON_MACHINE_UNTIL`.
- **`peer --token-file <file>`** reads the token from a file. `--token` shows it to everybody on that machine in the process list.
- **A `serve` is back when its peer is.** A peer is *away* when it cannot be
  reached, when it says nothing to a new connection for 5 s (or the neuron's
  `silence`, or its `timeout` without one, if shorter), or when the connection is lost before the program is
  ready. That is not a program that does not start: it does not count towards
  the five failed starts (3.2), nor does a connection lost soon after the
  start. The engine tries again at most 2 s after the last attempt, for as long
  as the run is open. Meanwhile an input waits as long as the neuron's
  `silence` (its `timeout` without one), then fails with code `start`, never started. The program that
  answers afterwards is a new one, without the old one's state. An outage has
  two `restart` notes: the first attempt, and the start that reached the peer.
  While a run is starting, a peer that is away counts as any failed start: the
  neuron's first one refuses the run.
- **A network as one neuron (P0.5).** `--network <file>` makes the peer one
  neuron whose inside is a graph: the call's payload enters the file's `entry`,
  the file's `exit` answers, an inner failure is the composed `inner` error with
  its cause left on the worker's stderr (sealing, 2.6). Placement may name a
  `network` node; the driver then plants no instance for it. The file is instance
  0 of the peer's per-call engine, so its own `--peers` placement works with
  plain neuron ids: a graph hosted by a peer can itself be spread over peers,
  and from outside it is still one neuron. What it does not carry yet: the exit
  reply's `replaces`, the composed `cost` capping the inner budget, and a
  `cancel` message (the socket's shutdown plus the worker's deadline is the
  backstop).
- **Whose timeout it is.** The caller's: it reports a placed call's `timeout` and
  cancels the call. The worker keeps only a backstop 5 s later, for a caller that
  is not heard from, so its own count of the same time is never an `inner` error.
- **How long a call may be.** A worker says the longest call it runs in its hello (`longest`, ms: a week since
  decision 0042). One from before says nothing and cuts a longer call down to an hour, so the caller does not send it
  one: the call fails at once, never started, with both numbers in its message. A placed `serve` has no such limit: its
  caller counts its calls' time, and its pings are lines like any other.
- **What is not placed.** `http` and `human` neurons, and a composed
  node inside another network (an instance is placed whole). The ground does not
  replicate, budgets are the driver's, and quiescence is single-machine. The rest
  is docs/P2P.md's P1-P4.

Gates at P0/P0.5: `cargo test` 103 (peers 10, real 28 — one of the real tests is
the composed-neuron failure this work fixed: a host event that empties a composed
call's inside now runs 2.6 step 3's check, where the real host used to wait for
the composed call's timeout), `cargo fmt --check` and
`clippy --all-targets -- -D warnings` clean, `conform spec/fixtures` 224/0/0 on
five consecutive identical runs and `conform py/probes` 10/0/0, unchanged. The
peers suite proves both claims end to end: a peer's call is the local call event
for event (wall-clock `t` zeroed, ids renormalised by first appearance), a
peer-hosted graph is the local composed neuron answer for answer and event for
event, and a graph spread over two engines answers as a wholly local run does.

## A neuron named by its own file (SPEC 2.10, decision 0019)

`{"id": "a", "neuron": "kit/a.neuron.json"}`: `net.rs` reads the file when it reads the entry
(`neuron_of_file`), checks which side each option is on and that the entry only narrows `timeout`,
`env` and `may`, and hands the rest of the validator the neuron as it would be written inline, its
working directory written whole (the file's relative paths are the file's own). Nothing after the
loader knows the kind: the engine, the trace, the peers and confinement see an ordinary neuron.
Findings are anchored at the entry and name the file. The entry's `args` (decision 0022) are appended
to the file's command there too, where the file is a `run` or `serve` neuron, and are gone from the
neuron handed on; `tests/args.rs` starts real programs that answer with the arguments they received.
Covered by the 22 fixtures of
`spec/fixtures/neuronfile/`, `tests/check.rs` (each refusal's message) and two real-process tests in
`tests/confine.rs`.

## The page host — `rust-engine/web/` (decision 0033)

`Engine::paged(programs, ping_every)` is the scripted host of the fixtures with its script asked for:
a `Programs` (`start(prog, gen)`, `call(prog, input, t)`) answers each call with a call entry of
CONFORMANCE 5.1 as the call starts. Its caller steps it (`advance(t)`: every wake-up due before `t`
ms) and injects into it (`page_inject`), and like a live run it is never over and keeps no events.
It runs `source`, `run` and `serve` neurons, counted entries and the ground; it refuses `http`,
`human`, composed files and shared processes. `rust-engine/web/` builds it as WebAssembly
(`npm run engine:page`, after `rustup target add wasm32-unknown-unknown`), with no dependency and no
bindings, and `web/page.mjs` drives it from a page or Node (`npm run demo:page`). Off unix the library
leaves out what only processes need. `tests/page.rs` runs every fixture the page host can host on
both hosts and requires the same events. Because a page is never over, the page host also lets go of
the work records of forgotten traces (the `Works` list's front, read as done once let go), so its
memory holds what the open traces need however long the page runs; `page_stats` (`stats()` in
`page.mjs`) shows it.

A journal (decision 0036): `openPage`'s `journal` option is the stored text (`''` a new journal), `carry` the same
read-only (a second tab), `now` the wall instant of the run's start (default `Date.now()`); the page steps run time
at the wall's rate and stores `page.journal()`, the whole text, whenever it is not `null`. `page_open_journal` and
`page_journal_text` are the engine's side; `npm run engine:page:test` runs `web/page.test.mjs`.

## A live run — `run --inputs -` (decision 0020, S4a and S4b)

`run <file> --inputs - --stream <path>` takes its injections from standard input as they arrive, one
JSON object per line (`{source, payload, replaces?, budget?}`), and stays up until standard input
closes and nothing is left. Anything that can write a line is a producer.

- **One loop.** On the real host a run and a hosted file are one loop, `Engine::drive`, over one
  step, `Engine::real_step` (S4a, S4d). What differs is a door of three answers: how work arrives
  from outside, which deadline caps a wait, and whether the loop ends when nothing is left. What
  the engine still holds for every neuron at once is listed in decision 0020. An injection is one more host event, `Ev::Inject`, read by a
  thread of its own and stamped when read, so it is injected at that instant; `Ev::InputsClosed` is
  the producer saying it is done (S4b).
- **A hosted file is the same loop, fed by its callers** (S4c, `Engine::serve_calls`). The engine
  of a `peer --network` file lives on a thread of its own; a connection hands it a request and, for
  a call, waits for that call's outcome. Calls from different connections overlap as traces do in a
  run (the lock that made them take turns is gone). A version 1 connection still carries one call at a time (a version 2 connection many: see the wire, below).
  Each call has its own timeout and its own backstop, counted from when it arrives. A request, a
  cancel and a dropped connection each post `Ev::Nudge`, which ends the loop's wait so it looks.
- **The hosted file is the worker's own outer network** (`Engine::plant_hosted`): instance 0, so its
  sources are injected into, its events are the ones reported and its traces finish as a run's do. A
  caller enters through one node the file does not declare (`__call`), a composed neuron whose
  inside is instance 0, alone in an instance that is never reported. So a call is still 2.6's
  composed call and what the caller is told is sealed, while the worker's own stream shows its file
  at work.
- **Called, fed, or both.** A hosted file needs an `entry` and an `exit` to be called, a `source` to
  be fed, and may have both; one with neither is refused when the worker starts, and a `ground` is
  refused. An `inject` line on a connection, `{"type":"inject","source","payload","replaces"?,
  "budget"?}`, is the object a live producer writes on standard input: injected when it is read,
  with no reply, and refused on the worker's stderr (`refused an injection ...`) for the reasons a
  live producer's is. A `call` to a file with no `entry` is answered `inner`.
- **`peer --network <file> --stream <path>`** writes the file's own events as they happen, the lines
  a live run's `--stream` writes; the hosted engine keeps no events and no answers. A call's trace
  starts with a signal from `__call` and ends with a `finished`, like any other.
- **A live run keeps nothing it has reported.** It requires `--stream` and refuses `--trace`: each
  event goes to the stream as it happens and is not kept, and each answer of a neuron with no
  outgoing links is printed on stdout as it happens.
- **A line the engine refuses does not end the run**: not JSON, an `at` (it counts from the start of
  a run, which a live producer cannot know), an unknown source, a key over 256 bytes, a budget the
  file does not allow. One line on stderr, `refused an injection ...`, and the run goes on.
- **The engine forgets a finished trace.** When a trace is finished (SPEC 7.2) and the last of its
  work is done, its signals with their payloads, its pool, its entries in the staleness map and its
  threshold groups go (`Engine::forget`), the inside of its composed calls with them; a hosted call
  is forgotten the same way. Every scan for open work starts at the first record that may still be
  open (`low`), not at the first record. The conformance runner checks it: a fixture fails if the
  engine still holds anything of its traces when the run is over.
- **What a long run still costs.** The work records of forgotten traces go too, as on the page host
  (the `Works` list's front, done and its traces forgotten, read as done and emptied once let go; a
  write to one is counted in `page_stats`'s `ghostWrites`, and the tests require none). Until then a
  record is named by its place in the list, and a late wake-up may still name one. One level 0 process
  record (`l0s`) per call still stays. Before records were let go (Apple M3; 20,000 injections of a
  1 KB payload through one `serve` neuron, not a benchmark) memory grew about 0.33 KB per injection;
  `tests/live.rs` now injects 400 calls and requires fewer than 40 records held at the end.
- Covered by `tests/live.rs`: an answer while standard input is still open and the run waiting
  quietly after it, a `serve` neuron keeping its state across injections, each refusal with the run
  going on, a live key replacing running work, and the flags.

## A cap on programs at once — `--at-once <n>` (decision 0021, L1)

`run <file> --at-once <n>` and `peer --at-once <n>`: at most *n* level 0 programs started by this
engine are on the machine at once, across every neuron. Without the flag there is no cap.

- **Over the cap a call is queued**, in arrival order, and starts when a program ends. Queued is
  level 1's queued (SPEC 3.2): the call has not started, so nothing is reserved from the budget and
  its `timeout` is not counting; a call that goes stale while it waits is dropped as `waiting` and
  its program never starts. Nothing new is reported.
- **A place is held until the program is off the machine**: its exit, or, for a call that was cut,
  the end of its group (the kill after the grace, when it comes to that).
- **What is counted**: local `run` programs. Not `serve` programs (their own `maxInflight`), `http`
  requests, people, or a call placed on a peer, which is the peer's process and the peer's cap.
- **`peer --network <file> --at-once <n>`** gives the cap to the hosted file's engine. A peer that
  runs programs holds it itself, first come first served across its connections. `peer --serve`
  refuses the flag: it has no level 0 programs.
- **A caller's clock does not wait.** The driver's timeout for a placed call starts when the call
  is sent, so time spent waiting for a place at a program worker counts against it; and a caller of
  a hosted file is a composed call, whose timeout has always covered everything inside it.
- A cap that is not an integer of at least 1 is a usage error (exit 2).

## A neuron's own limit — the `maxInflight` option (decision 0021, L2)

`"maxInflight": <n>` on a `run`, `http` or `network` neuron (SPEC 2.4): at most *n* calls of that
neuron at once, the rest waiting in the order they arrived, on the real host and the scripted one
alike. Waiting is level 1's queued, as under the cap.

- **`start_new_call` is the gate**: a neuron whose places are taken queues the call in `waiting`
  (one arrival-ordered list for every neuron); `places` holds the calls that have a place.
- **`place_drain` runs at the end of every step** (SPEC 6.2 rule 9), before `cap_drain`: it gives
  back the places of the calls whose records are done and starts the oldest waiting call whose
  neuron has room, one at a time. On the scripted host it follows `wake_composed_calls`.
- **Both limits**: a call takes its neuron's place first and keeps it while it waits for the
  engine's cap. A placed neuron's limit is held here, by the driver; the worker's `--at-once`
  still counts the process.
- Covered by `spec/fixtures/maxinflight/` (26, on the scripted host), four tests in
  `tests/peers.rs` and one in `tests/http.rs` (real processes and a real request).

## Fan-out — the `each` option (decision 0022, S2)

`"each": true` on a `run`, `serve`, `http` or `network` neuron (SPEC 2.4, 4.4): its answer is a JSON
array, reported once, and each item is forwarded as a signal of its own, in the array's order.

- **`call_replied` is where the array is required**: an answer of an `each` neuron that is not an
  array becomes the failure `output` ("not an array") before anything is reported, whatever the
  kind, so an effect neuron's is `unknown` and an inner `exit`'s is its composed call's `inner`.
- **`forward_answer` loops `forward_one`**, one per item: the targets (a reply's `to`, or one draw of
  the ground per item) and the key are the reply's. `fanning` holds the trace open between items, so
  `finished` cannot come before the last one.
- **One emission**: a keyed signal's `StaleEnt` carries its `emission` (the answer that caused it,
  else itself), and `new_signal` and `stale_and_cut` cut the work of other emissions only.
- No join, no group: an item is a forward like any other from then on.
- Covered by `spec/fixtures/each/` (26, on the scripted host), two tests in `tests/real.rs`, one in
  `tests/http.rs` (an `http` neuron, which no fixture reaches) and one in `tests/check.rs` (each
  refusal on its own rule). Not tested: `each` on a neuron placed on a peer, or on a hosted file.

## Count and group — many alike neurons as one entry (decision 0031, step 2)

`"count": n` on a `run`, `serve` or `http` entry, and `"group": true` on a link that names it (SPEC
2.11): the entry is *n* neurons, `<id>-0` ... `<id>-<n-1>`, and the link one link per copy.

- **Checked as written, expanded when loaded**: `check_text` returns the file as written, with
  `opts.count` and `Link.group`, so `check`'s warnings (which find a neuron's place by its index)
  are said once per entry, " (for each of its N copies)". `net::load`, which `run`, `serve`, the
  conformance runner and MCP all use, calls `expand`: copies in place, `{i}` replaced in the command
  and URL, group links one per copy. Nothing after it knows of `count`.
- **The rules**: `counted_rules` (copy ids are ids and free; no `entry`, `exit` or `deposit.by` names a
  counted entry; at most 100,000 copies in one file) and `check_graph` (a link to a counted entry is a
  group link; one counted end, or two of the same count, paired copy i to copy i, never an entry to itself). A refused `count` is `Some(0)` (still counted, expanded to nothing) and
  a refused `group` is `group_said` without `group`, so each refusal is one error whatever the link
  around it. A counted executable with `{i}` is looked for as copy 0's.
- `Node.copy_of` names the entry; `describe_network` gives it as `copyOf`.
- Covered by `spec/fixtures/count/` (25), four tests in `tests/check.rs` (each refusal on its own rule,
  also beside a plain link; `exit` naming a counted entry; one warning for a thousand copies), one in `tests/real.rs` (`{i}` in a real command) and one in
  `tests/mcp.rs` (describe). Not tested: `count` on an `http` neuron run for real, or on a peer.

## Share — one process for many entries (decision 0030, step 3)

`"share": true` in a `serve` neuron's own file (SPEC 2.10, 3.2, format minor 0.15): every entry of one
network that names the file is one process.

- **Where it is resolved**: not at load, as `count` is. `neuron_of_file` takes `share` out of the file's
  fields and returns it, with the file's canonical path and the entry's `args`, as `Node.share`; the
  entry's `args` are not added to the command. `expand` puts each copy's `{i}` in them. `share_rules`
  (`check`) refuses the entry whose `timeout`, `env` or `may` differs from the first of its file, and a
  counted entry whose command has `{i}`.
- **The engine**: `INode.serve` is the node that runs the neuron's calls, itself or the first entry of the
  instance that names the same file (entries placed on different places are one process each: `plant_net` keys them by file and place, decision 0032). Every
  map and function of a process (`serves`, slots, queue, ping, restart, graces) is keyed by that node, and
  `Engine::srv` turns a call's node into it: the helpers that take a node (`proc_of`, `free_slot_of`,
  `drain_serve`, `l1_write` and the rest) do it themselves, so the process-level code, which already took
  a `server`, is untouched. A signal line adds `as` and `args` for a node with `INode.share`.
- **The scripted host** reads the process's script under the first entry; a call entry's `as` and `args`
  (CONFORMANCE 5.1) match on the line.
- Covered by `spec/fixtures/share/` (19), three tests in `tests/check.rs`, one in `tests/peers.rs` (placed
  apart), two in `tests/real.rs` (a real program counting its `hello`s and seeing one pid, also for the
  copies of a counted entry). Not built: the peer wire's multicast (0030 step 4).

## Gather — the `gather` option (decision 0031, step 1)

`"gather": true` on a `run`, `serve` or `http` neuron, with `within` (SPEC 2.4, 5.5): what the
neurons one of its answers went to send back is held and given to it as one call,
`{"payload", "inputs", "from"}`.

- **An emission is the answer**: `forward_one` registers a `Gather` keyed by the answer's id the
  first time it forwards (the items of an `each` answer share it) and arms `within`; `gather_of` maps
  each forwarded signal to it, and `make_call` counts a target call when a delivery becomes work.
- **A return is found by its cause**: the answer it forwards replied to a signal in `gather_of`, of a
  gather at this neuron. `deliver_to` holds it after the hops check, before threshold; once the gather
  closed (`gather_closed`) it is dropped `late`, phase `waiting`.
- **It closes** when its count of target calls reaches 0 (`set_done` decrements) and their forwards
  have been delivered (`gather_drain` after each delivery pass), or at `within`; the held works that
  are still waiting become one call through threshold's `consume_held`, the last one crossing.
- **One gather's returns are not stale to each other**: `held_in_gather_of` exempts them in both
  staleness cuts (`new_signal` and `stale_and_cut`), so the keyed items of an `each` answer to one
  neuron all reach the call. `gather_drain` loops until nothing is due.
- `forget` drops a trace's gather maps with it; `kept` counts them (each `retain` scans the whole map,
  as the staleness maps' do; to index them by trace is left for 0031's later steps).
- Covered by `spec/fixtures/gather/` (17) and one test in `tests/real.rs` (the level 1 line on the real
  host). Not tested: `gather` on an `http` neuron or on a neuron placed on a peer.

## Retry — the `retry` option (decision 0022, S5)

`"retry": { "times": 2, "wait": 1000 }` on a `run`, `serve`, `http` or `network` neuron (SPEC 2.4): a
call that fails is started again with the same input, at most `times` more times, `wait` ms apart.

- **`emit_failure` is the one place**: every failure of a call is reported there, and
  `arrange_retry` then writes the `retry` note and makes the next attempt, unless the code is
  `budget` or `start`, the call was marked stale, or the attempts are used up.
- **An attempt is a work record of its own** for the same signal (a threshold call's with the same
  inputs), `Queued` until `Wake::Retry` fires `wait` ms later. So it is waiting work with no special
  case: staleness drops it, the trace stays open, and it reserves nothing. When it fires it goes
  through `start_new_call` like a new call: a place under `maxInflight`, the engine's cap, a slot.
- **A retried attempt inside a composed neuron does not mark its call failed**; the last one does.
- **`--result`** reads the note: see above.
- **The entry that names a neuron's file** may state `retry` as `{ "times": n }` only, `n` at most
  the file's; the loader keeps the file's `wait`.
- Covered by `spec/fixtures/retry/` (26, on the scripted host), two tests in `tests/real.rs` (real
  processes, with `--result`) and one in `tests/check.rs` (each refusal on its own rule). Not tested:
  `retry` on an `http` neuron, on a neuron placed on a peer, and in a hosted file; a threshold call
  retried.

## An effect inside a composed file (decision 0022, S3)

A `network` neuron states `"effect": true` exactly when its file has an effect neuron (SPEC 11.5);
`net::effect_fold_error` is the check, beside the `may` fold, in `check` and in every load of a tree.

- **`effect_started` on a composed call's work record** is the one new fact. `effect_begun` sets it
  when a call of an effect neuron starts (the program spawned, the `signal` line written, the question
  on the desk, the request begun), on the composed call that owns it and on every one around that,
  outwards. A call that waits for a slot or a place sets nothing.
- **`cut_work`** cuts a composed effect call while the flag is off, and marks it once it is on.
  **`emit_failure`** makes its failures `unknown` only when it is on.
- **A timeout forces the cut** (`cut_work_how(.., true)`): the started effect calls inside are
  cancelled with the rest, by the same term and kill a staleness cut gives any other program.
- **`exit`'s reply cancels without force**, so a started effect call inside is marked and runs on.
  `held_by_inner_effects` keeps the outer trace from `finished`, and the run from ending, until it is
  over; it reads nothing unless some composed file of the network has an effect neuron.
- **A composed effect neuron placed on a peer** counts as started when it is dispatched: what the
  peer's file has started cannot be seen from here. It is never cut by staleness, and every failure
  after the peer was reached is `unknown`.
- **An inner neuron's answer is never printed.** A neuron of a composed file that is not `exit` and
  has no outgoing links used to put its answer among the run's printed answers; it does not now.
- Covered by 31 fixtures in `spec/fixtures/effect/` (on the scripted host), three tests in
  `tests/real.rs` (real processes: not cut, killed at the timeout, outliving `exit`'s reply) and
  three in `tests/check.rs` (each refusal's message and position). Not tested: a composed effect
  neuron on a peer, an inner effect that is a `serve`, `http` or `human` neuron, and a hosted file.

## Confinement — `run --confine` (decision 0018, S2a and S2b)

`run <file> --confine <confine.json>` starts every `run` and `serve` program of the tree held to its
neuron's `may` (SPEC 2.4): under macOS's `sandbox-exec`, with a profile built from it, and on Linux by the kernel (below). Without the flag
nothing is confined and a run is what it was. `src/confine.rs` builds the profile and `src/proxy.rs`
is the proxy: on macOS the engine swaps the command for the sandbox's at the plant, so the host, the process
groups and the 6.1 failures are untouched.

- **The confine file** is a side file, as `--grants` and `--peers` are: `{"version": 0, "tools":
  [absolute paths]}`, closed. `tools` are the trees this machine keeps its interpreters in; every
  confined program may read them.
- **The baseline** every confined program has: the system's base profile, starting processes and
  signalling the ones it started, metadata of any path, the `tools` trees, the system's TLS
  configuration and trust roots, `/etc/hosts`, and its working directory as a directory and no deeper (it sees
  the names beside it, never their contents).
- **`read` and `write`** entries grant the file or the whole tree they name, relative to the
  neuron's working directory, resolved through symbolic links at the plant. `write` does not
  include `read`.
- **`connect`** to `localhost:P` or `127.0.0.1:P`, and **`listen`** on those or `0.0.0.0:P`, are
  held by port. Any other listen address is refused: the sandbox cannot tell one from another. The port may be `*` with `localhost` and
  `127.0.0.1`: any port of this computer ([decision 0050](../docs/decisions/0050-any-port-of-this-computer.md)). A test that starts a server on a free port and calls it needs it in
  both. **On macOS a `listen` on `localhost` holds the port and not the address**: a server that the program opens on every address, as many do when told none,
  can be reached from other machines. The engine says so on stderr, once for each such neuron, and a peer on its own stderr. On Linux the address is held too.
- **`connect` to a named host** goes through a proxy the engine runs, one loopback listener per
  neuron. The sandbox lets the neuron reach its own proxy and no other port; the proxy opens a way
  out only to a `host:port` the neuron's `may` lists (a `CONNECT` tunnel, so TLS passes through
  unread, or a plain `http://` request sent on by its path), and writes one line on stderr for a
  refusal. Its URL carries a fresh 128-bit per-neuron Basic credential: a direct loopback grant for
  another proxy's port does not lend its hosts, a missing, wrong or borrowed credential is refused
  before any upstream connection, and the authorization header is not forwarded. The program is
  given `HTTP_PROXY`, `HTTPS_PROXY` (both cases) and `NODE_USE_ENV_PROXY=1`; one that ignores them,
  or does not speak HTTP, reaches no named host.
- **On Linux** (`src/hold.rs`, [decision 0047](../docs/decisions/0047-limits-that-hold.md)) no other program is needed, nor root. Landlock holds files and signals. A seccomp
  filter refuses every socket that is not TCP, and stops the program at `connect`, `bind`, `listen`, `chmod` and the setting of file dates; a
  thread of the engine judges its own copy of the call and makes it in the program's place. It is put on between fork and exec, so no process stays
  around the program. It needs **kernel 6.12** (Landlock version 6); an older one, or a container whose kernel has it switched off, is refused.
  Three things differ from macOS: a `read` or `write` entry must exist when the run starts, else the run is refused; the names in
  the working directory are not shown; and a program can start only what it may read. `chown`, extended attributes, setuid bits set by `chmod`,
  System V shared memory, message queues and semaphores, watching files (inotify), and `io_uring` are refused everywhere. Written for arm64 and x86-64.
- **On other machines:** `peer --confine <confine.json>` (any mode) holds what that peer starts, to the `may` that comes with each call, for every
  run that uses it. With `--peers`, a confined run asks each peer first ([docs/P2P.md](../docs/P2P.md)). A named host's proxy runs on the peer and ends
  with the call. Whoever has the peer's token chooses the `may`.
- **It fails closed.** A platform or kernel that cannot hold a program, a `may` entry the sandbox cannot hold, or a peer that does not
  confine or does not answer refuses the run before any process starts. A program missing at the start is never started unheld later in the run (here it is not
  started at all; a peer looks at each call, and holds what it finds).
- A denied operation is the program's own failure (an `exit` error, say); nothing new is reported.
- Covered by `tests/confine.rs` (on both platforms; on Linux with `tests/progs/reach.py`, which tries 39 things a program must not
  manage, first free and then held): each member granting what it names and no more, a
  neuron with no `may`, a child process, a `serve` neuron, the `tools`, a missing executable still
  `exit 127`, the refusals, and the proxy (a listed host both ways a program asks, an unlisted one,
  a program that ignores the proxy, another neuron's proxy without and with a direct loopback grant,
  fresh per-neuron credentials, wrong and borrowed credentials, and credentials absent from traces
  and refusal logs), and any port of this computer (`tests/progs/ports.pl`, free and held). Most of its programs are inline `/bin/sh` scripts, so the tests name no path of the
  machine they run on.

## A neuron's own settings — `.env` beside the file that declares it (decision 0022, S6)

For each name in a neuron's `env`, the program gets the value from `.env` in the directory of the
file that declares the neuron (its own neuron file, or the network file for an inline neuron), and
from the engine's environment only when that file lacks the name (SPEC 2.4). `src/settings.rs`.

- Only listed names are passed; the file wins over the environment; no file is as before.
- A line that is not `NAME=value` refuses the start (`check` and `run`), named by file and line,
  never by its text; so does a file that is there and cannot be read (no permission, a directory, a
  link to nothing, not UTF-8). A neuron that lists no names never has the file read.
- A file hosted by `peer --network` reads the settings beside it, on the peer. **A single program
  placed on a program worker does not get them**: the wire carries names, and the worker fills
  them from its own environment, as before. Open, for the wire's SPEC text.
- Covered by `tests/settings.rs` (8): listed and unlisted names, precedence, no file, two neurons
  with their own files, a `serve` program, a malformed line, a file that cannot
  be read, a file never read.

## A run-level result — `--result <path | ->` (decision 0022, S1)

`run <file> --result <path>` writes one JSON object when the run ends; `--result -` prints it as the
last line of standard output, after the answers. Without the flag nothing is written and the exit
status is as before.

```json
{"network":"name","ok":false,
 "totals":{"traces":2,"answers":1,"errors":1,"unknowns":0,"drops":0,"retried":0},
 "traces":[
  {"trace":"1","source":"s","replaces":"k1","status":"done",
   "answers":[{"neuron":"b","payload":{"got":1}}],"failures":[],"drops":[]},
  {"trace":"2","source":"s","status":"done","answers":[],
   "failures":[{"type":"error","neuron":"a","code":"exit","message":"exit 7: "}],"drops":[]}]}
```

- **It is a reading of the events** and adds nothing to them. `answers` are those of the neurons with
  no outgoing links (SPEC 4.4), each payload whole (an event cuts one at 2000 characters);
  `failures` are the trace's `error` and `unknown` events; `drops` its `drop` events (the neuron,
  the reason, the phase).
- **`ok`** is true when no call ended in an error or an unknown. A drop is not a failure, and neither
  is a failed attempt that `retry` started again (S5): it is listed in `failures` with
  `"retried": true`, counted in `totals.retried`, and left out of `errors` and `unknowns`.
- **With the flag the run exits 3 when `ok` is false.** 1 and 2 keep their meaning (a run that was
  refused, could not start or could not write its output; usage).
- **A live run** (`--inputs -`) keeps nothing, so its result holds `network`, `ok` and `totals` and
  no `traces`.
- Covered by `tests/result.rs` (5), and two tests of `retry` in `tests/real.rs`.

## The journal — `--journal <file>` (decision 0035, SPEC 4.5.1 and 4.5.2)

`run <file> --journal <file>` and `peer --network <file> --journal <file>` keep the ground (SPEC 4.5) between runs.
The network needs a `name` and a `ground`. A file that is missing or empty starts a new journal (the house line, with
a random id); otherwise the file is checked against the network (its `name`, the ground's `evaporate`, the format
version), rewritten as the house and the last line of each place, and its places are carried into the run, aged by
the wall clock across the time since they were written. The run then appends a `run` line at its time zero and a
`ground` line for each deposit, one `write` each, no `fsync`: a killed engine's journal reloads, a power cut's may
not. The file is created owner-only and locked while the engine runs: a second engine on it is refused. A trace of a
run that carried places says how many in its header (`carried`). On a peer, each engine the worker plants reads the
file again, so `--replant` carries what the engine that panicked wrote, and a worker started on a journal its network
does not agree with ends. A file a peer hosts may declare a `ground`, its own, and every reply of it deposits,
`exit`'s too. That takes two copies of the file: the driver's, which names it as a `network` neuron and declares no
ground (4.5 refuses one in a composed file), and the worker's, which declares one. `mcp`'s `run_network` takes no journal (a path in a tool call is a file
written anywhere the server can write), and a run that names none is unchanged. Covered by `spec/fixtures/journal/`
(17, on the scripted host: `expectJournal` reads the lines in memory), `tests/journal.rs` (two real runs a day apart,
a held journal, a killed run, compaction, a missing journal, a journal of another network, a peer), one test in
`tests/peers.rs` and one in `peers.rs` (a replanted graph).

## Where it stands, and the roadmap (2026-11-09)

**Surfaces.** `conform <dir>` (the fixture runner, CONFORMANCE 8); `run <file>`
with `--inputs`, `--trace`, `--stream`, `--tally`, `--tally-every`, `--ping`, `--grants`, `--peers`, `--confine`, `--at-once`, `--journal`, `--result`;
`check <file>` (2.7 errors and warnings, positioned); `mcp` (five tools,
`describe_network`, `spec://` resources, `run://` jobs, stdio JSON-RPC);
`peer --listen` (P0/P0.5: a program worker, or `--network <file>` for a peer that
is one neuron). Inside: level 0 and level 1 with the whole 6.1/6.3 failure and
note surface, `http` (`https` through the system's `curl`), the desk for
`human` neurons (0008/0010), composed neurons with sealing and 10.5 pools,
budgets, effects, observers and the live stream, and the ground (0012).

**Measured on this tree:** `cargo test` 123 (unit 2, check 16, desk 17, http 11,
mcp 22, peers 26, real 29); `cargo fmt --check` and `clippy --all-targets -- -D
warnings` clean; `conform spec/fixtures` 224/0/0 on five consecutive identical
runs; `conform py/probes` 10/0/0. Sizes: 14,599 lines of `src` in 15 files,
5,945 of tests in 6 (`engine.rs` 4927, `peers.rs` 1683, `desk.rs` 1524,
`mcp.rs` 1448, `net.rs` 1298, `host.rs` 975).

**Known gaps, stated plainly.**

- `describe_network` does not carry `ground`: the demos' run manifest loses it.
- The `http` failure row has no fixture (decision 0004).
- Durable state is the ground (`--journal`) and the questions that take signed answers (`--run-file`): any other open hold
  dies with the run.
- No presence event and no quiescence trigger: "the run settled" has no shape.
- Peers carry `run` and `network` nodes only; there is no `cancel` message (the
  socket's shutdown plus the worker's deadline is the backstop); budgets stay
  the driver's; the ground does not replicate; a multi-peer run has no merged
  trace; `check` does not know `--peers`.
- Open SPEC questions that are engine-visible: #24 (both engines disagree on a
  composed exit at its timeout instant), #21, #20, #19, #23, #22, #26, #25, #27,
  #28, #29.
- POSIX only; no TLS. CI (`.github/workflows/check.yml`) runs the whole gate on macOS and
  Linux for every pull request and every push to `dev` or `main`, with Rust pinned there.

**Roadmap.**

0. ~~Merge the peer layer (P0 + P0.5)~~ — merged to `main` 2026-11-09, gated on
   the merged tree.
1. **P1, the call lifecycle across the wire** — *started 2026-11-09*: the
   `cancel` message is built (the peer stops the program and answers; a cut
   writes the same drop/cancel/term notes as a local one and the run is not held
   for the grace) and `effect` on a dead peer is pinned as `unknown`. Still open:
   a peer-hosted `serve` with slots and restarts, budgets with an owner per trace
   (or declared shares), a cancel handle a hosted graph's own engine reads, and
   the graph boundary's `replaces` and composed `cost`. Gate: every 6.1 code
   exercised across the wire; conformance untouched.
2. **P2 — placement is a path** — *built 2026-11-09*: under A the driver routes
every signal, so cross-peer links and cut routing were already true (the demo's
`classify` on west forwards to `review` on east); what was missing is that a
*hosted graph* could not place a node of its own. A placement key is now the
node's path in the tree (`audit`, `review/wrap`), so a graph places a graph of
its own, three engines deep. Still B's, not this step's: peer-numbered ids and a
merged trace, which only matter when no single engine holds the run.
3. **P3, the ground over the wire**: deposits as a folded list, gossip, seeds
   reading the merged trail. Gate: a two-peer colony drawing the same numbers as
   one engine.
4. **P4, quiescence** (issue #30 item 4), now distributed termination detection.
   Gate: a run that ends only when every peer is empty; a silent peer keeps it
   open and then fails honestly.
5. **P5, the contract pass**: decision record, SPEC section, `TRACE.md`'s merged
   reading, a scripted-peer fixture area.

The engine track runs in parallel, from issue #30: durable run state (item 1 —
the keystone under carry-over and async play), who may answer (grants are built,
the org directory is not), presence (item 3). Then the small gaps above:
`describe_network` carrying `ground`, the `http` failure fixture, the SPEC
questions #24/#21/#20/#19.

## Design in one page

`main.rs` (the CLI: discovery, argument, output) and `runner.rs` (the runner of
CONFORMANCE 3-6: the live-stream consumer, the two-run observer rule, message
prefixes, harness and refusal handling) drive `engine.rs`. `engine.rs` is the
whole simulation: one `BinaryHeap` of wake-ups ordered by `(t, set-order)`, so
SPEC 6.2 rule 1 and the fixed points of CONFORMANCE 4.1 fall out of the arm
order; a rule-7 reply wake-up is simply armed before its call's timeout. Every
difference between the virtual host and the real one sits in one `is_real()`
branch. Signals, works (held inputs, queued and running calls), level-0
groups, level-1 processes with their slots and queues, the staleness scopes
(the outer instance is one scope; a composed neuron's inside is a scope per
call) and the per-trace budget pools live in plain vectors and maps. Events
are built as `json::Value`s whose ids are opaque strings; the runner
normalises both event lists by first appearance (CONFORMANCE 3.2) before
comparing. The inside of a composed neuron is simulated honestly but its
events go to a discard buffer (sealing, SPEC 2.6). The real host's loop pumps
a queue of host events stamped when the reader read them, so an event's time
is never later than its own timeout. No external crates: `json.rs` is a
std-only JSON parser/writer with `deep_eq` (`covers` for observer rules),
which is what a `serde`/`serde_json` pair would have done, at about 500 lines
over what `serde_json` costs — this is the honest price of a dependency-free
engine, not golf. `net.rs`'s validators produce positioned findings (a small
scanner walks the raw text's array spans and finds each rule's anchor key), so
`check` reports `file:line:column` where it can, and `load` flattens the same
rules to the strings the runner carries. A rule about a whole file whose key
is absent sits at `1:1`; the columns count characters.

Places where the fixtures pin behaviour beyond the literal text, or did until
the text was settled (issues #22 to #29, marked *in SPEC*), and how this
engine reads it (all checked black-box against the TypeScript engine or taken
from fixtures):

- The restart delay counts from the failure's detection, and a due restart is
  skipped silently when a kill grace is the only thing keeping the run open
  (`failures/l1-process-exits-and-leaves-a-survivor`; a probe against the
  TypeScript engine agreed that the delay does not wait for the grace; the skip
  is *in SPEC* 6.2 rule 6). A run that is starting, a live run and a hosted
  file are open while work may still arrive, so there a restart that falls due
  is made, up to the limit of five failed starts.
- A pong deadline keeps the run open only while other work does: the run-over
  rule does not count it (probe: the TypeScript engine ends the run with a
  pending pong deadline; `CONFORMANCE` 4.1's list of things that keep a run
  open does not include it).
- A cut level 1 call's `commit` lands when its slot frees (probe against the
  TypeScript engine: commit at the reply that frees the slot, not at the cut).
- A cancelled level 1 call's slot and a kill grace keep the run open; restart
  delays and idle pings do not (`runend/` fixtures).
- The `budget:` message is `budget: needs <cost> <unit>, <pool> left`
  (CONFORMANCE 3.4's fixtures pin it); with several short units the first in
  the neuron's cost order is named (*in SPEC* 6.1).
- The trace's `finished` checks run after the stale drops a new signal caused
  and before its own delivery effects (*in SPEC* 6.2 rule 8), and again after a
  reply step's queue drain (`budget/a-cut-call-commits-its-reservation`,
  `budget/a-queued-level-1-call-checks-when-its-slot-frees`, a probe of mine).
- A level 0 cancelled call's group (and the kill grace) keep the run open and
  delay the call's `commit` and the trace's `finished` to the kill
  (`budget/a-cut-call-that-ignores-term-commits-when-killed`).

And the real host's own choices (M1; the SPEC text each stands on is named):

- A call settles 100 ms after its process exits, whatever the exit was
  (decision 0001, Appendix C): the outcome is read whole — an over-long
  output's kill can be seen at all, a survivor's last bytes land in the head.
  The level 1 down-notice rides the same settle, so an exit's last lines are
  read before the crash is reported.
- A program whose group ignores SIGTERM keeps the run open past its term
  (6.2 rule 6): the engine probes the group with `kill(-pgid, 0)` — the
  POSIX way to ask whether a member is still there — and the kill comes
  2000 ms after the term (6.3). The probe is honest and imperfect the same
  way: a member the engine has not reaped yet, or a reparented zombie for a
  moment, reads as a live member, because for an engine whose monitors reap
  what they see that is what "a member" is.
- A command's first argument containing `/` is resolved by the engine against
  the neuron's working directory before the exec, because on darwin the
  spawn's own chdir happens around it (races the exec); a bare name goes to
  `PATH` (2.3). The run command resolves the declaring file's directory
  against the caller's cwd when the file is named bare (2.4).
- The end-of-run teardown polls: stdin is closed everywhere, then the
  engine waits up to 2 s (a serve program's shutdown window, 3.2), SIGTERMs
  what still lives, waits 2 s more, SIGKILLs, and returns when the groups
  are gone or after a bounded last wait. A group that is gone is not waited
  for; a leftover the engine never reported on is stopped silently
  (decision 0001), without the notes 6.3 gives a cancelled call.
- The events of the real host are stamped when the reader read them, so the
  engine's virtual clock and the wall clock cannot disagree about an event's
  order at its own timeout instant: an outcome read in the millisecond of its
  call's timeout goes first (6.2 rule 7). Nothing else does: any other event
  read at a wake-up's instant goes after it, for the wake-up was set before
  (rule 1), and so does the reply of a composed call at its timeout, placed
  on a peer or not (probe p1b).
- `check` positions a rule on the quoted key it names, found in the raw
  text by span; a rule about the whole file whose key is absent (a required
  `neurons`, the cycle, the un-costed budget demand) sits at `1:1`, and the
  position of a warning about a composed file's costs is the declaring
  neuron's `cost` (10.5 names the declaring cost as the thing lacking).
- A missing composed file is an error of the declaring file, at the
  `network` key that names it; the composed file's own errors, when it can
  be read, are its own (each at its own file's positions).

## Size

Lines as committed (`wc -l`), formatted at `max_width = 140`:

| File | Lines |
|---|---|
| `src/json.rs` | 415 |
| `src/net.rs` | 1083 |
| `src/check.rs` | 257 |
| `src/fixture.rs` | 400 |
| `src/engine.rs` | 4182 |
| `src/host.rs` | 953 |
| `src/run.rs` | 168 |
| `src/trace.rs` | 204 |
| `src/runner.rs` | 539 |
| `src/mcp.rs` | 1335 |
| `src/main.rs` | 198 |
| `src/lib.rs` | 15 |
| source total | 11152 |
| `tests/real.rs` | 802 |
| `tests/check.rs` | 493 |
| `tests/desk.rs` | 664 |
| `tests/http.rs` | 394 |
| `tests/mcp.rs` | 927 |

Updated after M3 (`wc -l` of the same files, plus the new ones): `mcp.rs`
(new) 1335, `engine.rs` 4182, `host.rs` 953, `run.rs` 168; tests:
`mcp.rs` (new) 927. Sources 11152, tests 3280 (with the two desk/http test
files of M2 and the probe unit test), 14432 all told.

At P0.5 (`wc -l` of the tree after the ground and the peer layer): sources
13421, tests 4507, 17928 all told. The peer layer is `src/peers.rs` 848 and
`tests/peers.rs` 585; the engine it plugs into is `engine.rs` 4603 (the composed
outcome path, the placed-instance guard, the host-event check), `run.rs` 201,
`main.rs` 202, `lib.rs` 16 (the ground's earlier growth included: `net.rs` 1298,
`trace.rs` 249).

For scale: the TypeScript reference engine (`src/engine/`, deleted by decision 0023) was 1353 by
`wc -l` (decision 0005's table). This crate is larger for the same honest
reasons as at M0 — the std-only JSON layer and the conformance runner — plus
the M1 process layer (host, run, trace, check) and the M3 std-only MCP server
(the whole client side of the protocol: a JSON-RPC frame on the JSON layer,
five tools, the resources and their subscriptions) that a Python or Node
engine would get "for free" from an SDK. None of this is golf.
