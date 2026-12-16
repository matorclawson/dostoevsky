#!/bin/sh
# The cutover measurement: dostoevsky-server of the Go engine against dostoevsky-server of the Rust engine, over
# the wire, by the rules in benchmarks/cutover/RULES.md. Linux only. Run from the repository root with TMPDIR on
# the disk to measure:
#   sh benchmarks/cutover/run.sh GO_SERVER RUST_SERVER SERVE_BIN > cutover.log
# SERVE_BIN is benchmarks/embedded/cmd/serve, built. One line per trial and point on stdout, labeled engine=go or
# engine=rust; the control rounds (Go against itself) are labeled engine=go-a and engine=go-b. A failed trial is
# printed as a FAILED line and never run again. Exit 0: every trial ran. 1: a trial failed. 3: the short trial
# before the rounds failed and no round was run.
set -u
go_bin=${1:?usage: run.sh GO_SERVER RUST_SERVER SERVE_BIN}
rust_bin=${2:?usage: run.sh GO_SERVER RUST_SERVER SERVE_BIN}
serve_bin=${3:?usage: run.sh GO_SERVER RUST_SERVER SERVE_BIN}
rounds=${CUTOVER_ROUNDS:-5}
count=${CUTOVER_COUNT:-2048}
python=${CUTOVER_PYTHON:-python3}
here=$(pwd)
failed=0

trial() { # label binary round count
 if lines=$(ID_NATIVE_BIN="$2" BENCH_NATIVE_SERVER="$here/benchmarks/idpublish/segmented-server.sh" \
   SERVE_BIN="$serve_bin" PYTHONDONTWRITEBYTECODE=1 PYTHONPATH="$here/clients/python" \
   "$python" benchmarks/idpublish/peers.py --engines native --rounds 1 --first-round "$3" --count "$4" 2>"$errlog") \
   && [ "$(printf '%s\n' "$lines" | grep -c '^engine=native ')" -eq 2 ]; then
  printf '%s\n' "$lines" | sed "s/^engine=native /engine=$1 /"
 else
  failed=$((failed + 1))
  printf 'engine=%s round=%s FAILED %s\n' "$1" "$3" "$(tr '\n' ' ' < "$errlog" | cut -c1-300)"
 fi
}

errlog=$(mktemp "${TMPDIR:-/tmp}/cutover-error.XXXXXX") || exit 2
trap 'rm -f "$errlog"' EXIT

# The short trial: is everything there and does each server start, answer, die and come back?
smoke=$(trial go "$go_bin" 1 128; trial rust "$rust_bin" 1 128)
printf '%s\n' "$smoke" | sed 's/^/smoke /' >&2
if printf '%s\n' "$smoke" | grep -q ' FAILED '; then
 echo "the short trial failed: no round was run" >&2
 exit 3
fi

pair() { # round label_a bin_a label_b bin_b
 if [ $(($1 % 2)) -eq 1 ]; then
  trial "$2" "$3" "$1" "$count"; trial "$4" "$5" "$1" "$count"
 else
  trial "$4" "$5" "$1" "$count"; trial "$2" "$3" "$1" "$count"
 fi
}

r=1
while [ "$r" -le "$rounds" ]; do
 pair "$r" go "$go_bin" rust "$rust_bin"
 r=$((r + 1))
done
r=1
while [ "$r" -le "$rounds" ]; do
 pair "$r" go-a "$go_bin" go-b "$go_bin"
 r=$((r + 1))
done
[ "$failed" -eq 0 ]
