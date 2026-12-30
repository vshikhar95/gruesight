#!/bin/sh
# Frame renderer: render.sh <run-dir> <ticks>. The pictures are the game's own web page. On first use it builds that
# page from a copy of the fetched game, into a cache outside the (read-only) snapshot. Needs Node 22.12 or later,
# `npm`, and Google Chrome (or another Chromium, named in PLAYTRACE_CHROMIUM).
set -eu
dir=$(cd "$(dirname "$0")" && pwd)
root=$(dirname "$dir")
key=$(cd "$root" && find src public package.json astro.config.mjs -type f | LC_ALL=C sort | tr '\n' '\0' | xargs -0 shasum | shasum | cut -c1-16)
base=${PLAYTRACE_CACHE:-${XDG_CACHE_HOME:-$HOME/.cache}/playtrace}/slaytheweb-render
out=$base/$key
if [ ! -f "$out/dist/index.html" ]; then
  mkdir -p "$base"
  tmp=$(mktemp -d "$base/tmp.XXXXXX")
  cp -R "$root/src" "$root/public" "$root/package.json" "$root/astro.config.mjs" "$root/tsconfig.json" "$tmp/"
  chmod -R u+w "$tmp"
  (cd "$tmp" && node "$dir/patch.mjs" && npm install --ignore-scripts --no-audit --no-fund --silent &&
    npm install --ignore-scripts --no-audit --no-fund --silent --no-save playwright-core@1.56.1 &&
    node node_modules/astro/bin/astro.mjs build) >&2 || { rm -rf "$tmp"; echo "could not build the game's page" >&2; exit 1; }
  if [ -d "$out" ]; then rm -rf "$tmp"; else mv "$tmp" "$out"; fi
fi
exec node "$dir/render.mjs" "$out" "$@"
