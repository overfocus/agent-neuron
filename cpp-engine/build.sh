#!/bin/sh
# Builds cpp-engine/build/neuron-engine-cpp with FTLC (https://rysana.com/ftlc), or with the
# compiler in CXX: `CXX=g++ ./build.sh`. FTLC links only what it compiles, and the engine uses
# the C++ standard library alone, so the build needs nothing else.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
cxx=${CXX:-}
if [ -z "$cxx" ]; then
    if command -v ftlc > /dev/null; then cxx=ftlc
    elif [ -x "$HOME/.ftlc/bin/ftlc" ]; then cxx="$HOME/.ftlc/bin/ftlc"
    else echo "build.sh: no ftlc on PATH or in ~/.ftlc/bin; install it (https://rysana.com/ftlc) or set CXX" >&2; exit 1; fi
fi
version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$here/../rust-engine/Cargo.toml" | head -1)
mkdir -p "$here/build"
case "$(basename "$cxx")" in
    ftlc*) flags="-Werror" ;;
    *) flags="-std=c++23 -O2 -Wall -Wextra -Werror" ;;
esac
# shellcheck disable=SC2086
"$cxx" $flags -DNEURON_ENGINE_VERSION="\"$version\"" -o "$here/build/neuron-engine-cpp" "$here"/src/*.cpp ${CXXFLAGS:-}
echo "built $here/build/neuron-engine-cpp with $cxx"
