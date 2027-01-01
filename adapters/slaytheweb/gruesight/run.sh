#!/bin/sh
# Runs the adapter. The game's rules import one npm package, immer; it is fetched once, at the version upstream's
# lock file names, into a cache outside the (read-only) snapshot. npm checks it against the registry's checksum.
set -eu
dir=$(cd "$(dirname "$0")" && pwd)
version=10.2.0
cache=${GRUESIGHT_CACHE:-${XDG_CACHE_HOME:-$HOME/.cache}/gruesight}/slaytheweb-adapter/immer-$version
if [ ! -f "$cache/package/dist/immer.mjs" ]; then
  mkdir -p "$(dirname "$cache")"
  tmp=$(mktemp -d "$(dirname "$cache")/tmp.XXXXXX")
  (cd "$tmp" && npm pack --silent "immer@$version" >/dev/null && tar -xzf "immer-$version.tgz") >&2 || { rm -rf "$tmp"; echo "could not fetch immer" >&2; exit 1; }
  if [ -d "$cache" ]; then rm -rf "$tmp"; else mv "$tmp" "$cache"; fi
fi
GRUESIGHT_IMMER="$cache/package/dist/immer.mjs" exec node --import "$dir/register.mjs" "$dir/adapter.mjs" "$@"
