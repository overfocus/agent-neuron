# Decision record 0047: limits that hold (2026-12-30)

**Status: decided (Kevin, 2026-12-30): every proposal, as the answers at the end say.** Steps 1 and 2, Linux and peers, are built (see the end); step 3 is not begun.
The measurements in part A are from a throwaway prototype, which is not in this repository.

## Where the question comes from

Agents that start other agents, on rented Linux machines, are coming. Two limits do not hold there today:

1. **What a program may touch.** `run --confine` works on macOS only, and is refused together with `--peers`
   ([0018](0018-confining-a-program-to-its-may.md) left both open).
2. **What a call spent.** A budget counts the amounts written in the file. SPEC 10.4 already says that a commit is "the lesser of what the
   program claims and the reservation", and then that a program cannot claim.

## A. Confinement on Linux

### What does not work

0018 expected Landlock, the kernel's own sandbox for programs without rights. Alone it is not enough:

- **Its network rule names a port and no address.** With port 5001 allowed, a program also reached port 5001 of *another* machine.
  SPEC 2.9 says "only a `host:port` its `connect` lists". The engine's proxy would have the same hole: its port, anywhere.
- **It does not see UDP, Unix sockets, `chmod` or file dates.** A UDP packet went out under the rule above.

A network namespace would close the first. It needs a right that some systems and containers withhold, and a relay for every allowed port.

### What was tried, and works

Landlock for files and signals, and a **supervisor** for the rest: a seccomp filter stops the program at `connect`, `bind`, `listen`, `chmod`
and the setting of file dates. The supervisor copies the address or path, judges its copy, and does the call itself on the program's own socket or
file. So nothing the program changes afterwards matters. The filter refuses sockets that are not TCP, "fast open" (it
connects without `connect`), and `io_uring`. No package, no root and no new crate: system calls, as `host.rs` makes them already.

Measured on 2026-12-30 with Debian 13 (kernel 6.12, arm64, emulated), as an ordinary user, each check once free and once held:

| | Free | Held |
|---|---|---|
| Attacks: reading, writing, moving, linking or changing files outside the grant; another process's environment, memory or signals; other ports, machines and addresses; UDP; Unix sockets; a supervisor of its own | 33 of 33 work | **0 of 33** |
| The address swapped by a second thread during the check, 300 tries | 140 to 169 reach the other machine | **0** |
| `node`, `python3`, `git init` and `commit`, `tar`, `curl` to an allowed and a refused address | work | work, and `curl` is refused with its exit code 7 |
| Starting `/bin/true` | 42 ms | 49 ms |
| 200 connections | 162 ms | 641 ms |

The times are from an emulator, so only their proportion says anything. The process-memory check worked free only with Yama's setting 0; the rest was also run with 1, which
Ubuntu uses.

### What it needs and costs

- **Kernel 6.12 or later** (Landlock version 6), for signals: before it, a held program could signal any process of the same user. An older
  kernel is refused, as 2.9 asks. From memory, not tried: Ubuntu 24.04 came with 6.8, so it needs its newer kernel. Docker Desktop's
  kernel on this Mac has no Landlock at all, so a run there is refused.
- **One sentence of SPEC 2.9 changes.** The baseline lets a program see the names in its working directory and no deeper. Landlock's rule for listing
  covers the whole tree below. Node, Python and git start without it, so on Linux the names are not shown. "Can … see the names
  beside it" becomes "MAY".
- **`/etc/hosts` joins the Linux baseline.** Without it a program that may connect to `localhost:5432` cannot look the name up.
- **Setuid and setgid bits are refused**, also in a folder the program may write.

### Not tried

x86-64; the engine's proxy behind this; a kernel other than 6.12; a container's own filter around it; musl programs; any agent harness; changing the
mode of a file that is open for reading only (the check was faulty).
Not covered by either platform's work: how much memory, time or disk a program uses.

## B. Confining a placed program

The tools of a machine are that machine's business, so **the peer confines**: `peer --confine <file>`, with the same file.

- The peer says `confines` in its hello. Each call and each start carries the neuron's `may`, which the wire lacks today.
- `run --confine` with `--peers` is allowed when every peer it uses says `confines`. The run asks them **before any process starts**, and is
  refused if one does not, or does not answer. An older engine does not say it, so it is refused too.
- A peer started with `--confine` holds every call, whether or not the run asked. A call without a `may` gets the baseline.
- A graph peer (`peer --network`) holds its own file's programs to that file's `may`s.

What this does not give: proof. The run takes the peer's word, as it takes its answers. Whoever has the token can still name any program; now that program is held to
the `may` in the same call, so **a stolen token still writes its own permissions**. A ceiling in the peer's own file would stop that, and is left for
later.

## C. Reporting what was really spent

Why it matters: a reservation is the worst case. The Workshop's card of 2026-12-30 had a limit of $3 and cost $1.27. In a pool of $10, three
such calls run and the fourth is refused, with about $6 unspent.

- **A `serve` program** may put `used` on its `answer`, `quiet` or `error`: an object of units to whole numbers, such as `{"cents": 127}`.
- **A `run` program** has no envelope: its output is the answer. It would write the same object, one JSON line, to file descriptor 3
  (`echo '{"cents":127}' >&3`). Not tried in any language yet, nor over a peer.
- **The commit** is then what was used, with `basis` `measured`, and the rest of the reservation goes back to the pool. Without a claim, or with one that
  is not valid, it is the reservation and `estimated`, as today. So a crash or a timeout still costs the whole reservation.
- **More than the reservation.** The money is gone, whatever the books say. The commit takes the excess from the pool too, down to 0, and
  the note carries the claim. Later calls are refused sooner. This changes 10.4, where a cost is the most a call can ever consume.
- **A composed neuron** commits what its inside committed, if all of that was measured, and else its `cost`.

**Whom to believe.** 0006 kept programs out of the books because one could understate its cost. A program that always says 0 would spend for ever. So a claim counts only where the network file says so,
with `"claims": true` on the neuron: whoever reviews the file sees who is believed. It costs one more neuron option (SPEC 2.8).

This makes the books right. **It does not stop a program from spending**: only the program, or whoever sells the model, can do that (Claude Code has `--max-budget-usd`).

## Steps, each a pull request to `dev`

1. **Linux.** `confine.rs` gets a second mechanism, the tests of `tests/confine.rs` run on both platforms, and the attacks above become tests. The SPEC 2.9
   sentence and Appendix C with it. CI is Linux, so confinement is then tested on every pull request, if GitHub's kernel is new enough.
2. **Peers.** `peer --confine`, `may` on the wire, the refusals. SPEC 2.9 and P2P.md.
3. **Spend.** Section 10, the schema, fixtures for each rule, and both ways to report. The Workshop then reports its agents' cost.

## The answers (Kevin, 2026-12-30)

Yes to all four, as proposed.

1. **Linux by Landlock and a supervisor, from kernel 6.12 on?** Proposed: yes. Or `bubblewrap`: a known tool, but one more thing to install, it needs
   namespaces, and it would still need the relay.
2. **Does the peer's word that it confines suffice?** Proposed: yes for now, with a ceiling in the peer's own file as a later step.
3. **Is a claim believed only where the file says `"claims": true`?** Proposed: yes. Or always, which needs no option, and lets any program shrink its cost.
4. **Does spending over the reservation come out of the pool?** Proposed: yes. Or the commit stops at the reservation, as 10.4 says now, and the pool shows
   money that is not there.

## Step 1 as built (2026-12-30)

`rust-engine/src/hold.rs`. What the prototype did not have, and building it showed:

- **No process stays around the program.** The hold is put on between fork and exec, and the supervisor is a thread of the engine. A wrapper
  process would have kept the program's pipes open and shown the proxy's credential in the process list.
- **A path that does not exist yet is refused.** Landlock grants a file or a folder that is there, not a name. 2.9 already says that a run is refused for an
  entry the mechanism cannot enforce; it now says so for this case. On macOS nothing changes.
- **A program can start only what it may read**: the system's programs, the `tools`, its `read` entries, and itself. macOS lets it start any.
- **More to refuse:** a pair of datagram sockets (it can send to any Unix socket by name), another process's limits (one on its time
  ends it), and the rights of root, which are dropped.
- **A grant does not follow a link** that another program put where the granted folder was.

Tried on Debian 13, kernel 6.12, arm64 and x86-64, both emulated, as an ordinary user, and on arm64 as root too. 39 things a held program must not manage are tried free and held.

**A review found an escape before this was merged.** The first version refused to make or look up System V shared memory, and not to attach it: a held program
could find another program's segment by number and read it. Looking for more of the kind found three: options that send a socket's packets by another road, watching
a directory (it tells the names in it), and controls of the file system that change a file open for reading only. All are refused now. The filter lets through
what it does not name, so a call the kernel gains later is allowed until somebody looks at it. The other way round, a list of what is allowed, would be
safer and would break programs with every new C library.

Engines with one guard taken out each were tried against the tests: seventeen of eighteen fail them, and the last, abstract Unix sockets, is guarded twice.

## Step 2 as built (2026-12-30)

As part B says, and three things it did not:

- **The run asks about each program, not only about the peer.** "It confines" does not say that it can hold a given `may`: a listener on an address the
  mechanism cannot tell apart, or on Linux a path that is not there. SPEC 2.9 refuses such a run before anything starts, so the run sends what it means to start
  (`holds`) and the peer looks at each.
- **Every connection is checked again.** A peer can be started again without `--confine` during a run. A call or a start does not go to one whose hello no
  longer says `confines`.
- **A program missing at the start is not started later, unheld.** Before this, on macOS too, a confined run started it as it was, held to nothing, if another neuron had
  put it there in the meantime. A neuron that may write where another's program is to be could so get a program run free.

A proxy for a named host used to live as long as the engine. A peer runs many calls for many runs, so it now ends with what it was for, and its connections with it.

A graph peer that places neurons on further peers asks them when it starts, and does not start if one is not there yet: start the furthest first.

**A review found a way around it before this was merged.** The peer read each call's `may` through symbolic links again. A program that may write a folder could put a
link in its place, and the next call's grant followed the link to wherever it led. A local run resolves each path once, before anything runs; a peer now
keeps where each path led when it first saw it.

## Step 3 as built (2026-12-31)

As part C says. What it left open, and how it was read:

- **`claims` is only `true`**, on a `run` or `serve` neuron, on the network's entry and never in a neuron's own file, and it needs a `cost`. It is the
  seventeenth option and format minor 0.17.
- **A claim is judged whole.** One bad unit makes it no claim. A unit it leaves out stands as reserved, so forgetting one never makes a call cheaper.
- **Descriptor 3 is open only with `claims`**, takes at most 4096 bytes, and is read when the program has ended. The engine waits for nobody the program left behind.
  It works from `sh`, Python and Node, for a confined program, and over a peer: the call says that the program may claim, and the outcome brings what it said.
- **A late reply still counts.** Part C says a timeout costs the whole reservation. It does for a `run` program. A `serve` neuron that answers for a cancelled call may
  say what the work cost until then, as the reply is what frees its slot.
- **A composed neuron is measured** only if its file has a `budget`, all its inside is over, and no call in it that reserved anything was estimated. One that runs
  whole on a peer stays estimated: the peer sends an answer, not its books.
- **A debt is remembered.** Part C says "down to 0". The pool shows 0, but the engine keeps what is owed: otherwise a call running beside the one that overspent
  would give its unused rest to calls that nobody can pay for.
- **A peer from before this is refused.** Its programs would have no descriptor 3, and one that writes there fails. The call fails at once and says to update the peer's engine.
- **A call refused before the money came back stays refused.**

A review found the debt, the older peer, and that a program writing more than a pipe holds to descriptor 3 stopped until its timeout; the engine now reads along.

Found on the way: the last call inside a composed neuron, its `exit`'s, never wrote its `commit`. Nobody could see it, since the inside is sealed, except in the stream of a graph peer.
