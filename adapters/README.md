# Adapters

Each folder holds only our files for one game, plus `adapter.toml` naming the upstream repository and commit. No upstream game, no game data and no built binaries are stored here.

```bash
cargo build --release
```

```bash
target/release/playtrace adapter fetch sdlpop
```

```bash
target/release/playtrace lint games/sdlpop
```

`adapter fetch` clones upstream at the pinned commit into `games/<game>` (or `--out DIR`), adds our files and the SDK, checks the combined tree hash and builds. `lint` then checks the protocol, determinism and the game's move checks. See PROTOCOL.md, "Fetched games".

| Game | Needs | Game data | Licence of our files |
|---|---|---|---|
| `sdlpop` (SDLPoP, a Prince of Persia port) | a C compiler, `pkg-config`, SDL2, SDL2_image | the upstream repository ships `data/`; nothing to add. The Prince of Persia data in it is not ours and not covered by the code's licence. | Apache-2.0, except `playtrace/adapter.c`: GPL-3.0-or-later |
| `mari0` (Mari0 AE) | `luajit`, zlib | in the upstream repository | Apache-2.0 |
| `hawkthorne` (Journey to the Center of Hawkthorne) | `luajit`, `python3` | in the upstream repository; art and audio are CC BY-NC, so frames from it never go into this repository | Apache-2.0, except `playtrace/adapter.lua` (also carries the notices of the libraries it re-implements parts of: MIT-style and BSD-3-Clause) and `playtrace/json.lua` (rxi, MIT) |
| `nxengine` (NXEngine-evo, a Cave Story engine) | `cmake`, a C++ compiler, SDL2, SDL2_mixer, SDL2_image, libpng, libjpeg | yours to supply: set `NXENGINE_DATA` to the folder holding `data/stage.dat` (default `~/.local/share/nxengine-data`) before `lint` or play; never commit it | Apache-2.0, except `playtrace/adapter.cpp`: GPL-3.0-only |

Checked on macOS (Apple silicon) and, on 2026-12-28, on Linux (x86-64, Ubuntu 24.04):

| Game | Build on Linux | Move checks recorded on macOS | `lint --stress` on Linux (3000 ticks) |
|---|---|---|---|
| `sdlpop` | yes, tree pin matches | 9 of 9 match | passes |
| `mari0` | yes, tree pin matches | 3 of 3 match | passes |
| `hawkthorne` | yes, tree pin matches | 3 of 3 match | passes |
| `nxengine` | yes, tree pin matches | not run: needs the game data | not run: needs the game data |

The move checks are short (41 to 821 ticks). `--stress` compares processes on one machine, not macOS with Linux, so longer runs have not been compared across the two.

Ubuntu packages for all four:

```bash
sudo apt-get install -y build-essential cmake pkg-config luajit python3 zlib1g-dev libsdl2-dev libsdl2-image-dev libsdl2-mixer-dev libpng-dev libjpeg-dev
```
