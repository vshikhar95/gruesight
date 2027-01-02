# Adapters

Each folder holds only our files for one game, plus `adapter.toml` naming the upstream repository and commit. No upstream game, no game data and no built binaries are stored here.

```bash
cargo build --release
```

```bash
target/release/gruesight adapter fetch sdlpop
```

```bash
target/release/gruesight lint games/sdlpop
```

`adapter fetch` clones upstream at the pinned commit into `games/<game>` (or `--out DIR`), adds our files and the SDK, checks the combined tree hash and builds. `lint` then checks the protocol, determinism and the game's move checks. See PROTOCOL.md, "Fetched games".

`gruesight doctor` tells you whether your machine has what each game needs. It reads that from the `[needs]` table in the game's `adapter.toml`, so a new adapter is checked as soon as it has one.

| Game | Needs | Game data | Licence of our files |
|---|---|---|---|
| `sdlpop` (SDLPoP, a Prince of Persia port) | a C compiler, `pkg-config`, SDL2, SDL2_image | the upstream repository ships `data/`; nothing to add. The Prince of Persia data in it is not ours and not covered by the code's licence. | Apache-2.0, except `gruesight/adapter.c`: GPL-3.0-or-later |
| `mari0` (Mari0 AE) | `luajit`, zlib | in the upstream repository | Apache-2.0 |
| `hawkthorne` (Journey to the Center of Hawkthorne) | `luajit`, `python3` | in the upstream repository; art and audio are CC BY-NC, so frames from it never go into this repository | Apache-2.0, except `gruesight/adapter.lua` (also carries the notices of the libraries it re-implements parts of: MIT-style and BSD-3-Clause) and `gruesight/json.lua` (rxi, MIT) |
| `nxengine` (NXEngine-evo, a Cave Story engine) | `cmake`, a C++ compiler, SDL2, SDL2_mixer, SDL2_image, libpng, libjpeg | yours to supply: set `NXENGINE_DATA` to the folder holding `data/stage.dat` (default `~/.local/share/nxengine-data`) before `lint` or play; never commit it | Apache-2.0, except `gruesight/adapter.cpp`: GPL-3.0-only |
| `brogue` (Brogue CE, turn-based) | a C compiler, `pkg-config`, SDL2, SDL2_image, `python3` | in the upstream repository; the tiles are CC BY-SA 4.0 | Apache-2.0 |
| `slaytheweb` (Slay the Web, turn-based deck builder) | Node 20.6 or later, `npm`; pictures also Node 22.12 and Chrome | in the upstream repository | Apache-2.0 |
| `deckbuilder` (Deck Builder Tutorial, Godot 4 turn-based deck builder) | Godot 4 (`godot`; on headless Linux, `xvfb-run` for pictures) | in the upstream repository | Apache-2.0 |

**The games' own licences** at the pinned commits: SDLPoP and NXEngine-evo GPL-3, Brogue CE and Slay the Web AGPL-3, Mari0 AE WTFPL (some of its libraries have their own), Journey to the Center of Hawkthorne and Deck Builder Tutorial MIT. `adapter fetch` puts our files and the game together on your machine. Playing and running experiments there is fine under all of them. If you pass that combined game on to others, the game's licence applies to it.

## Facts that are not on screen

The default mode (`blind`) should show a player only what a person sees on the screen. These adapters do not fully meet that yet:

| Game | Shown to the player, but not on screen |
|---|---|
| `sdlpop` | nothing known in the text. Two limits: the screen is named by its room number in the level file, and gate events name gates on other screens |
| `mari0` | the distance to the flagpole, however far away it is, and creatures up to 2 tiles past the edge of the screen |
| `hawkthorne` | nothing extra in the text. The JSON form (`look json`) also lists off-screen enemies and people, enemy health and where doors lead |
| `nxengine` | the engine's own names for objects, and a "not interactive" mark taken from hidden flags |

`mari0` and `hawkthorne` also do not label where each fact comes from, so `--strict` cannot filter their text. They also mark opponents as `enemy`, which is a judgement and not something seen.

## Where they were checked

Checked on macOS (Apple silicon) and, on 2026-12-28, on Linux (x86-64, Ubuntu 24.04):

| Game | Build on Linux | Move checks recorded on macOS | `lint --stress` on Linux (3000 ticks) |
|---|---|---|---|
| `sdlpop` | yes, tree pin matches | 9 of 9 match | passes |
| `mari0` | yes, tree pin matches | 3 of 3 match | passes |
| `hawkthorne` | yes, tree pin matches | 3 of 3 match | passes |
| `nxengine` | yes, tree pin matches | not run: needs the game data | not run: needs the game data |

The move checks are short (41 to 821 ticks), so one long run of seeded random input per game was also played on both systems on 2026-12-29: SDLPoP 10,630 ticks, Mari0 20,321 and Hawkthorne 20,355. Every recorded state hash is the same on macOS (Apple silicon) and Linux (x86-64).

Ubuntu packages for all four:

```bash
sudo apt-get install -y build-essential cmake pkg-config luajit python3 zlib1g-dev libsdl2-dev libsdl2-image-dev libsdl2-mixer-dev libpng-dev libjpeg-dev
```
