#!/bin/bash
set -euo pipefail
umask 077
d=$1; cd "$d"; mkdir packet; p="$d/packet"
finish() { rc=$?; echo "$rc" > "$p/EXIT.txt"; (cd "$p" && find . -type f ! -name SHA256SUMS -print | LC_ALL=C sort | xargs shasum -a 256 > SHA256SUMS); exit "$rc"; }
trap finish EXIT
[[ "$(hostname -s):$(uname -sm):$(id -un)" == 'ENG-UK-0006:Darwin arm64:zeogate' ]]
shasum -a 256 -c INPUTS.sha256 > "$p/INPUTS-VERIFY.txt"
printf '(version 1)\n(allow default)\n' > "$d/base.sb"
printf '(version 1)\n(allow default)\n(deny process-fork)\n' > "$d/deny.sb"
/usr/bin/sandbox-exec -f "$d/base.sb" /usr/bin/python3 "$d/control.py" > "$p/base.json" 2> "$p/base.err"
set +e
/usr/bin/sandbox-exec -f "$d/deny.sb" /usr/bin/python3 "$d/control.py" > "$p/deny.json" 2> "$p/deny.err"
rc=$?
set -e
printf '%s\n' "$rc" > "$p/deny-exit.txt"
