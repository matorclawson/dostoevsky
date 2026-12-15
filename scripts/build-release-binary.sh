#!/bin/bash
# Draft: build only from a clean checkout at a reviewed release tag.
# Final release use requires independently reviewed source and gate policy.
set -euo pipefail
[[ $# == 2 ]] || { echo 'usage: build-release-binary.sh TAG EXPECTED_COMMIT' >&2; exit 2; }
tag=$1 expected=$2
[[ "$tag" =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ && "$expected" =~ ^[0-9a-f]{40}$ ]] || { echo 'invalid release tag or commit' >&2; exit 2; }
root=$(git rev-parse --show-toplevel)
cd "$root"
[[ "$(git rev-parse HEAD)" == "$expected" ]] || { echo 'HEAD does not match reviewed commit' >&2; exit 2; }
[[ "$(git rev-parse --verify "refs/tags/$tag^{commit}")" == "$expected" ]] || { echo 'tag does not point to reviewed commit' >&2; exit 2; }
[[ -z "$(git status --porcelain --untracked-files=all)" ]] || { echo 'source checkout is not clean' >&2; exit 2; }
[[ "$(cat VERSION)" == "${tag#v}" ]] || { echo 'VERSION does not match tag' >&2; exit 2; }
python3 - "${tag#v}" <<'PYMETA'
import json, sys, tomllib
from pathlib import Path
v = sys.argv[1]
values = {
    'workspace': tomllib.loads(Path('rust/Cargo.toml').read_text())['workspace']['package']['version'],
    'python-client': tomllib.loads(Path('clients/python/pyproject.toml').read_text())['project']['version'],
    'rust-client': tomllib.loads(Path('clients/rust/Cargo.toml').read_text())['package']['version'],
}
for name in ('clients/javascript/package.json', 'rust/crates/dostoevsky-node/package.json', 'rust/crates/dostoevsky-wasm/package.json'):
    values[name] = json.loads(Path(name).read_text())['version']
for name, actual in values.items():
    if actual != v:
        sys.exit(f'{name} version does not match release')
PYMETA
export DOST_RELEASE_BUILD=1 DOST_RELEASE_COMMIT="$expected" CARGO_NET_OFFLINE=true
export CARGO_TARGET_DIR="$root/.dev/rust-target"
(cd rust && cargo metadata --locked --offline --no-deps --format-version 1) | python3 -c '
import json,sys
version=sys.argv[1]
packages=json.load(sys.stdin)["packages"]
for name in ("dostoevsky-cli", "dostoevsky-server"):
    matches=[p for p in packages if p["name"] == name]
    if len(matches) != 1 or matches[0]["version"] != version:
        sys.exit("workspace metadata does not match release version: " + name)
' "${tag#v}"
case "$(uname -s)" in Linux) target_os=linux;; Darwin) target_os=darwin;; *) echo 'unsupported OS' >&2; exit 2;; esac
case "$(uname -m)" in aarch64|arm64) target_arch=arm64;; x86_64) target_arch=amd64;; *) echo 'unsupported architecture' >&2; exit 2;; esac
(cd rust && cargo build --locked --offline --release --bin dostoevsky)
binary="$root/.dev/rust-target/release/dostoevsky"
[[ -x "$binary" ]] || { echo 'expected binary missing' >&2; exit 2; }
actual=$("$binary" --version)
version_output="dostoevsky $tag ($expected, $target_os/$target_arch)"
[[ "$actual" == "$version_output" && "$("$binary" version)" == "$version_output" ]] || { echo 'binary build identity mismatch' >&2; exit 2; }
printf '%s\n' "$actual"
