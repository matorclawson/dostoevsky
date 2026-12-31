#!/bin/bash
set -eu
d=$(mktemp -d)
trap 'rm -rf "$d"' EXIT
git init -q "$d/demo"
for i in 1 2;do git -C "$d/demo" -c user.name=test -c user.email=test@example.invalid commit -q --allow-empty -m "c$i";done
git clone -q --depth=1 "file://$d/demo" "$d/shallow"
echo '{"now_ts":1700000000,"lanes":[]}' > "$d/x"
run(){ python3 -IB all-history.py "$d/x" "$d/repos" "$d/out" --min-repos 1 --min-commits 2; }
echo "{\"demo\":\"$d/shallow\"}" > "$d/repos"
if run 2>"$d/fail";then exit 1;fi
grep 'Shallow clones detected' "$d/fail";test ! -e "$d/out"
echo "{\"demo\":\"$d/demo\"}" > "$d/repos"
run
node check.mjs "$d/out/dashboard/zeo-history.dost" "$d/out/PRIVATE.key"

./dost-seal pack "$d/x" "$d/native.dost" --repo "demo=$d/demo" --new-key "$d/native.key"
node check.mjs "$d/native.dost" "$d/native.key"
if ./dost-seal pack "$d/x" "$d/bad.dost" --repo "demo=$d/shallow" --key-file "$d/native.key";then exit 1;fi
test ! -e "$d/bad.dost"
echo 'PASS both Git importers and shallow refusals'

git clone -q --bare "$d/demo" "$d/bare"
echo "{\"demo\":\"$d/bare\"}" > "$d/repos"
python3 -IB all-history.py "$d/x" "$d/repos" "$d/bareout" --min-repos 1 --min-commits 2
git -C "$d/demo" config core.bare true
echo "{\"demo\":\"$d/demo\"}" > "$d/repos"
python3 -IB all-history.py "$d/x" "$d/repos" "$d/coreout" --min-repos 1 --min-commits 2
echo 'PASS bare clone and core.bare work directory'
