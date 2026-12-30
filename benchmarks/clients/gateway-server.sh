#!/bin/sh
# `dostoevsky gateway` as one program file, for the harness variables that take an executable and add its flags.
set -eu
root=$(cd "$(dirname "$0")/../.." && pwd)
exec "${DOSTOEVSKY_BIN:-$root/.dev/bin/dostoevsky-rust}" gateway "$@"
