# agent-neuron

A specification for agent-neurons (wrappers around any program, wired together
by a JSON network file), its conformance fixtures, and the Rust engine that
runs it (`rust-engine/`, the `neuron-engine` binary). Read
[CONTRIBUTING.md](CONTRIBUTING.md) for the commands, the layout and the
gotchas; [docs/SPEC.md](docs/SPEC.md) is the specification.

- Before you finish, run `npm run engine:fmt`, `npm run engine:clippy` and the tests of what you changed (`cargo test --release --test <name>`),
  and the fixtures if a run behaves differently (`npm run conform`). CI is the full gate, on every pull request: don't run all of `npm run check`
  on a commit that CI is about to check. CI has no Mac for now, so after a change to `confine.rs`, `host.rs` or `proxy.rs` run
  `cargo test --release --test confine --test real` on one: CI tests confinement on Linux alone (`hold.rs`).
- `spec/fixtures/` is the contract: change a fixture only with the SPEC text it
  pins, and never edit an `expect` to make a test pass.
- Keep the neuron interface small: prefer an option to a method, and a default
  that does nothing to a setting everyone must learn.
- Use made-up data in fixtures, examples and traces: no real names, emails or paths.
