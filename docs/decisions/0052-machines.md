# Decision record 0052: machines (2027-01-01)

**Status: decided (Kevin, 2027-01-01):** yes to all five questions at the end. Steps 1 to 3 are built, in v0.27.0. Step 4 is built, and tried in a cloud (step 5), in v0.28.0.

A run can already place a neuron on another computer ([decision 0013](0013-p2p.md)). Three things keep people from doing it: the link is theirs to protect, each computer is set up by hand, and
no run can have a computer only for as long as it needs one.

The engine should know that a neuron runs elsewhere and how to talk to it. It should not know SSH, Docker or any cloud.

## Measured (2027-01-01, engine v0.26.0)

A Mac as the driver and a Linux container as the machine, joined only by SSH, with made-up programs. The container was on the same Mac, so no real distance was tried.

| Case | What happened |
|---|---|
| 1 call, then 20 at once: here | 147 ms, 168 ms |
| The same through an SSH tunnel that is open already | 147 ms, 210 ms |
| The same with an SSH started for the connection, the wire on its input and output | 206 ms, 252 ms |
| The link cut during a call | the program on the machine is stopped, and the call fails at once: `peer box: the peer closed the connection` |
| The run killed during a call | the program on the machine is stopped |
| **Every SSH gone** | **with a tunnel, the three peers were still running, with nobody to talk to** |
| The token | **any user of the machine can read it in the process list** (`peer --token <hex>`) |

The third row used the wire of today and a stand-in of a few lines on each side. One connection carried all 20 calls.

From the code and not from a run:

- A call carries the **names** of the variables in a neuron's `env`, never their values. Keys stay on the machine that uses them.
- If a machine goes silent without closing the link, the call fails at its `timeout` and no sooner.
- The engine's releases have no ready-built programs, so each machine needs Rust to get one.

One more, seen by accident: a command on that Mac took seven hours because the computer slept. Whatever is meant to remove a paid machine cannot live only on a laptop.

## A. Reaching a machine: `through`

A peer in the peers file has an `address` and a `token`, or a `through`:

```json
{ "version": 0,
  "peers": [{ "name": "box", "through": ["ssh", "box", "cd shop && neuron-engine peer --stdio"] }],
  "placement": { "tests": "box" } }
```

`through` is a command. The engine starts it once for each connection it needs, and speaks the same wire over its input and output. `peer --stdio` is the other end: one connection, on its own
input and output.

- **SSH protects it, with the keys you have.** So does `docker exec -i`, `kubectl exec -i`, or whatever a cloud offers to run a command on a machine. The engine names none of them.
- **No port is open and there is no token.** Whoever may run the command may use the peer.
- **Nothing stays behind.** When its input ends, the peer stops its programs and ends.
- **The command is the operator's.** It runs as it is, also in a run with `--confine`. What the neuron runs over there is held by `peer --stdio --confine <file>`, as today.
- What the command writes to stderr comes out on the engine's, with the peer's name in front.
- A silent link is for the command to notice. The guide gives SSH's setting for it (`ServerAliveInterval`).

Two limits to write down: `--at-once` counts for one connection, since each has a peer of its own, and a `serve` neuron has a connection to itself.

`address` and `token` stay as they are. `--token-file <file>` is added, so that a token need not be in the process list.

### Other ways, and why not

| Way | Why not |
|---|---|
| TLS in the engine | It has no dependencies, and certificates are one more thing to hand out. SSH is there already |
| A field for an SSH host | Names one tool. `docker exec` and a cloud's own command would each need another |
| Only a guide for tunnels | Works today, and leaves peers running and a token to hand out |

## B. What a machine needs

1. **The engine.** Releases get ready-built programs for Mac and Linux, as the Workshop's have, checked by their sums. One file to copy, no Rust.
2. **The programs its neurons run, and their tools.** The engine copies nothing: git, an image or `rsync` do that better. A call names a folder relative to where the peer starts.
3. **Its own keys.** Give each machine keys made for it, with limits of their own, in a file that only its user can read.

`neuron-engine peers <file>` asks each peer, and runs nothing: does it answer, which engine, does it confine. It is the first thing to try when a run does not start.

## C. Machines that come and go

Two more commands for a peer, and a limit:

```json
{ "name": "big", "start": ["./machine.sh", "start"], "stop": ["./machine.sh", "stop"], "atMost": 7200000,
  "through": ["./machine.sh", "through"] }
```

`machine.sh` is yours: it calls a cloud, OpenTofu or Docker. We would ship one for Docker as the example, and one for a real cloud after the trial.

- **Only when asked.** Starting machines costs money, so a run does it only with `--start-machines`. Without it, such a run is refused.
- **All of them first.** They start side by side before anything else does. If one fails, those that started are stopped and the run is refused. So a run that waits a day for a person pays for a
  day; split such a run in two.
- **One line comes back.** What `start` prints, an address for example, is given to `through` and `stop` as `NEURON_MACHINE_AT`. All three get `NEURON_MACHINE`, a name made for this run.
- **`stop` always runs**: after a good run, a failed one, a refused one and Ctrl-C. It is tried three times. If it still fails, the run says so and does not exit with 0.
- **`atMost` is required**, in milliseconds. At that time the engine stops the machine, and calls on it fail. The most a run can cost is then: machines × `atMost` × price.
- **A list of what is open** is kept beside the peers file, and written before `start` runs. `neuron-engine peers stop <file>` stops what a crash left behind.

**The engine cannot promise the last part.** If its computer sleeps, loses power or its network, nobody runs `stop`. So `start` is also given `NEURON_MACHINE_UNTIL`, and the guide says that a
machine must be made so that it **removes itself** then. Switching itself off is not always enough: some clouds charge for a machine that is off. How to do it is the first thing to settle for a
given cloud, and the trial has to prove it with the driver gone.

### Other ways, and why not

| Way | Why not |
|---|---|
| A neuron makes the machine and another removes it | A call that fails forwards nothing (SPEC 6.1), so the one that removes it would not run just when it matters |
| A program around the run (agent-neuron-infra) | The real alternative. It keeps the engine smaller, but every user needs it, and it has to guess what the engine knows: that the run was refused, or is over |
| Clouds in the engine | Each has its own interface and changes. The engine would follow them for ever |
| Start a machine at its first call | Cheaper for a machine used late. But a confined run asks every peer before it starts, and a refusal half-way costs more than a minute of machine. Can be added |

## D. The Workshop

The quickest way to have it work while your computer sleeps is to run all of it on one machine that stays on, and open its page through SSH. That needs a guide and maybe no code; it has not been tried.

A machine for each card needs the repository sent there and the branch brought back. It waits until somebody has more cards than one machine can build.

## What this does not do

- It finds no machines, balances no load, and moves no work from one machine to another.
- It does not know prices. `atMost` limits time, and you do the sum.
- **It does not make a machine trustworthy.** Whoever controls it sees what its neurons are given and can answer anything. `--confine` there is that machine's word.
- It changes nothing in the network file. Where a neuron runs belongs to a run (0013).

## Steps

| Step | What | Cost |
|---|---|---|
| 1 | `through`, `peer --stdio`, `--token-file`, `neuron-engine peers <file>` | none: tried on containers |
| 2 | Ready-built engine programs with each release | none |
| 3 | `examples/machines`, with a container as the machine, and a guide for a Linux machine over SSH | none |
| 4 | `start`, `stop`, `atMost` and the list, with Docker | none |
| 5 | A trial on a real cloud: started, used, stopped, and removed by itself with the driver gone | **needs a provider and a limit from Kevin** |
| 6 | The Workshop on a machine that stays on | the machine's price |

Each step is useful without the ones after it.

## Step 1 as built (2027-01-01)

As part A says. What it left open, and how it was read:

- **Nothing in the peer code knows the difference.** The command's input and output are joined to a local socket pair on each side, so the cancels, timeouts, restarts and confinement checks are the ones
  an address has, and the tests of those pass unchanged.
- **The command starts in the peers file's folder**, as a neuron's program starts in its network file's.
- **It has 30 s to answer**, not 5: it may have to log in first.
- **A command that does not end is ended**, 2 s after its input has, then harder.
- **The worker's hello says its version**, for `neuron-engine peers`.

Tried over SSH and with `docker exec -i`, on a Linux container on the same Mac:

| Case | What happened |
|---|---|
| 1 call, then 20 at once, SSH and its login included | 248 ms, 276 ms |
| The same with `docker exec` | 240 ms, 219 ms |
| The run over, or killed in a call | nothing left on the machine |
| The machine frozen in a call, `ServerAliveInterval=2` | the call failed after about 8 s, and when the machine went on, its program was stopped |

Not tried: a real distance, and a computer that sleeps in a run.

## Step 4 as built (2027-01-02)

As part C says. What it left open, and how it was read:

- **Started last.** Machines start after everything that could refuse the run for nothing, and before a confined run asks its peers and the desk opens. One that no neuron is placed on is not started.
- **Up means that it answers.** When `start` has ended, the engine asks the peer until it answers, for 5 minutes at most. So `start` need not wait for SSH to come up.
- **`stop` also runs when `start` failed** or was interrupted: it may have made something. So it must end well when there is nothing to stop.
- **The last line** that `start` prints is where the machine is. Tools print other things before it.
- **The list is a folder**, `<peers file>.open/`, with a locked file for each machine. The lock tells a machine in use from one left behind, and the system drops it when the engine dies. An entry has its own `stop`, so the peers
  file may have changed or gone.
- **Times are by the clock on the wall**, which goes on while a computer sleeps.
- **A second Ctrl-C does nothing** while machines are being stopped. Stopping takes 2 minutes a try, three times at most.

Tried with a container made for the run: started, used and removed in under 4 s. With the engine killed, a container with 15 s to live was gone after 15 s, and was still on the list. Seven guards taken out one at a time each
fail a test. Not tried: a cloud, and a computer that sleeps.

## Step 5: a cloud (2027-01-02)

Tried at Fly.io, with its smallest machine and a key for one app, through `examples/machines/fly.sh`. Three machines, one after the other:

- **The connection.** 256 KB of every byte went there and back unchanged through `fly ssh console`. After 40 quiet seconds it still answered, in 114 ms, and it ended when its input ended.
- **A run.** The machine answered 7 s after `start` began. The step ran there, and the machine was gone 11 s after it began, by Fly's own list.
- **The engine killed**, with nobody left to stop the machine. It was on Fly's list after the kill, and gone from it 184 s after the start, with 180 allowed. `peers stop` then ended well.

Not tried: a computer that really sleeps, a long run, a confined step there, and another cloud.

## Questions

1. **Reach machines through a command (A), and not with encryption of our own?** Recommended: yes.
2. **Ready-built engine programs with each release (B)?** Recommended: yes. It is also the easiest way in for anybody new.
3. **May the engine start and stop machines through your commands (C), rather than leave that to another tool?** Recommended: yes, behind `--start-machines`.
4. **Is `atMost` required for a machine the engine starts?** Recommended: yes.
5. **The Workshop: first all of it on one machine (D), and a machine for each card later?** Recommended: yes.
