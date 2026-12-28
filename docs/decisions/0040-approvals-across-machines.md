# Decision record 0040: approvals across machines and networks (2026-12-23)

**Status: decided (Kevin, 2026-12-23), each question below as proposed. All five steps are built.** Tried on 2026-12-23 between two Linux
containers with nothing in common but SSH: a key with a passphrase, a connection cut while the question waited, the
network's machine killed and started again, somebody else's key, a wrong clock, and step 5's sign-off. Two physical
computers, a synced folder and a hardware key are still untried.
Kevin set the direction the same day: approvals should work across a network, or a set of networks, on different machines.

## The need

A `human` neuron's question can be answered on one computer only: the one running the engine. What exists:

| Piece | Today | Record |
|---|---|---|
| The page | Bound to 127.0.0.1, one page per run | 0008 |
| Who may answer | A grants file; each person holds a private link. The run's owner may answer anything | 0010 |
| Machines | Peers host neurons over plain TCP with a shared token, not encrypted. "Remote humans" was left to a record of its own | 0013 |
| A restart | Only the ground is carried (`--journal`). A waiting question dies with the run | 0015, 0035 |

So an answer proves that somebody had the link. It cannot be checked later, or by anyone else.

## The proposal in one sentence

**An approval is a signed statement by a named person about one exact question, and the run that asked checks it.**

If the statement can be checked by itself, how it travelled does not matter. The page can stay on 127.0.0.1, on
each approver's own computer, and the engine needs no public address, no TLS and no accounts.

```
the run                     a folder both can reach               the approver's computer
human neuron asks  ──────▶  <id>.ask.json            ──────▶  their own local page shows it
checks and answers ◀──────  <id>.<who>.answer.json   ◀──────  they answer; their key signs it
                            <id>.<who>.answer.json.sig
```

## How it would work

**The question.** `run --asks <folder> --run-id <name>` writes each question as a file:

```json
{ "v": 1, "network": "sha256:…", "run": "release-14", "neuron": "maintainer", "nth": 1,
  "input": { "title": "Merge refunds", "commit": "49c28cc1…" }, "expires": "2026-12-24T09:00:00Z" }
```

`network` is the digest of the network's files. `nth` counts identical questions in one run, so two equal payments
need two approvals. The file's `<id>` is the digest of every field but `expires`.

**The answer.** It names the digest of the whole question file, so it is about those bytes and nothing else:

```json
{ "v": 1, "ask": "sha256:…", "by": "ann", "kind": "approve", "why": "checked on staging", "at": "2026-12-23T16:20:00Z" }
```

`kind` is the page's: `approve`, `edit`, `choose` or `no`, with `text` or `option` as 0010 has them. `at` is the
approver's own claim; the run records when the answer reached it.

**The signature.** An SSH signature made by `ssh-keygen -Y sign`, under the purpose `agent-neuron-approval`. People
already have these keys, and the engine keeps its rule of no dependencies and no cryptography of its own. A person in
the grants file gains `keys`, a list of public keys.

**The check.** The run accepts an answer when all of these hold, and otherwise prints `desk refused:` with the reason
and keeps waiting:

1. The question is one of its own, still open and not expired.
2. The digest is that of the question file as the run wrote it.
3. The signature is by a key the grants file lists for that person.
4. The grants let that person answer that neuron (0010, `answerable_by` included).

**No way around it.** A neuron granted to anyone with `keys` takes signed answers only. The private links, the
owner's included, can show its questions but not answer them.

**The approver's side.** `neuron-engine desk --asks <folder> --as ann --key <file>` opens the page of 0008 on their
computer, for that folder. It shows the question, writes the answer and has `ssh-keygen` sign it.

**Another network.** `neuron-engine approval verify <ask> <answer> --grants <file>` checks a pair with no run
involved. A second network, a CI job or an auditor can use it, with a grants file it trusts. It shows who approved
what. It does not show that the approval is unused: only the run that asked knows that.

## A restart

A run started again with the same `--run-id` begins from its inputs, as a rerun does today. When it reaches a
question it has already written, it keeps that question and its `expires`, and takes an answer that arrived meanwhile.
If an earlier step now gives something different, the question is different and is asked again.

**An answer is used once.** The run notes that an answer is used before it hands it on. If the engine dies after that,
the effect behind the approval may or may not have happened, so the question is asked again under the next `nth`, and
the page says why.
Repeating an approved payment is worse than asking twice. A new `--run-id` never sees old answers.

A `replaces` cut or a timeout closes the question, and a later answer to it is refused.

The run keeps these notes (the digest of each question it wrote, used, closed) in a file of its own, not in the shared
folder. Anyone who can write to the folder could otherwise delete a note and use an old answer again. What they can
do is delete or hold back files, which delays an approval and never makes one.

## What this does not give

- **Proof of a person.** A signature proves that a key was used. An agent that can use someone's key can sign as
  them. A hardware key that needs a touch narrows this; SSH has such keys, and they are untested here.
- **Secrecy.** The question file holds the input as it is. Whoever can read the folder can read it, so the folder's
  own protection (a private repository, a synced folder, SSH) is what keeps it private.
- **Trust in the machine that runs the network.** Its operator can run an engine that checks nothing. Others can
  verify the approvals they are shown, not that none was skipped.
- **Two different people.** `threshold: 2` counts neurons. Unless the grants give them to different people, one
  person can answer both.
- **Notifications, and phones.** Something else has to say that a file arrived, and signing needs a computer with
  `ssh-keygen`.

## Tried

On 2026-12-23, with a throwaway key and OpenSSH 10.2 on macOS, `ssh-keygen -Y verify` accepted a signed answer and
refused the same signature over changed content, for another person and for another purpose. Nothing else here has
been tried.

## Other ways, and why not

| Way | Why not |
|---|---|
| Open the page to the network | Needs TLS, sign-in and a public address in an engine with no dependencies, and an answer still proves nothing afterwards |
| A hosted approval service | A central place every network must trust, which the design avoids |
| Send answers over the peer link | Reaches only machines already joined as peers. It can carry these same files later |
| Pull request reviews on a Git host | Good for code, but ties every approval to one company's accounts |
| Passkeys in a browser | The likely way to phones. They sign in another format, so they would be a second kind of `keys` entry later |

## Order of work

Each step is useful alone and stops for a yes.

1. **The files and `approval verify`.** Formats in an informative appendix of the SPEC, like Appendix D. Tests:
   each of the four checks failing by itself.
2. **`run --asks`**, with `keys` in grants. Tests: a signed answer releases the neuron; an owner's unsigned one does
   not; a late, replaced or already used one is refused.
3. **`--run-id` across a restart.** Tests: an engine killed while waiting takes the answer that came meanwhile; one
   killed after using it asks again, also when the shared folder was put back as it was.
4. **`neuron-engine desk`**, the approver's page.
5. **A first real use** in `agent-neuron-aidlc`: the report on a finished Unit becomes a question a teammate answers
   from another computer. Its advice stays advice: AI-DLC's own gate is still answered by a person in AI-DLC.

Without the new flags nothing changes: no network format, trace, peer wire or fixture is touched, and 3.4 already
leaves the interface to the engine.

## Step 1, as built

`rust-engine/src/approval.rs`, SPEC Appendix F and `tests/approval.rs`. What building it settled:

- **`verify` makes checks 2 to 4, and part of 1.** It refuses an `at` later than `expires`, which catches a mistake and
  not a lie, since `at` is the approver's own claim. Whether the question is still open is the run's to say.
- **A valid answer is one JSON line on stdout and exit 0.** A refused one leaves stdout empty, says `refused: <why>` on
  stderr and exits 1. Exit 2 means nothing could be checked: a file it cannot read, or no `ssh-keygen`.
- **The answer is written by hand for now**, and signed with `ssh-keygen`. Step 4 is the page that does both.

## Step 2, as built

`run --grants <json> --asks <folder>`: `rust-engine/src/asks.rs`, the desk's thread in `desk.rs`, `tests/asks.rs`. What
building it settled:

- **The run names itself at random**, so no answer can fit a question of another run. Step 3 keeps that name in a file.
- **The folder is not trusted.** The run judges an answer against the question it holds in memory, not the file. Who can
  write to the folder can delay an approval, not make one.
- **A run that could never take its answers does not start:** `keys` without `--asks`, `--asks` without `keys`, a person
  granted a signed neuron and listed with no key, no such folder, or no `ssh-keygen`.
- **A refused answer leaves the question waiting** and is said once, as `desk refused:` on stderr. A folder that is
  synced may hold half an answer for a while, so its files are looked at again when they change.
- **A question that is replaced or times out keeps its file.** Step 4 added the status file that says so.
- **The tests run on one computer** and answer from the files alone, as another machine would. The status above says what
  was tried between two.

## Step 4, as built (before step 3, on Kevin's yes)

`neuron-engine desk --asks <folder> --as <person> --key <ssh key file>`: `rust-engine/src/approver.rs`, over the desk's
own page. What building it settled:

- **Two additions to the files.** A question names the people it is `to`, so a page shows each person their own. The
  run writes `<id>.status.json` when it refuses an answer or closes a question, so the page can say so and offer a
  refused question again. Neither is trusted: the grants decide, and a false status can delay an approval, not make one.
- **The page shows all that is signed.** The usual form leaves fields out (a `commit` beside a `proposal`), which is
  fine for an answer and not for a signature.
- **The key stays with `ssh-keygen`.** The engine never reads it. A passphrase or a touch is asked for in the terminal
  the desk was started from; both are untested, the tests use keys without one.
- **`timeout` must be set.** A `human` neuron waits 30 seconds unless its file says otherwise, and a day at most.

## Step 3, as built

`run ... --asks <folder> --run-file <file>`: `rust-engine/src/asks.rs`, `tests/asks.rs`. What building it settled:

- **`--run-file <file>`, not `--run-id <name>` as proposed above.** A name a person picks can be picked twice, or kept
  when the notes behind it are lost. The file holds a random name and the notes together: without the file there is no
  old run to mistake this one for.
- **The notes are on the disk first.** A question is noted before it is put in the folder, and a used answer before it
  is handed on. The engine syncs each line, and refuses a file with a damaged line that is not the last.
- **One engine at a time.** The file is locked while a run has it, and a file inside the shared folder is refused.
- **A restart gives no more time.** The question keeps its `expires`. One that expired while the engine was down is
  asked anew, also when an answer was there: when it arrived cannot be known.
- **Everything else starts over.** The steps before the question run again, and so does an effect among them. Only the
  question and its answer are carried.

## Step 5, as built

In `agent-neuron-aidlc`, not published yet: `review` and `watch` take `--grants` and `--asks`, and each report on a
finished Unit becomes a question for a teammate. What building it settled:

- **A second network, not a step in the first.** The finished report is the input of a small network whose one job is
  to ask. Without the flags there is no question and no page, and after a restart the same report asks the same question
  without the reviews being paid for again.
- **The question holds the whole finding**, since the person who answers may not have the project: the commit, the
  check and what each reviewer said, all under the signature.
- **A withdrawal has to go down the chain.** A signal makes stale only what its own sender sent before, so the neuron
  that asked also sends the word that nobody waits any more.
- **Who answered is read from the engine's output.** The neuron after a person gets the reply alone, without who gave
  it or why, and the shared folder is not trusted. The signed files are copied out of it and verified again before the
  decision says there is proof.
- **Set-up is checked before anything is paid for**, by a run with no inputs and the same flags.

## Kevin's decisions (2026-12-23)

| # | Question | Decision |
|---|---|---|
| 1 | Is the signed statement the unit, with transport left open? | **Yes.** The rest follows from it |
| 2 | First transport: a folder, or the peer link? | **A folder.** It works between networks that are not peers, and a test can read it |
| 3 | `ssh-keygen` for signatures, or a cryptography library? | **`ssh-keygen`.** A run that needs it and cannot find it is refused before it starts |
| 4 | After a crash that follows a used approval: ask again, or reuse it? | **Ask again** |
| 5 | May the run's owner override a question that needs a signature? | **No.** An owner who should answer is listed with a key |
| 6 | Must a key be a hardware key? | **Not at first.** Later, a grants field that demands one |
| 7 | Does the next neuron see who approved? | **No**, as 0010 has it: the record names people, payloads do not |
