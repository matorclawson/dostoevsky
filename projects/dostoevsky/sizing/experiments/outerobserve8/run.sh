#!/bin/bash
set -euo pipefail
umask 077
d=$1; cd "$d"; mkdir packet mount outside; p="$d/packet"; device=
finish() {
 rc=$?
 if [[ -n "$device" ]]; then /usr/bin/hdiutil detach "$device" > "$p/detach.txt" 2>&1 || rc=1; fi
 echo "$rc" > "$p/EXIT.txt"
 (cd "$p" && find . -type f ! -name SHA256SUMS -print | LC_ALL=C sort | xargs shasum -a 256 > SHA256SUMS)
 exit "$rc"
}
trap finish EXIT
[[ "$(hostname -s):$(uname -sm):$(id -un)" == 'ENG-UK-0006:Darwin arm64:zeogate' ]]
shasum -a 256 -c INPUTS.sha256 > "$p/INPUTS-VERIFY.txt"
/usr/bin/hdiutil create -size 16m -fs HFS+ -volname dost-outer "$d/bounded.dmg" > "$p/create.out" 2> "$p/create.err"
/usr/bin/hdiutil attach -nobrowse -mountpoint "$d/mount" "$d/bounded.dmg" > "$p/attach.out" 2> "$p/attach.err"
device=$(/usr/bin/awk '/^\/dev\// {print $1; exit}' "$p/attach.out"); [[ -n "$device" ]]
mkdir "$d/mount/ok" "$d/mount/fail"
/usr/bin/clang -Wall -Wextra -Werror -O2 pidinfo.c -o pidinfo > "$p/compile.out" 2> "$p/compile.err"
cp workload.py pidinfo "$d/mount/ok/"; cp workload.py pidinfo "$d/mount/fail/"
cat > "$d/profile.sb" <<PROFILE
(version 1)
(allow default)
(deny file-write*)
(allow file-write* (subpath "$d/mount"))
PROFILE
cp "$d/profile.sb" "$p/profile.sb"
export PYTHONDONTWRITEBYTECODE=1
/usr/bin/python3 observe.py "$d/profile.sb" "$d/mount/ok" "$d/outside" ok > "$p/ok.json" 2> "$p/ok.err"
/usr/bin/python3 observe.py "$d/profile.sb" "$d/mount/fail" "$d/outside" fail > "$p/fail.json" 2> "$p/fail.err"
