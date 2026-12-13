#!/bin/sh
# Build one native static library from a clean source checkout using Rust 1.97.0.
set -eu
if [ "$#" -ne 1 ]; then
    echo "usage: $0 OUTPUT_DIRECTORY" >&2
    exit 2
fi
root=$(git rev-parse --show-toplevel)
if [ -n "$(git -C "$root" status --porcelain)" ]; then
    echo 'source checkout must be clean' >&2
    exit 1
fi
case "$(uname -s)-$(uname -m)" in
    Darwin-arm64) platform=darwin-arm64; target=aarch64-apple-darwin ;;
    Linux-aarch64) platform=linux-arm64; target=aarch64-unknown-linux-gnu ;;
    Linux-x86_64) platform=linux-amd64; target=x86_64-unknown-linux-gnu ;;
    *) echo 'unsupported build host' >&2; exit 1 ;;
esac
[ "$(rustc +1.97.0 --version)" = 'rustc 1.97.0 (2d8144b78 2026-07-07)' ] || { echo 'wrong Rust toolchain' >&2; exit 1; }
out=$1
mkdir -p "$out"
out=$(cd "$out" && pwd -P)
[ -z "$(ls -A "$out")" ] || { echo 'output directory must be empty' >&2; exit 1; }
head=$(git -C "$root" rev-parse HEAD)
tree=$(git -C "$root" rev-parse 'HEAD^{tree}')
export CARGO_TARGET_DIR="$out/target" CARGO_NET_OFFLINE=true
(cd "$root/rust" && cargo +1.97.0 build --offline --locked --release --target "$target" -p dostoevsky-capi)
[ -z "$(git -C "$root" status --porcelain)" ] && [ "$(git -C "$root" rev-parse HEAD)" = "$head" ] || { echo 'source changed during build' >&2; exit 1; }
mkdir "$out/artifact"
cp "$out/target/$target/release/libdostoevsky_capi.a" "$out/artifact/"
printf 'commit=%s\ntree=%s\nplatform=%s\ntarget=%s\nrust=%s\n' "$head" "$tree" "$platform" "$target" "$(rustc +1.97.0 --version)" > "$out/artifact/BUILD.txt"
(cd "$out/artifact" && shasum -a 256 libdostoevsky_capi.a BUILD.txt > SHA256SUMS)
