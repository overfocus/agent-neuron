# One step on another machine

A script is tried on this computer and on another one at the same time, and a report says where it works.

```
scripts ─┬─▶ here   (this computer) ─┬─▶ report
         └─▶ there  (the machine)   ─┘
```

The network file says what the steps are. A **peers file** says where one of them runs, and how to get there. So the same network runs on one computer, on two, or on another machine tomorrow.

## Try it

It needs Docker. The other machine is a container: a bare Linux that gets the engine and a copy of this folder.

```sh
npm run demo:machines
```

On a Mac it says:

```
size-mac.sh: Darwin works, Linux FAILS (it said "stat: cant read file system information for %z: No such file or directory")
size.sh: Darwin works, Linux works
```

## A Linux machine of your own, over SSH

Everything here is done on your computer, in a clone of this repository. `box` is the machine.

**1. Log in without being asked.** Put the machine in `~/.ssh/config`, with a key. A run cannot ask you anything, so this has to work:

```sh
ssh -o BatchMode=yes box true && echo ready
```

If the key has a passphrase, `ssh-add` it first. Use an account on the machine that has nothing else in it: whoever can use the peer can run anything as that account.

**2. Install the engine there.** It is one file, in `~/.local/bin`:

```sh
ssh box 'curl -fsSL https://github.com/overfocus/agent-neuron/releases/latest/download/install.sh | sh'
```

**3. Bring the files.** The engine copies none. A step starts in the machine's copy of its folder:

```sh
ssh box mkdir -p work && scp -qr . box:work      # in examples/machines; for a project, git or rsync
```

**4. Ask who is there.** This runs nothing:

```sh
neuron-engine peers ssh.peers.json
```

**5. Run.**

```sh
neuron-engine run machines.network.json --inputs machines.inputs.jsonl --peers ssh.peers.json
```

[`ssh.peers.json`](ssh.peers.json) has the command that gets there. When the run ends, or is stopped, or the link is cut, the engine on the machine stops what it started and ends too.

## Then

- **Keys stay on the machine.** A step's `env` sends the names of its variables and never their values. Put the values in a file there that only its user can read, and read it in the command:
  `cd work && set -a && . ~/keys.env && set +a && exec ~/.local/bin/neuron-engine peer --stdio`. Use keys made for that machine, with a limit of their own.
- **Hold the steps to their `may`.** Write `{"version": 0, "tools": []}` to a file on the machine, add `--confine <that file>` to its command, and start the run with `--confine` too. On Linux it needs kernel 6.12
  ([confinement](../../rust-engine/README.md#confinement--run---confine-decision-0018-s2a-and-s2b)). It keeps a step from straying. It does not protect the machine from whoever starts the runs.
- **Limit how much runs at once** with `peer --stdio --at-once 4`.
- **A `serve` step** needs a peer of its own in the peers file, with `peer --stdio --serve` in its command. It can be the same machine.
- **Any command will do** that ends up in `neuron-engine peer --stdio` with its input and output joined to yours: [`docker.peers.json`](docker.peers.json) uses `docker exec -i`.

## A machine only for the run

A peer can say how its machine is started and stopped. [`started.peers.json`](started.peers.json) does it with [`docker.sh`](docker.sh), and the run is told that it may:

```sh
npm run demo:machines:started      # or, with the engine on your PATH:
neuron-engine run machines.network.json --inputs machines.inputs.jsonl --peers started.peers.json --start-machines
```

```
machine box: starting neuron-5a22953cf9bc, for 10 min at most
machine box: ready after 3 s
size-mac.sh: Darwin works, Linux FAILS (...)
size.sh: Darwin works, Linux works
machine box: stopping neuron-5a22953cf9bc
machine box: stopped after 4 s
```

**At Fly.io** it is [`fly.peers.json`](fly.peers.json) with [`fly.sh`](fly.sh). You need an account and the `fly` program. `sh fly-setup.sh` makes an empty app and a key for that app alone, for 24 hours. Then:

```sh
neuron-engine run machines.network.json --inputs machines.inputs.jsonl --peers fly.peers.json --start-machines
```

It costs money, if little: Fly charges by the second. The machine deletes itself at its time (`--rm`), and has no key of yours. To use another folder than this one, change the `--file-local` lines: the engine copies no files.

For another cloud, write a script with the same three parts. The engine gives it a name, `NEURON_MACHINE`, and the second at which the machine must be gone, `NEURON_MACHINE_UNTIL`. A run that fails or is
interrupted stops its machines too. What is left to you:

1. **The machine must remove itself at `NEURON_MACHINE_UNTIL`.** If your computer sleeps or loses its network, nobody runs `stop`. Here the container lives as long as its `sleep`. Switching a cloud machine off is not always
   enough: some are charged for while they are off. Try it once with the engine killed, and look at the provider's own list.
2. **`stop` must be sure.** It ends well if there is no such machine, and badly if it could not find out. Find the machine by `NEURON_MACHINE`: a start that was cut short has printed no address.
3. **The most it can cost** is `atMost` × the price, for each machine. The engine knows no prices. Set a limit with the provider too.

The machines stay on for the whole run, also while it waits for a person. After a crash, `neuron-engine peers stop started.peers.json` stops what is left. The list it reads is a folder beside the peers file,
`started.peers.json.open/`: keep it out of git.

## When it does not work

| It says | Look at |
|---|---|
| `Permission denied (publickey)` | step 1: the key is not loaded, or not on the machine |
| `neuron-engine: not found`, or `No such file or directory` | step 2, or the path in the command |
| `` `ssh` printed "..." where the peer should answer `` | something on the machine prints at login, often its `.bashrc`. Let it print only in a terminal |
| `it was started, and does not answer` | the `through` of the peer, with what it said last. The machine has 5 minutes to answer once `start` has ended |
| nothing: a line of the report is missing | a step failed, and the run goes on without it. Add `--stream run.jsonl`, then `grep '"error"' run.jsonl` says why |
| there: `can't open 'check.sh'`, `no working directory ...`, or a program is not found | step 3: the files or the tools are not on the machine |

## Not covered

- If your computer sleeps in a run, the link dies and the steps on the machine are stopped.
- One cloud was tried, Fly.io, with its smallest machine ([decision 0052](../../docs/decisions/0052-machines.md)). A computer that really sleeps in a run was not.

Covered by `machines.test.mjs`, with a second engine on one computer as the machine.
