#!/bin/sh
# Builds the engine people download, for Mac and Linux, on a Mac:
#   scripts/release.sh                   builds into rust-engine/target/dist/, and nothing leaves this computer
#   scripts/release.sh --draft <notes>   and puts them on GitHub as a draft release, which nobody sees until a person publishes it
# It needs the four targets below (`rustup target add`).
set -eu
cd "$(dirname "$0")/.."
TARGETS="aarch64-apple-darwin x86_64-apple-darwin aarch64-unknown-linux-musl x86_64-unknown-linux-musl"
REPO=overfocus/agent-neuron
version=$(sed -n 's/^version = "\(.*\)"/\1/p' rust-engine/Cargo.toml | head -1)
commit=$(git rev-parse HEAD)
target=${CARGO_TARGET_DIR:-$PWD/rust-engine/target}
dist=$PWD/rust-engine/target/dist
fail() { echo "$*" >&2; exit 1; }

case "${1:-}" in
"") ;;
--draft)
    notes=${2:-}
    [ -f "$notes" ] || fail "say which file has the notes: scripts/release.sh --draft <file>"
    [ -z "$(git status --porcelain)" ] || fail "there are changes that are not committed"
    # What a tag names and what people download are the same commit (decision 0029).
    tagged=$(git ls-remote origin "refs/tags/v$version^{}" "refs/tags/v$version" | sort -k2 | tail -1 | cut -f1)
    [ -n "$tagged" ] || fail "v$version has no tag on GitHub yet"
    [ "$commit" = "$tagged" ] || fail "this is not the commit that v$version names"
    ! gh release view "v$version" -R "$REPO" >/dev/null 2>&1 || fail "v$version has a release already"
    ;;
*) fail "usage: scripts/release.sh [--draft <notes>]" ;;
esac

# Rust writes the paths of its sources into a program, and those would name the person who built it.
export RUSTFLAGS="--remap-path-prefix=$PWD=agent-neuron --remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=cargo --remap-path-prefix=${RUSTUP_HOME:-$HOME/.rustup}=rustup"
export MACOSX_DEPLOYMENT_TARGET=11.0
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld

mkdir -p "$dist"
rm -f "$dist"/neuron-engine-*.tar.gz "$dist/SHA256SUMS" "$dist/install.sh"
for t in $TARGETS; do
    echo "$t"
    cargo build -q --release --locked --bin neuron-engine --target "$t" --manifest-path rust-engine/Cargo.toml
    out=$dist/$t
    mkdir -p "$out"
    cp "$target/$t/release/neuron-engine" LICENSE "$out/"
    ! grep -qaF "$HOME" "$out/neuron-engine" || fail "$out names the home folder of whoever built it"
    # The program says which commit it is, and `-dirty` if it is not quite that one.
    grep -qaF "$commit" "$out/neuron-engine" || fail "$out was not built from $commit"
    [ "${1:-}" != --draft ] || ! grep -qaF "$commit-dirty" "$out/neuron-engine" || fail "$out was built from changed sources"
    COPYFILE_DISABLE=1 tar --uid 0 --gid 0 --uname '' --gname '' -czf "$dist/neuron-engine-$t.tar.gz" -C "$out" neuron-engine LICENSE
done
cp scripts/install.sh "$dist/install.sh"
(cd "$dist" && shasum -a 256 neuron-engine-*.tar.gz >SHA256SUMS && cat SHA256SUMS)

if [ "${1:-}" = --draft ]; then
    title=$(head -1 "$notes")
    tail -n +2 "$notes" >"$dist/notes.md"
    gh release create "v$version" -R "$REPO" --draft --verify-tag --title "$title" --notes-file "$dist/notes.md" \
        "$dist"/neuron-engine-*.tar.gz "$dist/SHA256SUMS" "$dist/install.sh"
    echo "A draft. Nobody sees it until you publish it."
fi
