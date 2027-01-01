#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Build Godot's gitignored .godot/ import and global class_name cache in a temp copy
# so Godot 4.4+ never modifies tracked *.import files or writes untracked *.uid sidecars.
set -eu

if [ -f .godot/global_script_class_cache.cfg ]; then
  exit 0
fi

tmp_root=$(mktemp -d "${TMPDIR:-/tmp}/gruesight-godot-import.XXXXXX")
cleanup() { rm -rf "$tmp_root"; }
trap cleanup EXIT INT TERM

mkdir -p "$tmp_root/proj" "$tmp_root/home"
tar cf - --exclude='.git' --exclude='.godot' --exclude='runs' . | (cd "$tmp_root/proj" && tar xf -)

HOME="$tmp_root/home" \
XDG_DATA_HOME="$tmp_root/home/data" \
XDG_CONFIG_HOME="$tmp_root/home/cfg" \
  "${GRUESIGHT_GODOT:-godot}" --headless --no-header --path "$tmp_root/proj" --import >/dev/null 2>&1 || true

if [ ! -f "$tmp_root/proj/.godot/global_script_class_cache.cfg" ]; then
  echo "gruesight prepare: godot --import did not produce .godot/global_script_class_cache.cfg" >&2
  exit 1
fi

rm -rf .godot
mv "$tmp_root/proj/.godot" .godot
