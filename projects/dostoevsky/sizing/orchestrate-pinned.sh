#!/bin/bash
# Run inside dt host-lock in a fresh ENG-UK ZEO_ROOT/jobs stage.
# The full runner remains capped at 1,000 until admission is implemented.
set -euo pipefail
umask 077
[[ $# == 7 ]] || { echo 'usage: run-pinned.sh JOB REF COMMIT TREE RECORDS SIZE_SHA256 MARGIN_GIB' >&2; exit 2; }
job=$1 ref=$2 commit=$3 tree=$4 records=$5 size_sha=$6 margin=$7
[[ "$job" == /Users/Shared/zeo/jobs/* && "$ref" == refs/* && "$commit" =~ ^[0-9a-f]{40}$ && "$tree" =~ ^[0-9a-f]{40}$ && "$size_sha" =~ ^[0-9a-f]{64}$ && "$records" =~ ^[1-9][0-9]*$ && "$margin" =~ ^[1-9][0-9]*$ ]] || { echo 'invalid parameters' >&2; exit 2; }
[[ ${#records} -le 4 && "$records" -le 1000 ]] || { echo 'large-run admission is not implemented' >&2; exit 2; }
[[ "$(hostname -s):$(id -un)" == ENG-UK-0006:zeogate ]] || { echo 'wrong host or identity' >&2; exit 2; }
cd "$job"
[[ "$(pwd -P)" == "$job" && ! -e build && ! -e result ]] || { echo 'job path or state invalid' >&2; exit 2; }
shasum -a 256 -c INPUTS.sha256 > orchestration-inputs-verify.txt
actual=$(shasum -a 256 sizes.txt | cut -d' ' -f1)
[[ "$actual" == "$size_sha" ]] || { echo 'size file hash mismatch' >&2; exit 2; }
export ZEO_ROOT=/Users/Shared/zeo PYTHONDONTWRITEBYTECODE=1
/usr/bin/python3 space-guard.py --path "$job" --margin-gib "$margin" -- /bin/bash "$job/build-pinned.sh" "$job" "$ref" "$commit" "$tree" > build-phase.stdout 2> build-phase.stderr
mkdir result
bin="$job/build/source/.dev/rust-target/release/dostoevsky"
probe="$job/build/source/.dev/rust-target/release/examples/sizing-reopen"
/usr/bin/python3 "$job/full-runner.py" --build-dir "$job/build" --source-commit "$commit" --source-tree "$tree" --cli "$bin" --reopen-probe "$probe" --sizes "$job/sizes.txt" --records "$records" --job "$job/result" --margin-gib "$margin" > full-phase.stdout 2> full-phase.stderr
printf 'PASS: pinned build and capped full rehearsal; not large-run admission\n'
