#!/bin/sh
# Builds the Node addon and the Python module with the compartment calls into an empty directory.
#
#   sh scripts/sdk_build.sh OUT
#
# SDK_ALLOC=1 gives the Node addon the jemalloc allocator (the crate must be fetched or vendored).
#
# The `addon` profile, not `release`: a release build of these libraries does not load on macOS 27.
set -eu
[ $# -eq 1 ] || { echo "usage: sh scripts/sdk_build.sh OUT" >&2; exit 2; }
repo=$(cd "$(dirname "$0")/.." && pwd)
mkdir -p "$1"
out=$(cd "$1" && pwd)
python3 "$repo/scripts/node_addon_built.py" --cargo "${CARGO:-cargo}" --features "sdk18${SDK_ALLOC:+,sdk-alloc}" --into "$out"
target=${CARGO_TARGET_DIR:-$repo/.dev/rust-target}
(cd "$repo/rust" && CARGO_TARGET_DIR="$target" "${CARGO:-cargo}" build --locked --profile addon -p dostoevsky-py --features sdk18,bundle)
suffix=so
[ "$(uname)" != Darwin ] || suffix=dylib
cp "$target/addon/libdostoevsky_py.$suffix" "$out/pydostoevsky.abi3.so"
