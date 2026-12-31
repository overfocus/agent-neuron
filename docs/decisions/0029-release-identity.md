# Decision record 0029: a release has a name, and the format a minor version (2026-12-16)

**Status: decided (Kevin, 2026-12-16: "yes, build 0029"), and built.** Issue #58. Kevin chose, when asked how a release should be
identified: tags and a contract digest, both; and that adding a field should raise the network format's
version ("minor version per field"), over keeping `version: 0` and recording it. This record turns those two
answers into rules, and reverses one: SPEC's opening and decision 0006 point 5 said a network file's `version`
stays `0` because new fields are additions.

## The problem

The network format has been `version: 0` since the first commit (2026-11-03). Since then twelve steps added
fields: `budget` and `cost`, `effect`, `at`, `ground`, `may`, the `neuron` kind and its file, `maxInflight`,
`each`, `effect` on a composed neuron, `args`, `retry`, a link's `label`. The schema is closed, so an engine
built before `retry` refuses a file that uses it, and one built after accepts it, and both say `version 0`.
The engine and the npm package are both `0.0.0` and nothing is tagged, so "which contract does this engine
run" has no answer but a commit hash, and `--version` gives one only for a build from a checkout.

## The decision

### 1. The format's minor version

- `version` is either the number `0` or a string `"0.N"`, N a whole number without leading zeros: `"0.12"`.
  A string, so `0.1` and `0.10` cannot be confused. The number `0.0` is the number `0` (JSON numbers are
  values: this also closes the `version` half of issue #97).
- **The minor of each field** is fixed, in the order the steps that added them were decided (for decision
  0022, its steps S2 to S5; by commit time `args` landed a few minutes before `each`):

  | Minor | Fields | Decision |
  |---|---|---|
  | 0.0 | `$schema`, `version`, `name`, `description`, `entry`, `exit`, `neurons`, `links`; kinds `source`, `run`, `serve`, `http`, `human`, `network`; `threshold`, `within`, `maxHops`, `timeout`, `env`, `cwd`; a link's `from`, `to` | 0001 |
  | 0.1 | `budget`, `cost` | 0006 |
  | 0.2 | `effect` (not on a composed neuron) | 0007 |
  | 0.3 | `at` | 0011 |
  | 0.4 | `ground` | 0012 |
  | 0.5 | `may` | 0016 |
  | 0.6 | the `neuron` kind and the neuron file | 0019 |
  | 0.7 | `maxInflight` | 0021 |
  | 0.8 | `each` | 0022 S2 |
  | 0.9 | `effect` on a composed neuron | 0022 S3 |
  | 0.10 | `args` | 0022 S4 |
  | 0.11 | `retry` | 0022 S5 |
  | 0.12 | a link's `label` | 0026 |

  A range raised later (a human `timeout` of a day, 0008; `within` of a day, 0024) is not a field and has
  no minor of its own: it belongs to the minor where the field arrived.
- **A file that names a minor** (`"0.N"`) is checked against it: a field whose minor is above N is refused
  (`retry needs version "0.11" or later; the file says "0.9"`), and an engine refuses a file whose N is above
  the highest it knows (`this engine reads up to version "0.12"; the file says "0.13"`). A file names the
  oldest minor it needs; it does not have to name the newest.
- **The number `0`** is the format as it was written before this decision: every field the engine knows,
  no minor named. Every network file in this repository and in the sibling repositories says `0` (about
  270 of them use fields after 0.0), and they keep working, unchanged. A new file SHOULD name its minor.
- **A new field** takes the next minor, in the same commit as its SPEC text, schema and fixtures, and its
  row in this table moves to SPEC 2.1.
- The neuron file (2.10) shares the numbering: its `version` takes the same forms, and its fields the minors
  above.

### 2. A release

- A **release** is a tag on `main`, `v0.N.P`. Its minor N is the highest format minor the engine reads; its
  patch P counts releases with that minor. The first release is `v0.12.0`.
- The engine's version (`rust-engine/Cargo.toml`) and the package's (`package.json`) are the tag's, raised
  in the commit that is tagged. A `CHANGELOG.md` has one section per release: the format minors it adds, the
  engine changes, the fixtures added.
- A tag is pushed only with Kevin's go-ahead for that release, as a merge to `main` is.

### 3. The contract an engine embeds

- The engine already embeds SPEC, CONFORMANCE, TRACE and the network schema (for its MCP resources). The
  build records a digest of those files (and the neuron schema), so a binary says which contract text it was
  built with even outside a checkout.
- `neuron-engine --version` keeps its one line of three words, `neuron-engine <version> <commit>`:
  `agent-neuron-kftcda` reads it that way. `neuron-engine --version --contract` prints one JSON object: the
  engine version, the commit, the highest format minor, the trace format version (1), the level 1 protocol
  version (1), the peer wire version (1), and the digest. MCP's `initialize` gives the same object as its
  `serverInfo`'s extra fields.
- `docs/VERSIONS.md` is the compatibility matrix: per release, the format minors, the trace, level 1 and wire
  versions, and the digest.

## What it costs

- One more rule a file can fail, and a check message per field. A file that says `0` never meets it.
- `version` becomes the one member whose type varies (a number or a string). A string alone was the
  alternative; it would refuse every existing file.
- The table in 1 is a list to keep: a field added without a row fails CI (a test reads the schema and the
  table, and every field must have a minor).
- SPEC's opening sentence and decision 0006 point 5 stop being true; both get a dated note pointing here.

## Not decided here

- Whether a minor may ever be removed, or the major raised to 1. The spec is still a draft. (Decided since: [decision 0048](0048-version-1-0.md).)
- Trace, level 1 and wire versions keep their own numbers (each `1`); they gain a minor only when one of them
  gains a field. Their minors would follow this pattern.
- Publishing the engine binary (Appendix B's distribution).
