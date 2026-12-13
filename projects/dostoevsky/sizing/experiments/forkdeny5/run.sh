#!/bin/bash
set -euo pipefail
umask 077
d=$1; cd "$d"; mkdir packet allowed; p="$d/packet"
finish() { rc=$?; echo "$rc" > "$p/EXIT.txt"; (cd "$p" && find . -type f ! -name SHA256SUMS -print | LC_ALL=C sort | xargs shasum -a 256 > SHA256SUMS); exit "$rc"; }
trap finish EXIT
[[ "$(hostname -s):$(uname -sm):$(id -un)" == 'ENG-UK-0006:Darwin arm64:zeogate' ]]
shasum -a 256 -c INPUTS.sha256 > "$p/INPUTS-VERIFY.txt"
printf '(version 1)\n(allow default)\n(deny file-write*)\n(allow file-write* (subpath "%s/allowed"))\n' "$d" > "$d/base.sb"
printf '(version 1)\n(allow default)\n(deny file-write*)\n(allow file-write* (subpath "%s/allowed"))\n(deny process-fork)\n' "$d" > "$d/leaf.sb"
/usr/bin/python3 "$d/control.py" "$d" > "$p/result.json" 2> "$p/result.err"
