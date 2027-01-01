#!/bin/sh
# Builds the gruesight adapter on demand into a cache dir outside the (read-only) snapshot, keyed by a hash of
# everything it is built from, then execs it. Build output goes to stderr only.
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
cache=${GRUESIGHT_CACHE:-${XDG_CACHE_HOME:-$HOME/.cache}/gruesight}/brogue-adapter
sha=$(cd "$root" && find src external gruesight -type f \( -name '*.c' -o -name '*.h' -o -name run.sh \) | LC_ALL=C sort | xargs shasum | shasum | cut -c1-16)
out=$cache/$sha
if [ ! -x "$out/brogue-adapter" ]; then
  mkdir -p "$cache"
  tmp=$(mktemp -d "$cache/tmp.XXXXXX")
  cflags="-w -O2 -std=gnu99 -DDATADIR=. -DBROGUE_SDL -DBROGUE_EXTRA_VERSION=\"\" -D_GNU_SOURCE -D_DARWIN_C_SOURCE -I$root/src/brogue -I$root/src/platform -I$root/src/variants -I$root/external/cJSON $(pkg-config --cflags sdl2 SDL2_image)"
  pids=""
  for s in "$root"/src/brogue/*.c "$root"/src/variants/*.c "$root"/external/cJSON/cJSON.c "$root"/src/platform/main.c \
           "$root"/src/platform/platformdependent.c "$root"/src/platform/null-platform.c "$root"/src/platform/sdl2-platform.c \
           "$root"/src/platform/tiles.c "$root"/gruesight/adapter.c; do
    extra=""
    # main.c only: its main() becomes a function we call, and the console it picks is ours
    case $s in */platform/main.c) extra="-Dmain=brogue_main -DsdlConsole=pt_console" ;; esac
    cc $cflags $extra -c "$s" -o "$tmp/$(basename "$s" .c).o" >&2 &
    pids="$pids $!"
  done
  for p in $pids; do wait "$p" || { echo "brogue adapter build failed" >&2; rm -rf "$tmp"; exit 1; }; done
  cc "$tmp"/*.o -o "$tmp/brogue-adapter" $(pkg-config --libs sdl2 SDL2_image) -lm -lpthread >&2 || { rm -rf "$tmp"; exit 1; }
  rm -f "$tmp"/*.o
  if [ -x "$out/brogue-adapter" ]; then rm -rf "$tmp"; else mv "$tmp" "$out"; fi
fi
BROGUE_DATA="$root/bin" exec "$out/brogue-adapter" "$@"
