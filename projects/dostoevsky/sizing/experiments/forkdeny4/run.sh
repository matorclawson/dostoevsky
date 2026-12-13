#!/bin/bash
set -euo pipefail
umask 077
d=$1; cd "$d"; mkdir packet allowed; p="$d/packet"
finish() { rc=$?; echo "$rc" > "$p/EXIT.txt"; (cd "$p" && find . -type f ! -name SHA256SUMS -print | LC_ALL=C sort | xargs shasum -a 256 > SHA256SUMS); exit "$rc"; }
trap finish EXIT
[[ "$(hostname -s):$(uname -sm):$(id -un)" == 'ENG-UK-0006:Darwin arm64:zeogate' ]]
shasum -a 256 -c INPUTS.sha256 > "$p/INPUTS-VERIFY.txt"
printf '(version 1)\n(allow default)\n(deny file-write*)\n(allow file-write* (subpath "%s/allowed"))\n' "$d" > "$d/outer.sb"
printf '(version 1)\n(allow default)\n(deny process-fork)\n' > "$d/inner.sb"
printf '(version 1)\n(allow default)\n' > "$d/allow.sb"
/usr/bin/sandbox-exec -f "$d/allow.sb" /usr/bin/python3 "$d/control.py" "$d" > "$p/allow.json" 2> "$p/allow.err"
rm -f "$d/allowed/baseline" "$d/allowed/restricted"
/usr/bin/sandbox-exec -f "$d/outer.sb" /usr/bin/python3 "$d/control.py" "$d" > "$p/write-deny.json" 2> "$p/write-deny.err"
