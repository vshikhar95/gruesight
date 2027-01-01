#!/bin/sh
# Builds the game's own web page from a copy of the fetched game, once, into a cache outside the (read-only) snapshot,
# and prints where it is. render.sh and record.py use it. Needs Node 22.12 or later and `npm`.
set -eu
dir=$(cd "$(dirname "$0")" && pwd)
root=$(dirname "$dir")
key=$( (cd "$root" && find src public package.json astro.config.mjs gruesight/patch.mjs -type f) | LC_ALL=C sort |
  (cd "$root" && tr '\n' '\0' | xargs -0 shasum) | shasum | cut -c1-16)
base=${GRUESIGHT_CACHE:-${XDG_CACHE_HOME:-$HOME/.cache}/gruesight}/slaytheweb-render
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
echo "$out"
