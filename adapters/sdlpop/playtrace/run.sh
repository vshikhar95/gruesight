#!/bin/sh
# Builds the playtrace adapter on demand into a cache dir outside the (read-only)
# snapshot, keyed by a hash of the sources, then execs it. Logs go to stderr only.
set -e
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/.." && pwd)
cache=${PLAYTRACE_CACHE:-$HOME/.cache/playtrace}/sdlpop-adapter
sha=$(cat "$root"/src/*.c "$root"/src/*.h "$here/adapter.c" "$here/run.sh" | shasum | cut -c1-16)
out=$cache/$sha
if [ ! -x "$out/adapter" ]; then
  mkdir -p "$cache"
  tmp=$(mktemp -d "$cache/tmp.XXXXXX")
  cflags="-w -O2 -std=gnu99 -D_GNU_SOURCE=1 -D_DARWIN_C_SOURCE $(pkg-config --cflags sdl2 SDL2_image)"
  [ "$(uname)" = Darwin ] && cflags="$cflags -D_THREAD_SAFE -DOSX"
  libs="$(pkg-config --libs sdl2 SDL2_image) -lm"
  srcs="data seg000 seg001 seg002 seg003 seg004 seg005 seg006 seg007 seg008 seg009 seqtbl replay options lighting screenshot menu midi opl3 stb_vorbis"
  pids=""
  for s in $srcs; do
    extra=""
    # seg000 only: route the game's calls to init_game / end_replay into the adapter
    [ "$s" = seg000 ] && extra="-Dinit_game=pt_init_game -Dend_replay=pt_end_replay"
    cc $cflags $extra -I"$root/src" -c "$root/src/$s.c" -o "$tmp/$s.o" >&2 &
    pids="$pids $!"
  done
  cc $cflags -I"$root/src" -c "$here/adapter.c" -o "$tmp/adapter.o" >&2 &
  pids="$pids $!"
  for p in $pids; do wait "$p" || { echo "sdlpop adapter build failed" >&2; rm -rf "$tmp"; exit 1; }; done
  cc $tmp/*.o -o "$tmp/adapter" $libs >&2 || { rm -rf "$tmp"; exit 1; }
  if [ -x "$out/adapter" ]; then rm -rf "$tmp"; else mv "$tmp" "$out"; fi
fi
# cwd stays the snapshot root: the game finds data/ and SDLPoP.ini relative to it.
cd "$root"
PT_BUILD=$sha exec "$out/adapter" "$@"
