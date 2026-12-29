#!/usr/bin/env bash
# The relay's launcher contract for a Codex player: `relay-child.sh <max-turns> <prompt> --output-format json` (max-turns and extra args are ignored:
# Codex has no turn cap, so PLAYTRACE_WALL_SECS bounds the session). It runs run-child.sh into $PLAYTRACE_RUN/cycle/codex under that wall-clock limit
# (the whole process group is killed) and prints ONE Claude-shaped result JSON, always. Env: run-child.sh's (PLAYTRACE_BIN, ROLE, RUN, GAME, ...), PLAYTRACE_MODEL, PLAYTRACE_WALL_SECS.
set -u
[ $# -ge 2 ] || { echo "usage: relay-child.sh <max-turns> <prompt> --output-format json" >&2; exit 2; }
for v in PLAYTRACE_RUN PLAYTRACE_MODEL PLAYTRACE_WALL_SECS; do [ -n "${!v:-}" ] || { echo "relay-child.sh: $v is not set" >&2; exit 2; }; done
case $PLAYTRACE_WALL_SECS in '' | *[!0-9]* | 0) echo "relay-child.sh: PLAYTRACE_WALL_SECS must be a positive integer" >&2; exit 2 ;; esac
exec python3 -I "$(cd "$(dirname "$0")" && pwd)/relay_child.py" "$2"
