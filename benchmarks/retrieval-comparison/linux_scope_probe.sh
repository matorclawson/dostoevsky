#!/bin/bash
# Small control probe, only under the installed gate runner.
set -euo pipefail
: "${ZEO_RESULT:?runner result directory required}"
exec >"$ZEO_RESULT/scope-probe.log" 2>&1
date -u +%FT%TZ
echo 'Requesting a transient user scope: MemoryMax=128M CPUQuota=50%'
systemd-run --user --scope --quiet -p MemoryMax=128M -p CPUQuota=50% /bin/bash -c '
  set -euo pipefail
  cg=$(cut -d: -f3 /proc/self/cgroup)
  [[ "$cg" == /* && "$cg" != *..* ]]
  printf "cgroup=%s\n" "$cg"
  memory=$(cat "/sys/fs/cgroup$cg/memory.max")
  cpu=$(cat "/sys/fs/cgroup$cg/cpu.max")
  printf "memory.max=%s\ncpu.max=%s\n" "$memory" "$cpu"
  [[ "$memory" == 134217728 ]]
  read -r quota period <<< "$cpu"
  [[ "$quota" =~ ^[0-9]+$ && "$period" =~ ^[0-9]+$ ]]
  (( quota * 2 == period ))
  echo "scope limit readback passed"
'
