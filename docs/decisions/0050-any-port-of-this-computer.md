# Decision record 0050: any port of this computer (2026-12-31)

**Status: decided (Kevin, 2026-12-31): every proposal, as the answers below say. Built, in v0.26.0.** Building it showed that macOS cannot hold one part of it, and Kevin decided what then: see the next part.

## Found while building: macOS does not hold a listener to this computer (2026-12-31)

**`listen` on `localhost:P` does not do on macOS what SPEC 2.9 says, and never did.** `confine.rs` has had the rule since v0.12.0. In `sandbox-exec`, `localhost` in a rule for
listening takes in every address of the machine. A held program with that grant opened a server on `0.0.0.0`, and on the network address itself, and was reached at the network address. Only
a program that itself asks for `127.0.0.1` stays on it. The port is held; the address is not.

- Tried from the same Mac, by its network address. **Not tried from a second machine**, but nothing seen here would stop one, except a firewall.
- The rule was tried as `tcp`, `tcp4`, `ip` and `ip4`, and with a condition on who connects: that one closes the server to everybody. A rule cannot name `127.0.0.1` or `0.0.0.0`.
- Linux does hold it: the supervisor sees the address.
- An earlier version of this record said that macOS keeps out what does not come from this computer. That check was wrong: its server had stopped after the first connection.

With `localhost:*` it matters more: any test that starts a server without an address, Node's default, is open to the network while it runs, as it is without the hold. 

**The answer (Kevin, 2026-12-31): allow it on macOS, and say so plainly.** Or the entry is refused there, as 2.9 asked for one that cannot be held, and then no held program on a Mac could be a server. SPEC 2.9
now lets an engine that cannot tell the addresses apart hold the port alone, and it must say so before it starts such a program. The Rust engine writes one line on stderr for each such neuron.

## Where the question comes from

The Workshop runs a project's tests before it merges a change. An agent wrote part of what runs there, and nothing holds it. The engine could: `--confine` holds any program, whoever made it
([0018](0018-confining-a-program-to-its-may.md), [0047](0047-limits-that-hold.md)).

One thing is in the way. Many tests start a small server and ask the system for **any free port**. A `may` names each port, from 1 to 65535, so the file cannot say in advance which one it will be, and
the test is refused.

## What was tried

On 2026-12-31, on one Mac (macOS 26.3, arm64), with a throwaway program that uses the engine's own `confine.rs`. "With ports" adds the proposed rule by hand. Every run had the project's
folder to read and write, and a temporary folder inside it.

| Tests of | Free | Held today | Held, with ports |
|---|---|---|---|
| a small Node project with a server | the server works | the server is refused | all pass |
| a small Rust project with a server | the server works | the server is refused | all pass |
| agent-neuron-studio | 115 pass, 2 fail | the same | the same |
| agent-neuron-viz | 88 pass | not run in full; its servers were refused in a first try | 87 pass, 1 fails |

The studio's two failures are there without the hold too. The one of viz looks for a running program with `pgrep`, and a held program does not see the others. In both small projects the
held tests could not list the home folder's `Documents`, and the Node one could not reach another site.

Then the rule by itself, with a program that tries each case:

- **To listen is not enough.** With only the right to listen on any port, the program could not connect to its own server. A test does both, so it needs both.
- **macOS cannot say "only its own".** The rule for connecting names a port or every port, not whose it is. With it the program also reached another program's server on the same computer.
- **Another machine stays refused**, and so does UDP if the rule says TCP.
- **The name `localhost` is not found by a held program on macOS**, whatever its `may` says, so a test that uses the name fails although one that uses `127.0.0.1` works. Reading `/etc/hosts` mends that, and
  the names of other machines are still not found. 0047 put that file in the Linux baseline for the same reason.

## The proposal

**A port may be `*`, and only on this computer:**

```json
{ "id": "tests", "run": ["npm", "test"], "may": { "read": ["."], "write": ["."], "listen": ["localhost:*"], "connect": ["localhost:*"] } }
```

- **`localhost:*` and `127.0.0.1:*`** are entries of `listen` and of `connect`. With any other host or address `*` is an error, as it is today. So "any port of another machine" cannot be written.
- **`listen`** lets the program accept connections on any TCP port, from this computer only. Port 0, "give me a free one", is allowed with it, and refused without it as now.
- **`connect`** lets it open a connection to any TCP port of this computer.
- **Neither brings the other**, and nothing brings them by default. Whoever reviews the file sees both.
- **A composed neuron** covers it as it covers every entry: compared as written (2.4). `localhost:*` outside does not cover `localhost:5432` inside.
- **`/etc/hosts` joins the baseline on macOS**, as on Linux.

### What it opens

**With `connect` to `localhost:*` a program reaches everything that listens on this computer**: a database without a password, another project's server, another neuron's. What asks for a key is
as safe as its key: the engine's proxies ask each program for its own (2.9), and the Workshop's page has one in its address.

SPEC 2.9 says that one neuron MUST NOT be able to use what another's `may` grants. A neuron that may connect to every local port can talk to another neuron that listens, and could ask it for something. A
grant of that one port allows the same today, but there the file names it. The text should say so where it explains `*`.

### On Linux

Not tried. From reading `hold.rs`: the supervisor sees each address, so both entries are a small change there, and two things differ from macOS.

- **A server that names no address** listens on every address of the machine; Node does that by default. macOS lets it start, on every address (see above). The Linux supervisor refuses it at the start, so the same test would pass on a Mac and fail on Linux.
- **"Only its own ports" could be done there**, because the supervisor could remember which ports the program opened. macOS has no such rule, so an entry that meant it would be refused on a Mac.

## Instead

- **Name the ports.** Works today, for a program that lets you choose. Most test runners and their tests do not.
- **The engine picks some free ports** and hands them over in a variable. The program has to know about it, so existing tests would still fail.
- **Tests without the hold**, as now. Then what an agent wrote runs with all your rights.
- **A network of its own for each program.** The strongest, and it is a container: Linux only, and more to install.

## What it costs

- One more form of an entry: SPEC 2.4 and 2.9, Appendix C, the schema, `check` in the three engines, and fixtures for what is accepted and refused.
- In the Rust engine both mechanisms, with tests on real programs for each platform.
- The peer wire carries a `may` as written, so a peer needs an engine that knows the entry. An older one must refuse the call, never drop the entry: to be tested.

## The answers (Kevin, 2026-12-31)

Yes to all four, as proposed.

1. **Is `localhost:*` allowed at all, with what it opens?** Proposed: yes, where the file asks for it. Or only `listen`, which is safer, and of little use to a test that calls its own server.
2. **What about a server that names no address, on Linux?** Proposed: the supervisor puts it on `127.0.0.1` instead of refusing it, so a test does the same on both. Or it stays refused, which is simpler and stricter.
3. **Does it need a new format minor?** Proposed: no. It is a new value of a field, like the longer timeouts, which got none (2.1.1), and an older engine refuses the file with a clear error. Or 1.2, and then a file says itself which
   engine it needs.
4. **Does `/etc/hosts` join the macOS baseline?** Proposed: yes. Programs with no `may` could then read it too. It is a public file, but some people list private machine names in it.

## The steps, after v0.24.0

1. **The contract**: SPEC, schema, `check` in the three engines, fixtures.
2. **The Rust engine**, macOS and Linux. Gate: each line of "What was tried" as a test, a second machine for the case left open above, and every refusal tried free and held.
3. **The Workshop** holds the tests it runs itself. Which other folders a project's tests may read is said by a person, outside the project, because agents write in it.

## Not decided here

- **Holding the agents themselves.** On a Mac a held Claude Code does not find its login, and Chrome does not start. That needs a record of its own.
- **Holding `npm install`**, which runs other people's code and needs the registry. Not tried.
- **UDP**, and any port of another machine.

## As built (2026-12-31)

- SPEC 2.1.1, 2.4, 2.9 and Appendix C, both schemas, `check`, four fixtures (552), `confine.rs`, `hold.rs`, and `tests/progs/ports.pl`, whose cases are each tried free and held.
- **On Linux a server that names no address is put on `127.0.0.1`** only by a `localhost:*` grant. With `localhost:8080` it is still refused, as before. A server on `::` that takes both kinds of address gets
  `127.0.0.1` in its IPv6 form, and one that takes IPv6 only gets `::1`.
- **A peer from before this refuses the run** before anything starts: tried with v0.24.0 ("'s' may use 'localhost:*', which has no port"). An older engine refuses the file.
- **For a placed program the line about macOS is on the peer's stderr**, not on that of the run.
- **A review before the pull request** found no way for a held program to get more than its `may`; it attacked the macOS side and read the Linux one. It did find that the line about macOS came once for each process, so that a worker
  that runs for weeks would say it once, and that no test tried an address outside this computer. Both are mended.

Tried on macOS 26.3, arm64, and on Debian 13, kernel 6.12, arm64, emulated, as an ordinary user. CI runs the Linux tests on x86-64. Not tried: a second machine reaching a Mac.
