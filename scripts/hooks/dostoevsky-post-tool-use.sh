#!/bin/sh
# Reference PostToolUse hook for spilling oversized tool output into a local
# dostoevsky-memory store while returning a compact handle to the agent context.
#
# Configuration via environment variables:
#   DOSTOEVSKY_BIN        Path to dostoevsky CLI (default: dostoevsky)
#   DOSTOEVSKY_MEM_DIR    Explicit store directory (or set DOSTOEVSKY_MEM_DOMAIN)
#   DOSTOEVSKY_SPILL_THRESHOLD  Byte threshold above which output spills (default: 8192)
#   DOSTOEVSKY_SPILL_ON_SECRET  refuse (default) or redact
#   DOSTOEVSKY_SPILL_TOOL       Tool name tag (default: tool)
#   DOSTOEVSKY_SPILL_SESSION    Session identifier (default: default)
set -eu

BIN="${DOSTOEVSKY_BIN:-dostoevsky}"
THRESHOLD="${DOSTOEVSKY_SPILL_THRESHOLD:-8192}"
ON_SECRET="${DOSTOEVSKY_SPILL_ON_SECRET:-refuse}"
TOOL="${DOSTOEVSKY_SPILL_TOOL:-tool}"
SESSION="${DOSTOEVSKY_SPILL_SESSION:-default}"

exec "$BIN" mem spill \
  --tool "$TOOL" \
  --session "$SESSION" \
  --threshold "$THRESHOLD" \
  --on-secret "$ON_SECRET"
