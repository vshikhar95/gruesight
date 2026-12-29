#!/usr/bin/env bash
# Build the release binary for one target, pack it the way bin/playtrace downloads it, and run the pack through the launcher.
# The release workflow runs this; so can you, on a machine of that kind, without GitHub Actions.
# usage: scripts/release_pack.sh TARGET OUTDIR     e.g. aarch64-apple-darwin dist
# On an Apple silicon Mac, x86_64-apple-darwin is run under Rosetta. Needs the target: rustup target add TARGET (Linux also: musl-tools).
set -euo pipefail
[ $# -eq 2 ] || { sed -n '2,5p' "$0" >&2; exit 2; }
cd "$(dirname "$0")/.."; TARGET=$1; mkdir -p "$2"; OUT=$(cd "$2" && pwd)
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
cargo build --release --locked --target "$TARGET"
tar -czf "$OUT/playtrace-$TARGET.tar.gz" -C "${CARGO_TARGET_DIR:-target}/$TARGET/release" playtrace -C "$PWD" LICENSE NOTICE

T=$(mktemp -d); trap 'rm -rf "$T"' EXIT   # an installed copy of the plugin (no target/ folder) and a releases folder holding this pack
mkdir -p "$T/plugin/bin" "$T/plugin/.claude-plugin" "$T/releases/v$VERSION"
cp bin/playtrace "$T/plugin/bin/"; cp .claude-plugin/plugin.json "$T/plugin/.claude-plugin/"
cp "$OUT/playtrace-$TARGET.tar.gz" "$T/releases/v$VERSION/"
(cd "$T/releases/v$VERSION" && shasum -a 256 -- *.tar.gz > SHA256SUMS)
RUN=(); [ "$(uname -s)" != Darwin ] || RUN=(arch "-${TARGET%%-*}"); [ "${RUN[*]-}" != "arch -aarch64" ] || RUN=(arch -arm64)
SAID=$(PLAYTRACE_RELEASES="file://$T/releases" XDG_CACHE_HOME="$T/cache" ${RUN[@]+"${RUN[@]}"} "$T/plugin/bin/playtrace" --version)
[ "$SAID" = "playtrace $VERSION" ] || { echo "release_pack: the launcher said '$SAID', not 'playtrace $VERSION'" >&2; exit 1; }
echo "$OUT/playtrace-$TARGET.tar.gz: runs through the launcher ($SAID)"
