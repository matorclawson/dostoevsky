#!/bin/sh
set -eu
version=$1
root=$(pwd -P)
name=dostoevsky-$version
# A release may not silently include untracked or ignored contract inputs.
if [ "${2:-build}" = build ] && top=$(git rev-parse --show-toplevel 2>/dev/null) && [ "$(cd "$top" && pwd -P)" = "$root" ]; then
 left=$(git status --porcelain --ignored --untracked-files=all -- contracts)
 [ -z "$left" ] || { printf 'release: contracts/ differs from what git tracks:\n%s\n' "$left" >&2; exit 1; }
fi
mkdir -p dist
stage=$(mktemp -d "$root/dist/.release.XXXXXX")
trap 'rm -rf -- "$stage"' EXIT
if [ "${2:-build}" = build ]; then
 mkdir "$stage/$name"
 cp LICENSE README.md CHANGELOG.md VERSION Makefile "$stage/$name/"
 cp -R examples scripts docs benchmarks clients contracts rust "$stage/$name/"
 mkdir "$stage/$name/cmd"
 cp -R cmd/plots "$stage/$name/cmd/"
 # Release from source, never from accumulated test/build artifacts.
 find "$stage/$name" -type d \( -name __pycache__ -o -name target -o -name .dev \) -prune -exec rm -rf {} +
 python3 - "$stage" "$name" <<'PY'
import gzip,hashlib,os,sys,tarfile
stage,name=sys.argv[1:]; path=os.path.join(stage,name+'.tar.gz')
with open(path,'wb') as raw, gzip.GzipFile(filename='',mode='wb',fileobj=raw,mtime=0) as gz, tarfile.open(fileobj=gz,mode='w') as tar:
 def normalize(info):
  info.uid=info.gid=0;info.uname=info.gname='';info.mtime=0;return info
 root=os.path.join(stage,name)
 paths=[root]
 for parent,dirs,files in os.walk(root,followlinks=False):
  paths.extend(os.path.join(parent,entry) for entry in dirs+files)
 for item in sorted(paths,key=lambda item:os.fsencode(os.path.relpath(item,stage))):
  tar.add(item,arcname=os.path.relpath(item,stage),recursive=False,filter=normalize)
with open(path,'rb') as f:digest=hashlib.sha256(f.read()).hexdigest()
with open(os.path.join(stage,name+'.sha256'),'w') as f:f.write(digest+'  '+name+'.tar.gz\n')
PY
 location=$stage
else
 location=$root/dist
fi
python3 - "$location" "$name" <<'PY'
import hashlib,pathlib,sys
root=pathlib.Path(sys.argv[1]);name=sys.argv[2]
with (root/(name+'.tar.gz')).open('rb') as f:actual=hashlib.sha256(f.read()).hexdigest()
expected=(root/(name+'.sha256')).read_text().split()[0]
if actual!=expected:sys.exit('release checksum mismatch')
PY
mkdir "$stage/check"
tar -xzf "$location/$name.tar.gz" -C "$stage/check"
(cd "$stage/check/$name" && "${MAKE:-make}" rust-build CARGO="${CARGO:-cargo}")
if [ "$location" = "$stage" ]; then mv "$stage/$name.tar.gz" "$stage/$name.sha256" dist/; fi
