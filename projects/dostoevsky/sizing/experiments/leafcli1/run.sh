#!/bin/bash
set -euo pipefail
umask 077
d=$1; cd "$d"; mkdir packet allowed denied; p="$d/packet"
finish() { rc=$?; echo "$rc" > "$p/EXIT.txt"; (cd "$p" && find . -type f ! -name SHA256SUMS -print | LC_ALL=C sort | xargs shasum -a 256 > SHA256SUMS); exit "$rc"; }
trap finish EXIT
[[ "$(hostname -s):$(uname -sm):$(id -un)" == 'ENG-UK-0006:Darwin arm64:zeogate' ]]
shasum -a 256 -c INPUTS.sha256 > "$p/INPUTS-VERIFY.txt"
source=/Users/Shared/zeo/jobs/dost-runnerfds1.anTKooKt/build/source/.dev/rust-target/release
cp "$source/dostoevsky" "$d/cli"; cp "$source/examples/sizing-reopen" "$d/reopen"
printf '%s  %s\n' fa09dde8028834d456bc4f0653e2d6e568a3adb47b8ba7efa9ae1e689bb0591e "$d/cli" 621d8f3c495847f0d2666a8eaba5a460337a9fe7a2c6c4c9a662beefa4396c33 "$d/reopen" | shasum -a 256 -c > "$p/BINARIES-VERIFY.txt"
printf '(version 1)\n(allow default)\n(deny file-write*)\n(allow file-write* (subpath "%s/allowed"))\n(deny process-fork)\n' "$d" > "$d/leaf.sb"
/usr/bin/python3 "$d/control.py" "$d" > "$p/result.json" 2> "$p/result.err"
