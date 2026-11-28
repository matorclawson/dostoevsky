#!/usr/bin/env bash
# Writes the receipts that depend on the machine and the toolchains into a directory:
#
#   scripts/rust_receipts.sh rust/receipts/gate/<name>
#
# environment.txt             the machine, the Go and Rust in use, and where the subtle crate comes from
# crc32c-backend.txt          which CRC-32C implementation the rows went through (sse4.2, armv8-crc or table)
# differential-selftest.txt   the differential runner against its stand-in drivers, the one that stops reading its
#                             input (the write deadline) among them
# differential-go-go.txt      the Go driver against itself with the seam fixed, six runs
# differential-go-rust.txt    the Go driver against the Rust driver, every trace
#
# It builds both drivers first. It writes NOT_RUN lines for what this machine is not: a receipt made with another Go
# than the one go.mod pins, or against a subtle that is not the locked one, says so in its first lines.
set -eu
set -o pipefail
root=$(cd "$(dirname "$0")/.." && pwd -P)
cd "$root"
out=${1:?give the directory to write the receipts into}
mkdir -p "$out"
export PYTHONDONTWRITEBYTECODE=1

pinned=$(sed -n 's/^toolchain //p' go.mod)
have=$(go env GOVERSION)
subtle=$(cd rust && cargo metadata --format-version 1 --offline 2>/dev/null | tr ',' '\n' | grep -A0 '"id":"[^"]*subtle' | head -1 || true)
{
 echo "machine: $(uname -s) $(uname -m), $(getconf _NPROCESSORS_ONLN) processors"
 echo "rust: $(cd rust && rustc --version)"
 echo "go: $have (go.mod pins $pinned)"
 [ "$have" = "$pinned" ] || echo "NOT_RUN: the pinned Go. These receipts were made with $have."
 case "$subtle" in
 *registry*) echo "subtle: the locked crate from the registry" ;;
 *path+file*) echo "NOT_RUN: the locked subtle crate. This build used a stand-in from a local path, on a machine with no registry." ;;
 *) echo "NOT_RUN: the locked subtle crate. Where this build took it from could not be read." ;;
 esac
 [ "$(uname -m)" = aarch64 ] || [ "$(uname -m)" = arm64 ] || echo "NOT_RUN: ARM64. This machine is $(uname -m)."
} > "$out/environment.txt"

mkdir -p .dev/bin
go build -o .dev/bin/dost-conform ./cmd/dost-conform
(cd rust && cargo build --release --bin dost-conform >/dev/null 2>&1)
go_driver=.dev/bin/dost-conform
rust_driver=.dev/rust-target/release/dost-conform

(cd rust && cargo test -p dostoevsky-format --test go_vectors crc32c_matches_go -- --nocapture 2>&1 | grep -E 'crc32c backend|test result') > "$out/crc32c-backend.txt"
python3 scripts/differential_selftest.py > "$out/differential-selftest.txt" 2>&1
{
 echo '$ scripts/differential.py --engine go=GO --engine again=GO      (six runs)'
 for run in 1 2 3 4 5 6; do
  python3 scripts/differential.py --engine go=$go_driver --engine again=$go_driver 2>/dev/null > "$out/.last" || true
  tail -1 "$out/.last"
 done
 echo
 echo "the last run in full:"
 cat "$out/.last"
} > "$out/differential-go-go.txt"
rm -f "$out/.last"
{
 echo '$ scripts/differential.py --engine go=GO --engine rust=RUST'
 status=0
 python3 scripts/differential.py --engine go=$go_driver --engine rust=$rust_driver 2>/dev/null | cut -c1-260 || status=$?
 echo "exit status $status"
} > "$out/differential-go-rust.txt"
echo "wrote $(ls "$out" | wc -l) files into $out"
cat "$out/environment.txt"
