#!/bin/bash
# Read-only verification; run in a fresh Mac mini ZEO_ROOT/jobs directory.
set -euo pipefail
root=/Volumes/ZeoWorkCS/zeo
case "$PWD" in "$root"/jobs/*) ;; *) exit 1;; esac
export TMPDIR="$root/tmp" XDG_CACHE_HOME="$root/tmp"
wheel=chromadb-1.5.9-cp39-abi3-macosx_11_0_arm64.whl
curl -fsSLo "$wheel" https://files.pythonhosted.org/packages/34/4c/adcef1f4e82a2ef69ccd3711d55fc289193d54c4c0ff7a0292a3631db46f/chromadb-1.5.9-cp39-abi3-macosx_11_0_arm64.whl
printf '%s  %s\n' 814b9c95617377f6501e5757d63dfddb554a283a7739c87b9fa573850174e6f3 "$wheel" | shasum -a 256 -c -
gh attestation verify "$wheel" --repo chroma-core/chroma --format json > verification.json 2> verification.log
python3 - <<'PY'
import hashlib, json
from pathlib import Path
v = json.loads(Path('verification.json').read_text())
if len(v) != 1:
    raise ValueError('expected exactly one verified attestation')
r = v[0]['verificationResult']
c = r['signature']['certificate']
s = r['statement']
digest = '814b9c95617377f6501e5757d63dfddb554a283a7739c87b9fa573850174e6f3'
commit = '11f3c7435e71024aa0a2b53710a28d3289d922d1'
subjects = s['subject']
if len(subjects) != 1 or subjects[0]['digest'].get('sha256') != digest:
    raise ValueError('unexpected verified subject')
if c['sourceRepositoryURI'] != 'https://github.com/chroma-core/chroma' or c['sourceRepositoryDigest'] != commit or c['sourceRepositoryRef'] != 'refs/tags/1.5.9':
    raise ValueError('unexpected verified source identity')
deps = s['predicate']['buildDefinition']['resolvedDependencies']
if not any(d.get('digest', {}).get('gitCommit') == commit for d in deps):
    raise ValueError('source commit missing from verified statement')
summary = {'status': 'verified', 'wheel_sha256': digest, 'source_repository': c['sourceRepositoryURI'],
           'source_commit': commit, 'source_ref': c['sourceRepositoryRef'], 'build_signer': c['buildSignerURI'],
           'runner_environment': c['runnerEnvironment'], 'run': c['runInvocationURI'],
           'verification_json_sha256': hashlib.sha256(Path('verification.json').read_bytes()).hexdigest(),
           'boundary': 'GitHub attestation verified with gh; identifies release workflow and source revision, not reproducible build or runtime branch'}
with open('summary.json', 'x') as out:
    json.dump(summary,out,indent=2); out.write('\n')
PY
shasum -a 256 summary.json verification.json > receipts.sha256
