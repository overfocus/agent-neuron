# Changelog

One section per release (a tag `v0.N.P` on `main`, [decision 0029](docs/decisions/0029-release-identity.md)).
What each release speaks is in [docs/VERSIONS.md](docs/VERSIONS.md).

## v0.12.0 (unreleased)

The first release with a name.

- **Format minors** (SPEC 2.1.1): a network or neuron file may say `"version": "0.N"`, and is then held to
  the fields of minors up to N. Every field has its minor, from 0.0 (decision 0001) to 0.12 (a link's
  `label`, decision 0026). `0` accepts every field, as before; `0.0` is the number `0` (#97's `version` half).
- **The contract in the binary**: `neuron-engine --version --contract` prints the engine version, commit,
  format, trace, level 1 and wire versions, and the SHA-256 of the SPEC, CONFORMANCE, TRACE and both
  schemas it embeds; MCP's `initialize` carries the same in `serverInfo.contract`. `--version` keeps its
  one line of three words.
- The engine, the package and a trace's `library` field report `0.12.0`, not `0.0.0`.
- 392 conformance fixtures (a `version/` area and two neuron-file fixtures added), 10 probes.
