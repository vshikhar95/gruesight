#!/bin/sh
# Builds the playtrace adapter on demand into a cache dir outside the (read-only) snapshot, keyed by a hash of
# everything it is built from, then execs it. Build output goes to stderr only.
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
cache=${PLAYTRACE_CACHE:-${XDG_CACHE_HOME:-$HOME/.cache}/playtrace}/nxengine-adapter
# ponytail: one key for everything, so an adapter edit recompiles the game too (~1 min); split the library if that hurts
sha=$(cd "$root" && find src deps cmake playtrace -type f | LC_ALL=C sort | xargs shasum | shasum | cut -c1-16)
out=$cache/$sha
if [ ! -x "$out/nx-adapter" ]; then
  mkdir -p "$cache"
  tmp=$(mktemp -d "$cache/tmp.XXXXXX")
  { cmake -S "$root/playtrace" -B "$tmp/build" -DCMAKE_BUILD_TYPE=Release &&
    cmake --build "$tmp/build" --target nx-adapter -j "$(sysctl -n hw.ncpu 2>/dev/null || nproc)" &&
    mv "$tmp/build/nx-adapter" "$tmp/nx-adapter" && rm -rf "$tmp/build"
  } >&2 || { echo "nxengine adapter build failed" >&2; rm -rf "$tmp"; exit 1; }
  if [ -x "$out/nx-adapter" ]; then rm -rf "$tmp"; else mv "$tmp" "$out"; fi
fi
exec "$out/nx-adapter" "$@"
