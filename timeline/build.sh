#!/bin/bash
set -eu
cd "$(dirname "$0")"
cargo build --locked --release -p dost-seal
cargo build --locked --release --target wasm32-unknown-unknown -p dostoevsky-timeline-wasm
cp "${CARGO_TARGET_DIR:-target}"/release/dost-seal .
cp "${CARGO_TARGET_DIR:-target}"/wasm32-unknown-unknown/release/dostoevsky_timeline_wasm.wasm reader.wasm
python3 -IB embed.py
