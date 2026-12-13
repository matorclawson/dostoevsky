#!/bin/bash
# Tiny bounded OOM experiment, only through the installed gate runner.
set -euo pipefail
: "${ZEO_RESULT:?runner result directory required}"
exec >"$ZEO_RESULT/memory-enforcement.log" 2>&1
date -u +%FT%TZ
systemd-run --user --scope --quiet -p MemoryMax=128M -p MemorySwapMax=0 -p OOMPolicy=continue /bin/bash -c '
  set -euo pipefail
  cg=$(cut -d: -f3 /proc/self/cgroup)
  [[ "$cg" == /* && "$cg" != *..* ]]
  root="/sys/fs/cgroup$cg"
  [[ $(cat "$root/memory.max") == 134217728 ]]
  [[ $(cat "$root/memory.swap.max") == 0 ]]
  [[ $(cat "$root/memory.oom.group") == 0 ]]
  before=$(grep "^oom_kill " "$root/memory.events.local" | cut -d " " -f2)
  [[ "$before" =~ ^[0-9]+$ ]]
  export EXPECTED_CGROUP="$cg"
  set +e
  timeout 20s python3 -c "import os; c=open(\"/proc/self/cgroup\").read().strip().split(\":\",2)[2]; assert c==os.environ[\"EXPECTED_CGROUP\"]; print(\"child cgroup=\"+c,flush=True); a=bytearray(256*1024*1024); print(len(a),flush=True)"
  status=$?
  set -e
  after=$(grep "^oom_kill " "$root/memory.events.local" | cut -d " " -f2)
  printf "memory.max=134217728 swap.max=0 child_exit=%s oom_kill_before=%s oom_kill_after=%s\n" "$status" "$before" "$after"
  [[ "$status" == 137 && "$after" =~ ^[0-9]+$ ]]
  ((after > before))
  echo "bounded memory enforcement observed"
'
