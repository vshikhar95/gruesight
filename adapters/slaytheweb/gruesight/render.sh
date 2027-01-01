#!/bin/sh
# Frame renderer: render.sh <run-dir> <ticks>. The pictures are the game's own web page. On first use it builds that
# page (build.sh). Needs Node 22.12 or later,
# `npm`, and Google Chrome (or another Chromium, named in GRUESIGHT_CHROMIUM).
set -eu
dir=$(cd "$(dirname "$0")" && pwd)
out=$(sh "$dir/build.sh")
exec node "$dir/render.mjs" "$out" "$@"
