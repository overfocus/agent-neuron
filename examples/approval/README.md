# A signed approval from another computer

A network has a change ready and may not publish it without a yes. The person who
gives it is on another computer. Their answer is signed with their SSH key, and the
network checks it before it goes on
([decision 0040](../../docs/decisions/0040-approvals-across-machines.md)).

```
the network's computer                a folder, copied or shared            the approver's computer
changes ─▶ maintainer ─▶ publish      question  ───────────────▶            neuron-engine desk: a page,
             (waits)                  ◀───────────────  signed answer       a button, their own key
```

## On one computer

```sh
npm run demo:approval               # open the address it prints and answer
npm run demo:approval -- --auto     # answers by itself
```

The two sides have a folder each, and a courier copies the files between them.

## On two computers

Both need `git`, a Rust toolchain and `ssh-keygen`; the network's also needs Node.
Install the same engine on both:

```sh
cargo install --git https://github.com/overfocus/agent-neuron --branch main --locked agent-neuron-engine-rs
```

**1. The approver** makes a key for this and sends `ann.pub`, never `ann`, to the
other side:

```sh
mkdir -p approvals/asks && cd approvals
ssh-keygen -t ed25519 -f ann
```

**2. The network's side** lists that key and starts the run, from this folder of a
clone of the repository. It waits an hour:

```sh
mkdir -p asks
echo "{\"version\":0,\"people\":[{\"id\":\"ann\",\"answers\":[\"maintainer\"],\"keys\":[\"$(cat ann.pub)\"]}]}" > grants.json
neuron-engine run approval.network.json --inputs approval.inputs.jsonl --grants grants.json --asks asks
```

**3. The files have to travel** between the two `asks` folders. Any synced or shared
folder does: use it as `--asks` on both sides. Or, if the approver can reach the other
computer with SSH, they leave this running in `approvals`, with their own `FROM`:

```sh
FROM=user@host:agent-neuron/examples/approval/asks/
while sleep 2; do
  rsync -a --include='*.ask.json' --include='*.status.json' --exclude='*' "$FROM" asks/
  rsync -a --include='*.answer.json' --include='*.answer.json.sig' --exclude='*' asks/ "$FROM"
done
```

**4. The approver** opens the page and answers:

```sh
neuron-engine desk --asks asks --as ann --key ann
```

The run prints `published: …` and ends, and the page says the run took the answer.

## What to try

- **Someone else's key.** Start the desk with another key: the run says why it refused
  the answer and waits, and the page offers the question again.
- **A changed question.** Edit the `.ask.json` before answering: the answer is about
  another question, and is refused.
- **The run's own page.** The address the run prints shows the question and cannot
  answer it.
- **A restart.** Add `--run-file refunds.run` to the run, stop it with Ctrl-C while it waits, answer, and start it
  again: it takes the answer that came meanwhile.
- **A restart with a model before the question.** What comes before the person runs again too, and a model seldom says the
  same thing twice. The question is then another one, and the answer given to the first is lost. Put `keep.mjs` in front
  of each such program, and a run started again gets the reply it had:

  ```json
  { "id": "review", "run": ["node", "keep.mjs", "refunds.kept", "--", "node", "review.mjs"] }
  ```

  Give each run its own folder, as it has its own run file. Never put it in front of an effect
  ([decision 0046](../../docs/decisions/0046-an-approval-that-outlives-a-restart.md)).
- **Two people in a row.** With a run file, a restart while the second is asked does not ask the first again. An approval is
  used up when the step marked `"effect": true` starts, so a run file needs that mark on whatever follows a person.
- **Later, or elsewhere.** `neuron-engine approval verify <ask> <answer> --grants grants.json`
  checks the pair with no run.

The clocks of both computers should be right: a question whose time is over by the
approver's clock cannot be answered, and their page says so. The files are not encrypted, so the folder is what keeps them
private.
