#!/bin/bash
# Run only as a zeo-gate-run command; the runner archives ZEO_RESULT.
set -euo pipefail
: "${ZEO_RESULT:?runner result directory required}"
exec >"$ZEO_RESULT/inventory.log" 2>&1
date -u +%FT%TZ
hostname
uname -a
nproc
df -Pk "$ZEO_RESULT"
free -m
cat /proc/self/cgroup
cg=$(awk -F: '$1 == 0 {print $3}' /proc/self/cgroup)
[[ "$cg" == /* && "$cg" != *..* ]]
for f in memory.max memory.current cpu.max pids.max; do
    printf '%s=' "$f"
    cat "/sys/fs/cgroup$cg/$f"
done
printf 'completed\n'
