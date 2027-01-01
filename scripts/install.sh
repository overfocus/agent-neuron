#!/bin/sh
# Installs neuron-engine, ready built, for Mac and Linux:
#   curl -fsSL https://github.com/overfocus/agent-neuron/releases/latest/download/install.sh | sh
# It puts one program into ~/.local/bin (or the folder in BIN), and changes nothing else.
set -eu

main() {
    from=${FROM:-https://github.com/overfocus/agent-neuron/releases/latest/download}
    bin=${BIN:-$HOME/.local/bin}
    say() { echo "neuron-engine: $*" >&2; }

    case "$(uname -s)" in
    Darwin) os=apple-darwin ;;
    Linux) os=unknown-linux-musl ;;
    *) say "there is no ready-built program for $(uname -s). It runs on Mac and Linux"; exit 1 ;;
    esac
    case "$(uname -m)" in
    arm64 | aarch64) cpu=aarch64 ;;
    x86_64 | amd64) cpu=x86_64 ;;
    *) say "there is no ready-built program for $(uname -m). With Rust: cargo install --git https://github.com/overfocus/agent-neuron --branch main --locked agent-neuron-engine-rs"; exit 1 ;;
    esac
    # A terminal that runs under Rosetta says x86_64 on an Apple chip.
    [ "$os" != apple-darwin ] || [ "$(sysctl -n hw.optional.arm64 2>/dev/null || true)" != 1 ] || cpu=aarch64

    file=neuron-engine-$cpu-$os.tar.gz
    dir=$(mktemp -d)
    trap 'rm -rf "$dir"' EXIT
    curl -fsSL -o "$dir/$file" "$from/$file"
    curl -fsSL -o "$dir/SHA256SUMS" "$from/SHA256SUMS"
    want=$(awk -v f="$file" '$2 == f { print $1 }' "$dir/SHA256SUMS")
    if command -v sha256sum >/dev/null; then got=$(sha256sum "$dir/$file"); else got=$(shasum -a 256 "$dir/$file"); fi
    if [ -z "$want" ] || [ "$want" != "${got%% *}" ]; then
        say "what was downloaded is not what was published, so nothing was installed"
        exit 1
    fi
    tar -xzf "$dir/$file" -C "$dir"
    mkdir -p "$bin"
    # Moved into place in one step: a run under way goes on with the program it has.
    cp "$dir/neuron-engine" "$bin/.neuron-engine.$$"
    chmod 755 "$bin/.neuron-engine.$$"
    mv -f "$bin/.neuron-engine.$$" "$bin/neuron-engine"
    say "$("$bin/neuron-engine" --version) is in $bin"

    found=$(command -v neuron-engine || true)
    if [ -z "$found" ]; then
        say "your shell does not look there yet. Add this to its settings: export PATH=\"$bin:\$PATH\""
    elif [ "$found" != "$bin/neuron-engine" ]; then
        say "your shell finds another one first: $found"
    fi
    say "to check a network file: neuron-engine check <file>"
}

# Called on the last line, so that a download that breaks off runs nothing.
main
