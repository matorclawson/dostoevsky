#!/bin/bash
# Run inside dt host-lock in a fresh ENG-UK ZEO_ROOT/jobs stage.
# The full runner remains capped at 1,000 until admission is implemented.
set -euo pipefail
[[ $# == 7 ]] || { echo 'usage: run-pinned.sh JOB REF COMMIT TREE RECORDS SIZE_SHA256 MARGIN_GIB' >&2; exit 2; }
job=$1 ref=$2 commit=$3 tree=$4 records=$5 size_sha=$6 margin=$7
[[ "$job" == /Users/Shared/zeo/jobs/* && "$ref" == refs/* && "$commit" =~ ^[0-9a-f]{40}$ && "$tree" =~ ^[0-9a-f]{40}$ && "$size_sha" =~ ^[0-9a-f]{64}$ && "$records" =~ ^[1-9][0-9]*$ && "$margin" =~ ^[1-9][0-9]*$ ]] || { echo 'invalid parameters' >&2; exit 2; }
[[ ${#records} -le 4 && "$records" -le 1000 ]] || { echo 'large-run admission is not implemented' >&2; exit 2; }
[[ "$(hostname -s):$(id -un)" == ENG-UK-0006:zeogate ]] || { echo 'wrong host or identity' >&2; exit 2; }
export ZEO_ROOT=/Users/Shared/zeo PYTHONDONTWRITEBYTECODE=1
exec /usr/bin/python3 "$job/close-fds-exec.py" /usr/bin/python3 "$job/observe-orchestration.py" --job "$job" -- /bin/bash "$job/orchestrate-pinned.sh" "$@"
