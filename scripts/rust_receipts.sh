#!/usr/bin/env bash
# Writes one set of receipts for the Rust port into a directory, and fails unless every part of it passed:
#
#   scripts/rust_receipts.sh rust/receipts/<name>
#
# environment.txt             what the receipts were made from and with: the commit and its tree, whether the working
#                             tree was clean, whether Cargo.lock is the committed one, the machine, Go, Rust, and the
#                             version and source of the subtle crate. A line that begins NOT_RUN names something this
#                             machine is not
# rust-check.txt              cargo fmt --check, cargo clippy -D warnings and cargo test, all with --locked
# private-calls.txt           why each example that must not compile does not (scripts/rust_private_calls.py)
# crc32c-backend.txt          which CRC-32C implementation the rows went through (sse4.2, armv8-crc or table)
# differential-selftest.txt   the differential runner against its stand-in drivers
# write-deadline.txt          the self-test's lines for a driver that stops reading its input
# differential-go-go.txt      the Go driver against itself with the seam fixed, six runs, each with its status
# differential-go-rust.txt    the Go driver against the Rust driver, every trace
# conformance.txt             the conformance cases against both engines, each opening the other's stores
# status.txt                  one line for each part: its exit status, and PASS or FAIL
#
# Every part runs whatever the parts before it did, standard error is kept beside standard output, and the script
# exits 0 only if every line of status.txt says PASS, the working tree was clean and no NOT_RUN line was written.
# A pairing of the two engines that differs is a FAIL: while rows of the port are missing, the script fails, and
# status.txt and the two files say where.
set -u
set -o pipefail
root=$(cd "$(dirname "$0")/.." && pwd -P)
cd "$root"
out=${1:?give the directory to write the receipts into}
export PYTHONDONTWRITEBYTECODE=1

# What the receipts are bound to, read before anything is written.
commit=$(git rev-parse HEAD)
tree=$(git rev-parse 'HEAD^{tree}')
dirty=$(git status --porcelain | wc -l | tr -d ' ')
locked=$(git show HEAD:rust/Cargo.lock | cksum)
present=$(cksum < rust/Cargo.lock)
mkdir -p "$out"
clean() { sed -e 's/[[:space:]]*$//' -e "s#$root/##g" -e "s#$root##g"; }

pinned=$(sed -n 's/^toolchain //p' go.mod)
have=$(go env GOVERSION)
# The version of the subtle crate and where the build takes it from: "registry", or "path" for a local stand-in.
subtle=$(cd rust && cargo metadata --format-version 1 --locked 2>/dev/null | python3 -c '
import json, sys
for p in json.load(sys.stdin)["packages"]:
    if p["name"] == "subtle":
        print(p["version"], "registry" if (p["source"] or "").startswith("registry") else "path")' || true)
subtle_version=${subtle%% *}
{
 echo "commit: $commit"
 echo "tree: $tree"
 if [ "$dirty" = 0 ]; then echo "working tree: clean"; else echo "NOT_RUN: a clean working tree. $dirty paths differ from the commit."; fi
 if [ "$locked" = "$present" ]; then echo "Cargo.lock: the committed one; every cargo command ran with --locked"
 else echo "NOT_RUN: the committed Cargo.lock. The one these builds were locked to differs from it."; fi
 echo "machine: $(uname -s) $(uname -m), $(getconf _NPROCESSORS_ONLN) processors"
 echo "rust: $(cd rust && rustc --version); $(cd rust && cargo --version)"
 echo "go: $have (go.mod pins $pinned)"
 [ "$have" = "$pinned" ] || echo "NOT_RUN: the pinned Go. These receipts were made with $have."
 case "$subtle" in
 *' registry') echo "subtle: $subtle_version, the locked crate from the registry" ;;
 *' path') echo "NOT_RUN: the locked subtle crate. This build used a stand-in for $subtle_version from a local path, on a machine with no registry." ;;
 *) echo "NOT_RUN: the locked subtle crate. Where this build took it from could not be read." ;;
 esac
 [ "$(uname -m)" = aarch64 ] || [ "$(uname -m)" = arm64 ] || echo "NOT_RUN: ARM64. This machine is $(uname -m)."
} | clean > "$out/environment.txt"

: > "$out/status.txt"
# part <name> <file> <command...>: runs the command, keeps both of its streams in the file, records its status.
part() {
 local name=$1 file=$2 status=0
 shift 2
 { echo "\$ $*"; "$@" 2>&1; } | clean > "$out/$file" || status=$?
 echo "exit status $status" >> "$out/$file"
 if [ "$status" = 0 ]; then echo "PASS  $status  $name" >> "$out/status.txt"; else echo "FAIL  $status  $name" >> "$out/status.txt"; fi
}

go_driver=.dev/bin/dost-conform
rust_driver=.dev/rust-target/release/dost-conform
mkdir -p .dev/bin
build() { CGO_ENABLED=0 go build -o "$go_driver" ./cmd/dost-conform && (cd rust && cargo build --locked --release --bin dost-conform); }
check() { (cd rust && cargo fmt --check && cargo clippy --locked --all-targets -- -D warnings && cargo test --locked); }
backend() { (cd rust && cargo test --locked -p dostoevsky-format --test go_vectors crc32c_matches_go -- --nocapture) | grep -E 'crc32c backend|test result'; }
deadline() {
 # Both cases must be there and must have passed.
 grep 'a driver that stops reading its input' "$out/differential-selftest.txt"
 [ "$(grep -c '^ok .*a driver that stops reading its input' "$out/differential-selftest.txt")" = 2 ]
}
go_go() {
 local failed=0 run status
 for run in 1 2 3 4 5 6; do
  status=0
  python3 scripts/differential.py --engine go=$go_driver --engine again=$go_driver > "$out/.run" 2>&1 || status=$?
  echo "run $run: exit status $status: $(grep 'comparisons:' "$out/.run" | tail -1)"
  [ "$status" = 0 ] || { failed=1; cat "$out/.run"; }
 done
 echo
 echo "the last run in full:"
 cat "$out/.run"
 rm -f "$out/.run"
 return $failed
}

part "build of both drivers" build.txt build
part "cargo fmt, clippy and test" rust-check.txt check
part "examples that must not compile" private-calls.txt python3 scripts/rust_private_calls.py
part "CRC-32C backend" crc32c-backend.txt backend
part "differential self-test" differential-selftest.txt python3 scripts/differential_selftest.py
part "write deadline" write-deadline.txt deadline
part "differential, Go against Go, six runs" differential-go-go.txt go_go
part "differential, Go against Rust" differential-go-rust.txt python3 scripts/differential.py --engine go=$go_driver --engine rust=$rust_driver
part "conformance, both engines" conformance.txt python3 scripts/conformance.py --engine go=$go_driver --engine rust=$rust_driver

cat "$out/environment.txt" "$out/status.txt"
if grep -q '^FAIL' "$out/status.txt" || grep -q '^NOT_RUN' "$out/environment.txt"; then
 echo "NOT COMPLETE: $(grep -c '^FAIL' "$out/status.txt") parts failed, $(grep -c '^NOT_RUN' "$out/environment.txt") things were not run"
 exit 1
fi
echo "complete"
