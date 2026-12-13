#!/bin/bash
# Bounded descendant and explicit scope-stop probe, under the gate runner only.
set -euo pipefail
: "${ZEO_RESULT:?runner result directory required}"
: "${ZEO_STAGE:?runner stage required}"
if [[ ${1:-} == inside ]]; then
  cg=$(cut -d: -f3 /proc/self/cgroup)
  setsid sleep 20 &
  child=$!
  child_cg=$(cut -d: -f3 "/proc/$child/cgroup")
  [[ "$cg" == "$child_cg" && "$cg" == /* && "$cg" != *..* ]]
  printf '%s\n' "$child" > "$ZEO_RESULT/child.pid"
  printf 'parent_cgroup=%s\nchild_cgroup=%s\nchild_pid=%s\n' "$cg" "$child_cg" "$child"
  touch "$ZEO_RESULT/ready"
  wait "$child"
  exit 1 # A natural exit is not a successful stop test.
fi
exec >"$ZEO_RESULT/scope-cleanup.log" 2>&1
date -u +%FT%TZ
unit="$(basename "$ZEO_STAGE").scope"
cleanup() { systemctl --user stop "$unit" >/dev/null 2>&1 || true; }
trap cleanup EXIT
systemd-run --user --scope --quiet --unit="$unit" -p MemoryMax=128M -p CPUQuota=25% /bin/bash "$0" inside &
scope_pid=$!
for ((i=0; i<100; i++)); do
  [[ -e "$ZEO_RESULT/ready" ]] && break
  kill -0 "$scope_pid" 2>/dev/null || break
  sleep 0.1
done
[[ -e "$ZEO_RESULT/ready" ]]
child=$(cat "$ZEO_RESULT/child.pid")
[[ "$child" =~ ^[0-9]+$ ]]
systemctl --user stop "$unit"
set +e
wait "$scope_pid"
status=$?
set -e
printf 'scope_runner_exit=%s\n' "$status"
for ((i=0; i<50; i++)); do
  [[ ! -r "/proc/$child/stat" ]] && break
  state=$(awk '{print $3}' "/proc/$child/stat" 2>/dev/null || true)
  [[ "$state" == Z ]] && break
  sleep 0.1
done
if [[ -r "/proc/$child/stat" ]]; then
  state=$(awk '{print $3}' "/proc/$child/stat")
  printf 'child_final_state=%s\n' "$state"
  [[ "$state" == Z ]]
else
  echo 'child_final_state=absent'
fi
echo 'descendant stopped after explicit scope stop'
