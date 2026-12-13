#!/bin/bash
set -euo pipefail
umask 077
d=$1; cd "$d"; mkdir packet result; p="$d/packet"
finish() { rc=$?; test ! -d "$d/result" || cp -R "$d/result" "$p/result"; echo "$rc" > "$p/EXIT.txt"; (cd "$p" && find . -type f ! -name SHA256SUMS -print | LC_ALL=C sort | xargs shasum -a 256 > SHA256SUMS); exit "$rc"; }
trap finish EXIT
[[ "$(hostname -s):$(uname -sm):$(id -un)" == 'ENG-UK-0006:Darwin arm64:zeogate' ]]
shasum -a 256 -c INPUTS.sha256 > "$p/INPUTS-VERIFY.txt"
printf '(version 1)\n(allow default)\n(deny file-write*)\n(allow file-write* (subpath "%s/result"))\n(deny process-fork)\n' "$d" > "$d/leaf.sb"
export ZEO_ROOT=/Users/Shared/zeo PYTHONDONTWRITEBYTECODE=1 LEAF_PROFILE="$d/leaf.sb"
source=/Users/Shared/zeo/jobs/dost-runnerfds1.anTKooKt/build
/usr/bin/python3 "$d/full-runner.py" --build-dir "$source" --source-commit fdb9f7f317f3f5b40b25c7390ee9df3c5628a56d --source-tree 410c54cb0712ebf8b163fbfe971cbe4ec652f958 --cli "$source/source/.dev/rust-target/release/dostoevsky" --reopen-probe "$source/source/.dev/rust-target/release/examples/sizing-reopen" --sizes "$d/sizes.txt" --records 8 --job "$d/result" --margin-gib 1 > "$p/RUN.stdout" 2> "$p/RUN.stderr"
