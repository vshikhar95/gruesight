#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Frame renderer: render.sh <run-dir> <ticks-spec> [--sheet] [--log <file>]
# Runs Godot 4 with OpenGL3 rendering enabled (under xvfb-run on headless Linux),
# replays the recorded run, verifies hashes.jsonl, and writes <run-dir>/frames/<tick>.png.
set -eu

run_dir=$1
ticks_spec=$2
shift 2

sheet=0
log_file=""
while [ "$#" -gt 0 ]; do
  case "$1" in
    --sheet) sheet=1 ;;
    --log) shift; log_file=$1 ;;
  esac
  shift
done

tmp_home=$(mktemp -d "${TMPDIR:-/tmp}/gruesight-godot-render.XXXXXX")
cleanup() { rm -rf "$tmp_home"; }
trap cleanup EXIT INT TERM

godot_bin="${GRUESIGHT_GODOT:-godot}"
set -- "$godot_bin" --no-header --audio-driver Dummy --fixed-fps 60 --rendering-driver opengl3 \
  --path . --script res://gruesight/render.gd

# On headless Linux, run inside xvfb-run if available.
if [ "$(uname -s)" = "Linux" ] && [ -z "${DISPLAY:-}" ] && command -v xvfb-run >/dev/null 2>&1; then
  set -- xvfb-run -a "$@"
fi

if [ -n "$log_file" ]; then
  HOME="$tmp_home" \
  XDG_DATA_HOME="$tmp_home/data" \
  XDG_CONFIG_HOME="$tmp_home/cfg" \
  GRUESIGHT_RENDER_RUN="$run_dir" \
  GRUESIGHT_RENDER_TICKS="$ticks_spec" \
  GRUESIGHT_RENDER_SHEET="$sheet" \
    "$@" 2>"$log_file"
else
  HOME="$tmp_home" \
  XDG_DATA_HOME="$tmp_home/data" \
  XDG_CONFIG_HOME="$tmp_home/cfg" \
  GRUESIGHT_RENDER_RUN="$run_dir" \
  GRUESIGHT_RENDER_TICKS="$ticks_spec" \
  GRUESIGHT_RENDER_SHEET="$sheet" \
    "$@"
fi
