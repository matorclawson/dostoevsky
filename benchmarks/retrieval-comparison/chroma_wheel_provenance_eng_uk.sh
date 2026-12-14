#!/bin/bash
printf "%s\n" "Historical ENG-UK script disabled; Dostoevsky workloads require the Linux gate-job route." >&2
exit 1
# Run under dt host-lock in a fresh ENG-UK ZEO_ROOT/jobs directory.
set -euo pipefail
root=/Users/Shared/zeo
case "$PWD" in "$root"/jobs/*) ;; *) exit 1;; esac
free_kib() { df -Pk "$root" | awk 'NR==2 {print $4}'; }
test "$(free_kib)" -ge 52428800 || { echo 'less than 50 GiB free' >&2; exit 1; }
export TMPDIR="$root/tmp" PYTHONDONTWRITEBYTECODE=1
wheel=chromadb-1.5.9-cp39-abi3-macosx_11_0_arm64.whl
binding="$root/jobs/dostoevsky-benchmarks-chroma-locked-20261213-01/.venv/lib/python3.12/site-packages/chromadb_rust_bindings/chromadb_rust_bindings.abi3.so"
curl -fsSLo pypi-release.json https://pypi.org/pypi/chromadb/1.5.9/json
curl -fsSLo "$wheel" https://files.pythonhosted.org/packages/34/4c/adcef1f4e82a2ef69ccd3711d55fc289193d54c4c0ff7a0292a3631db46f/chromadb-1.5.9-cp39-abi3-macosx_11_0_arm64.whl
curl -sS -o provenance-response.json -w '%{http_code}\n' "https://pypi.org/integrity/chromadb/1.5.9/$wheel/provenance" > provenance-http-status.txt
"$root/bin/python3" - "$wheel" "$binding" <<'PY'
import hashlib, json, sys, zipfile
from pathlib import Path
wheel, binding = map(Path, sys.argv[1:])
expected = '814b9c95617377f6501e5757d63dfddb554a283a7739c87b9fa573850174e6f3'
installed_expected = 'e24fa03b6d0c87827332323706899c5edb92da36cac996bec238eb5c23b5818a'
pypi = json.loads(Path('pypi-release.json').read_text())
rows = [r for r in pypi['urls'] if r['filename'] == wheel.name]
if len(rows) != 1 or rows[0]['digests']['sha256'] != expected:
    raise ValueError('PyPI metadata does not match pinned wheel')
wheel_hash = hashlib.sha256(wheel.read_bytes()).hexdigest()
if wheel_hash != expected:
    raise ValueError('wheel digest mismatch')
with zipfile.ZipFile(wheel) as z:
    members = [n for n in z.namelist() if n.endswith('/chromadb_rust_bindings.abi3.so')]
    if len(members) != 1: raise ValueError('unexpected binding inventory')
    member = z.read(members[0])
    member_hash = hashlib.sha256(member).hexdigest()
    metadata = z.read('chromadb-1.5.9.dist-info/METADATA')
    record = z.read('chromadb-1.5.9.dist-info/RECORD')
installed_hash = hashlib.sha256(binding.read_bytes()).hexdigest()
if member_hash != installed_hash or installed_hash != installed_expected:
    raise ValueError('installed binding does not match pinned wheel')
result = {'status': 'verified', 'wheel': wheel.name, 'wheel_sha256': wheel_hash,
          'pypi_sha256': rows[0]['digests']['sha256'], 'pypi_upload_time': rows[0]['upload_time_iso_8601'],
          'binding_member': members[0], 'wheel_binding_sha256': member_hash, 'installed_binding_sha256': installed_hash,
          'metadata_sha256': hashlib.sha256(metadata).hexdigest(), 'record_sha256': hashlib.sha256(record).hexdigest(),
          'provenance_http_status': Path('provenance-http-status.txt').read_text().strip(),
          'boundary': 'PyPI metadata and wheel member match installed binding; this alone does not establish source build provenance'}
with open('wheel-verification.json','x') as out:
    json.dump(result,out,indent=2); out.write('\n')
PY
shasum -a 256 wheel-verification.json pypi-release.json "$wheel" provenance-response.json > receipts.sha256
df -g "$root" > disk-after.txt
