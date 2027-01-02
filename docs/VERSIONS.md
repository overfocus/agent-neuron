# Versions

What each release of agent-neuron speaks, per [decision 0029](decisions/0029-release-identity.md). A release is a
tag `v0.N.P` on `main`. Its number is the engine's own: the specification's (1.0 since [decision 0048](decisions/0048-version-1-0.md)) is the network format
column below. (N was the format minor up to v0.15.0.) `neuron-engine --version --contract` prints the same facts for the binary in hand,
with the SHA-256 of each contract text it embeds; the MCP handshake carries them in `serverInfo.contract`.

| Release | Network format | Trace format | Level 1 protocol | Peer wire | Contract digest |
|---|---|---|---|---|---|
| v0.28.0 | `0`, `"0.0"` to `"0.17"`, `"1.0"` and `"1.1"` | 1 | 1 | 2 | `sha256:41406ecacbd9ed8510c3ac35eb87c513da6f031f4bf4f2c46fb3080883e13fd1` |
| v0.27.0 | `0`, `"0.0"` to `"0.17"`, `"1.0"` and `"1.1"` | 1 | 1 | 2 | `sha256:2a5f07fa302f452bf2b924ee034a99a19e5f0a5589b0a639553abda2edcbb9a3` |
| v0.26.0 | `0`, `"0.0"` to `"0.17"`, `"1.0"` and `"1.1"` | 1 | 1 | 2 | `sha256:2a5f07fa302f452bf2b924ee034a99a19e5f0a5589b0a639553abda2edcbb9a3` |
| v0.25.0 | `0`, `"0.0"` to `"0.17"`, `"1.0"` and `"1.1"` | 1 | 1 | 2 | `sha256:a1f7dbef94cf8ab7ac367a62b512df1fa62ff2b75f0f841c077019fdd731700c` |
| v0.24.0 | `0`, `"0.0"` to `"0.17"`, `"1.0"` and `"1.1"` | 1 | 1 | 2 | `sha256:6d2cca3885162cff9dc68c77af01399e41d9129ef17aa2d5878027c0a471197f` |
| v0.23.0 | `0` and `"0.0"` to `"0.16"` | 1 | 1 | 2 | `sha256:b44573b8aabc3f94147a215d8f0a2d4f9f1c26708551e5ae92be44e4ed0647ae` |
| v0.22.2 | `0` and `"0.0"` to `"0.16"` | 1 | 1 | 2 | `sha256:2f5ef79cf3978e10c2e34e4ef06371cf7905b5ec37f1991dc90e5465fa608ed7` |
| v0.22.1 | `0` and `"0.0"` to `"0.16"` | 1 | 1 | 2 | `sha256:2f5ef79cf3978e10c2e34e4ef06371cf7905b5ec37f1991dc90e5465fa608ed7` |
| v0.22.0 | `0` and `"0.0"` to `"0.16"` | 1 | 1 | 2 | `sha256:0e3fd5b5a1231f6952bb1f1231b6b08f1105b1e148b9406337f88f10370ceeed` |
| v0.21.0 | `0` and `"0.0"` to `"0.16"` | 1 | 1 | 2 | `sha256:7bd82096553bd03cd4b6614d15fd4b822d02afa23a0b89308502925d6c0e2d88` |
| v0.20.4 | `0` and `"0.0"` to `"0.15"` | 1 | 1 | 2 | `sha256:8061c51bbe25def0d38d7ede3c70d74174330ac7cc6cb731d7f53ec9a12784d6` |
| v0.20.3 | `0` and `"0.0"` to `"0.15"` | 1 | 1 | 2 | `sha256:8061c51bbe25def0d38d7ede3c70d74174330ac7cc6cb731d7f53ec9a12784d6` |
| v0.20.2 | `0` and `"0.0"` to `"0.15"` | 1 | 1 | 2 | `sha256:89aeee3cd997779dcb7c364dece50f09ca8757ee12595ed87011561ad9958df5` |
| v0.20.1 | `0` and `"0.0"` to `"0.15"` | 1 | 1 | 2 | `sha256:fbe441d92786d4d43658b3f8b921395515b31f94d3c9991bad6e9312522f1c27` |
| v0.20.0 | `0` and `"0.0"` to `"0.15"` | 1 | 1 | 2 | `sha256:fbe441d92786d4d43658b3f8b921395515b31f94d3c9991bad6e9312522f1c27` |
| v0.19.1 | `0` and `"0.0"` to `"0.15"` | 1 | 1 | 2 | `sha256:1c82431dd7de544c9c54db0c5d1a59e8c4d04bb38ad9a8b612a18066dad56f71` |
| v0.19.0 | `0` and `"0.0"` to `"0.15"` | 1 | 1 | 2 | `sha256:93b354d9f6b12b1689b1623e5a64e785ce71893c88620f8b580cd4fb6c7477b1` |
| v0.18.3 | `0` and `"0.0"` to `"0.15"` | 1 | 1 | 2 | `sha256:8093019ab6e3e66393755509115a2a9a7900b4d3f69020afc9181d117ce7f3b5` |
| v0.18.2 | `0` and `"0.0"` to `"0.15"` | 1 | 1 | 2 | `sha256:21ecbff8ffc79fcd462722fb710666fdadda15c9aa7614a8c95e789680392a63` |
| v0.18.1 | `0` and `"0.0"` to `"0.15"` | 1 | 1 | 2 | `sha256:9f509f643b635a6499d2f480acd640b9e6944900a678c975340ae090e05e0de8` |
| v0.18.0 | `0` and `"0.0"` to `"0.15"` | 1 | 1 | 2 | `sha256:5ebec3f92f03733db5e5016b59521c35b99b62c0383fd1cce9dd67c5bb10eae9` |
| v0.17.0 | `0` and `"0.0"` to `"0.15"` | 1 | 1 | 2 | `sha256:3d30d42155c4fc33148583726c350bab677397ed2e53b7e56891663982ae0354` |
| v0.16.0 | `0` and `"0.0"` to `"0.15"` | 1 | 1 | 2 | `sha256:ab4538faba13a4e1c742218a85fd39ae524842bb2aa2375a83cee03db373f03f` |
| v0.15.0 | `0` and `"0.0"` to `"0.14"` | 1 | 1 | 1 | `sha256:b9f67d9552e3deb65631dac52b57278e0c90c9acf3327ceea30ec106ea6f2db7` |
| v0.14.0 | `0` and `"0.0"` to `"0.14"` | 1 | 1 | 1 | `sha256:302fdd669680f8a0ba15ad962202614bc2ff45c43f110a434f4718957b2aaac7` |
| v0.13.0 | `0` and `"0.0"` to `"0.13"` | 1 | 1 | 1 | `sha256:e17d88d38498a283bafc45aa83cc61bc2758b78c5c8716465847a102db3f0522` |
| v0.12.0 | `0` and `"0.0"` to `"0.12"` | 1 | 1 | 1 | `sha256:d6efc9c63aad6e2da8bc19114069806d7f12cf62594873ebba6a724dd7f72f29` |

A file that names a minor runs on every release whose format reaches it; a file that says `0` runs on a
release that knows every field it uses. The trace and level 1 versions are each `1` and gain a minor
only when one of them gains a field. The wire version is `2` since decision 0030 step 4 (many calls on one
connection): `--version --contract` reports the highest the engine speaks, and it still drives and serves
version 1. (Releases up to v0.15.0 spoke wire `1`; v0.16.0 is the first to speak `2`.)

The minor of each network field is the table in [SPEC 2.1.1](SPEC.md#211-the-formats-minor-version-normative).
