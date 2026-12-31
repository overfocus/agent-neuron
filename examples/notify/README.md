# Telling somebody that a run needs them

A run can wait for a person who is looking elsewhere. `run --notify <neuron file>` tells them, through a program or a
web address of your choice ([decision 0051](../../docs/decisions/0051-reaching-people.md)). The engine knows no app.

```sh
neuron-engine run examples/human/human.network.json --inputs examples/human/human.inputs.jsonl \
  --notify examples/notify/mac.neuron.json
```

| File | Tells through |
|---|---|
| `mac.neuron.json` | a notification of macOS |
| `webhook.neuron.json` | a post to the address in `NOTIFY_URL`: set it, or write it in a `.env` file beside the neuron file |

Both need Node. To use another app, copy one and change what it does with a notice.

A service that takes any JSON needs no program: `{ "version": "1.0", "http": "https://..." }` gets the notice as it is.
**An address like that is often a secret**: whoever has it can post. Keep such a file out of your repository, or use the
second example, which keeps the address out of the file.

## A notice

```json
{ "notice": 1, "what": "asked", "run": "run-5e…", "network": "release", "item": "i-2", "neuron": "team/legal",
  "description": "Legal reads the text", "to": ["ann"], "until": "2027-01-04T09:00:00Z" }
```

`what` is `asked`, `reminder` (once, when a quarter of a wait of 10 minutes or more is left), `closed` (with `status`,
and `by` in a run with grants) or `ended` (with `ok`, and nothing of a question).

- **On the approver's own computer**, `desk --asks <folder> --as ann --key <file> --notify <neuron file>` tells her of the
  questions a run on any machine wrote to a folder. Those notices have no `network`, no `description` and no `ended`,
  because the folder does not say. `item` is the question's id in the folder.
- **It does not say what the question is.** With `--notify-text` it has `title` and `text` as well, and whoever carries
  the notice can read them. The address of the page that answers is never in it.
- **It goes one way.** You answer on the engine's page, or with a signed file.
- **It cannot harm the run.** Failed notices are tried again as the file's `retry` says, and then said on stderr
  (`notify failed:`). The question stays on the page.
