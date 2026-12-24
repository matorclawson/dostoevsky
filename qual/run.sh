#!/usr/bin/env bash
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
: "${OLD_MODULE:?f044dcc7 sdk18 directory}" "${NEW_MODULE:?b26eb825 sdk18 directory}" "${OUT:?new absolute path outside checkout}"
[[ $OUT == /* && ! -e $OUT && $(uname -sm) == 'Linux x86_64' ]]
[[ $(git rev-parse HEAD) == b26eb825554db0b39538397270c23a679ce527f3 && -z $(git status --porcelain) ]]
mkdir -m 700 "$OUT"
unset PYTHONOPTIMIZE
{ date -u; uname -a; git rev-parse HEAD; git rev-parse HEAD^{tree}; rustc -V; cargo -V; python3 -V; node -v; } > "$OUT/environment.txt"
trap 'echo "exit=$?" >> "$OUT/status.txt"' EXIT
for gate in sdk18-test verify;do
 make "$gate" > "$OUT/$gate.log" 2>&1
 echo "$gate exit 0" >> "$OUT/status.txt"
done
sha256sum "$OLD_MODULE"/pydostoevsky*.so "$NEW_MODULE"/pydostoevsky*.so > "$OUT/modules.txt"
python3 -B "$here/compat_boundary.py" "$OLD_MODULE" "$NEW_MODULE" > "$OUT/compat.log" 2>&1
git status --porcelain > "$OUT/tree-after.txt"
[[ ! -s $OUT/tree-after.txt ]]
echo "compat exit 0" >> "$OUT/status.txt"
