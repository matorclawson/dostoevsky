#!/bin/bash
# Run under dt host-lock in a fresh ENG-UK ZEO_ROOT/jobs stage.
# INPUTS.sha256 pins this script, source.bundle, vendor.tar and reopen-probe.rs.
set -euo pipefail
umask 077
[[ $# == 4 ]] || { echo 'usage: build-pinned.sh JOB BUNDLE_REF COMMIT TREE' >&2; exit 2; }
job=$1 ref=$2 commit=$3 tree=$4
[[ "$job" == /Users/Shared/zeo/jobs/* && "$ref" == refs/* && "$commit" =~ ^[0-9a-f]{40}$ && "$tree" =~ ^[0-9a-f]{40}$ ]] || { echo 'invalid stage, ref, commit or tree' >&2; exit 2; }
[[ "$(hostname -s):$(id -un)" == ENG-UK-0006:zeogate ]] || { echo 'wrong host or identity' >&2; exit 2; }
cd "$job"
shasum -a 256 -c INPUTS.sha256 > INPUTS-VERIFY.txt
mkdir build
mkdir build/source build/cargo-home build/tmp
export ZEO_ROOT=/Users/Shared/zeo TMPDIR="$job/build/tmp" PATH=/Users/Shared/zeo/bin:/usr/bin:/bin:/usr/sbin:/sbin
export RUSTUP_HOME=/Users/Shared/zeo/cache/rustup RUSTUP_TOOLCHAIN=1.97.0 CARGO_HOME="$job/build/cargo-home" CARGO_NET_OFFLINE=true CARGO_BUILD_JOBS=2
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null
/usr/bin/git -C build/source init -q
/usr/bin/git -C build/source fetch --quiet "$job/source.bundle" "$ref:refs/sizing/pin"
actual=$(/usr/bin/git -C build/source rev-parse refs/sizing/pin^{commit})
actual_tree=$(/usr/bin/git -C build/source rev-parse "$actual^{tree}")
[[ "$actual" == "$commit" && "$actual_tree" == "$tree" ]] || { echo 'source commit or tree mismatch' >&2; exit 1; }
/usr/bin/git -C build/source checkout --quiet --detach "$commit"
tar -xf vendor.tar -C build
mkdir -p build/source/rust/crates/dostoevsky-memory/examples
cp reopen-probe.rs build/source/rust/crates/dostoevsky-memory/examples/sizing-reopen.rs
printf '[source.crates-io]\nreplace-with = "pinned"\n[source.pinned]\ndirectory = "%s/build/vendor"\n' "$job" > "$CARGO_HOME/config.toml"
{ printf 'source_commit=%s\nsource_tree=%s\n' "$actual" "$actual_tree"; rustc -vV; cargo --version; shasum -a 256 source.bundle vendor.tar reopen-probe.rs; } > build/BUILD-INPUTS.txt
(cd build/source/rust && cargo build --release --locked --offline -p dostoevsky-cli && cargo build --release --locked --offline -p dostoevsky-memory --example sizing-reopen) > build/BUILD.log 2>&1
bin="$job/build/source/.dev/rust-target/release/dostoevsky"
probe="$job/build/source/.dev/rust-target/release/examples/sizing-reopen"
shasum -a 256 "$bin" "$probe" > build/BINARIES.sha256
printf 'PASS: pinned source, dependencies and outputs; no sizing run\n'
