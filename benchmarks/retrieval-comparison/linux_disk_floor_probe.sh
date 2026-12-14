#!/bin/bash
# Synthetic floor-crossing stop check, not a production disk watchdog.
set -euo pipefail
: "${ZEO_RESULT:?runner result directory required}"
: "${ZEO_STAGE:?runner stage required}"
if [[ ${1:-} == inside ]]; then
  echo "$$" > "$ZEO_RESULT/workload.pid"
  touch "$ZEO_RESULT/workload.ready"
  exec sleep 20
fi
exec >"$ZEO_RESULT/disk-floor-probe.log" 2>&1
date -u +%FT%TZ
unit="$(basename "$ZEO_STAGE").scope"
cleanup() { systemctl --user stop "$unit" >/dev/null 2>&1 || true; }
trap cleanup EXIT
systemd-run --user --scope --quiet --unit="$unit" -p MemoryMax=128M -p CPUQuota=25% /bin/bash "$0" inside &
scope_pid=$!
for ((i=0; i<100; i++)); do
  [[ -e "$ZEO_RESULT/workload.ready" ]] && break
  kill -0 "$scope_pid" 2>/dev/null || break
  sleep 0.1
done
[[ -e "$ZEO_RESULT/workload.ready" ]]
child=$(cat "$ZEO_RESULT/workload.pid")
[[ "$child" =~ ^[0-9]+$ ]]
free_kib=$(df -Pk "$ZEO_RESULT" | awk 'NR == 2 {print $4}')
[[ "$free_kib" =~ ^[0-9]+$ ]]
# Deliberately above observed free space: no real disk is filled for this test.
simulated_floor_kib=$((free_kib + 1048576))
printf 'free_kib=%s simulated_floor_kib=%s\n' "$free_kib" "$simulated_floor_kib"
((free_kib < simulated_floor_kib))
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
  printf 'workload_final_state=%s\n' "$state"
  [[ "$state" == Z ]]
else
  echo 'workload_final_state=absent'
fi
echo 'simulated floor crossing stopped workload'
