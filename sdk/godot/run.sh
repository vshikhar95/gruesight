#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Launch a Godot 4 gruesight adapter with an isolated user:// data dir and
# tagged-wire stdout isolation so game print() calls and engine banners go to stderr.
#
# Usage: run.sh [--path <project>] --script <adapter.gd> [extra godot args...]
set -eu

tmp_home=$(mktemp -d "${TMPDIR:-/tmp}/gruesight-godot.XXXXXX")
filter_pid=""
cleanup() {
  if [ -n "$filter_pid" ]; then
    kill "$filter_pid" 2>/dev/null || true
  fi
  rm -rf "$tmp_home"
}
trap cleanup EXIT INT TERM

tag="__GRUESIGHT_WIRE_$$_$(date +%s)__"
fifo="$tmp_home/out.fifo"
mkfifo "$fifo"

(
  while IFS= read -r line; do
    case "$line" in
      "$tag"*) printf '%s\n' "${line#"$tag"}" ;;
      *) printf '%s\n' "$line" >&2 ;;
    esac
  done < "$fifo"
) &
filter_pid=$!

set +e
HOME="$tmp_home" \
XDG_DATA_HOME="$tmp_home/data" \
XDG_CONFIG_HOME="$tmp_home/cfg" \
GRUESIGHT_WIRE_TAG="$tag" \
  "${GRUESIGHT_GODOT:-godot}" --headless --no-header --fixed-fps "${GRUESIGHT_GODOT_FPS:-60}" "$@" > "$fifo"
status=$?
set -e
wait "$filter_pid" 2>/dev/null || true
filter_pid=""
exit "$status"
