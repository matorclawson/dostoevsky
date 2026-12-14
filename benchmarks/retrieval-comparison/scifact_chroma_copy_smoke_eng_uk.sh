#!/bin/bash
printf "%s\n" "Historical ENG-UK script disabled; Dostoevsky workloads require the Linux gate-job route." >&2
exit 1
set -euo pipefail
root=/Users/Shared/zeo
case "$PWD" in "$root"/jobs/*) ;; *) exit 1;; esac
export TMPDIR="$root/tmp" PYTHONDONTWRITEBYTECODE=1
free_kib() { df -Pk "$root" | awk 'NR==2 {print $4}'; }
test "$(free_kib)" -ge 52428800 || exit 1
main_pid=$$
(while kill -0 "$main_pid" 2>/dev/null; do free=$(free_kib); printf '%s %s\n' "$(date -u +%FT%TZ)" "$free" >> free-kib.log; if test "$free" -lt 52428800; then kill -TERM "$main_pid"; exit 1; fi; sleep 5; done) & monitor=$!
cleanup() { kill "$monitor" 2>/dev/null || true; wait "$monitor" 2>/dev/null || true; }
trap cleanup EXIT
"$root/bin/python3" copy_baseline.py --source "$root/jobs/dostoevsky-benchmarks-scifact-chroma-state-20261213-02/chroma-db" --destination "$PWD/copy" --receipt "$PWD/copy-receipt.json"
shasum -a 256 copy-receipt.json > receipts.sha256
df -g "$root" > disk-after.txt
