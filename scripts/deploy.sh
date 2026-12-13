#!/bin/sh
set -eu
echo "The retired Go embedded-application deploy path is unavailable; use make rust-build or make rust-install DESTDIR=... for the Rust engine." >&2
exit 2
