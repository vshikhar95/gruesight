# Gruesight adapter: NXEngine-evo (Cave Story)

Drives NXEngine-evo through the gruesight protocol without editing the game. These files are added to an untouched upstream checkout by `gruesight adapter fetch nxengine`.

## Needs

- A C++11 compiler, CMake, SDL2, SDL2_mixer, SDL2_image, libpng, libjpeg. On macOS: `brew install cmake sdl2 sdl2_mixer sdl2_image libpng jpeg`.
- The Cave Story game data, which you supply. It is not ours, not covered by the code's licence, and must never be committed.

## Game data

Point `NXENGINE_DATA` at a folder that holds `data/stage.dat` (default `~/.local/share/nxengine-data`).

The folder is upstream's own `data/` with the files extracted from the English freeware release (`cavestoryen.zip`, via upstream's `nxextract` in `src/extract/`) copied over it. Upstream's Flatpak manifest, `org.nxengine.nxengine_evo.json`, names the download and its sha512.

The path is the `data_dir` setting, so each run's trace header records it. A fingerprint of key data files is part of the state hash, so replaying against different data fails loudly.

## How it works

The game's own `main.cpp` is compiled unchanged and does all init, stage switching and the frame loop. `main()` runs on the main thread, the protocol loop on a second one, and only one runs at a time. Renames (`-D`, in `gruesight/CMakeLists.txt`) give the adapter its hooks.

Each hook on `main.cpp` assumes something about it. Check these when moving the pinned commit:

| rename | assumption | used for |
|---|---|---|
| `main` | | the adapter calls the game's `main` at the first `reset` |
| `settings_load` | called once, before the renderer starts | pin the settings that affect play; set `skip_intro` |
| `file_exists` | only asks whether the save file exists | with `skip_intro`, avoids the intro mode |
| `SDL_free` | called once, right before the main loop | seed the RNG and choose "New game" |
| `input_poll` | once per `run_tick`, before `game.tick()` | frame boundary: end the last tick, press the next buttons |
| `SDL_GetTicks` | paces `gameloop` | virtual time: a frame is always due, so there is no waiting |
| `flip` | after `game.tick()` | save frames before they are presented |
| `isWindowVisible` | a false answer loops in `AppMinimized()` | always true |
| `SDL_ShowSimpleMessageBox` | only the fatal-error box | report the error instead of opening a window |

`SDL_GetTicks` in `sound/Organya.cpp` and `sound/Ogg.cpp` is left on the real clock. It paces audio only, as far as the replay tests have shown.

Other hooks: `ResourceManager.cpp` gets a private pref folder and the data folder; `tsc.cpp`'s `AddText` records dialogue; `ObjManager.cpp`'s create functions give entities creation-order ids (pointer-keyed ids differ between processes); `game/misc_rng.cpp` reaches the RNG seed.

## Behaviour

- 50 ticks per second, 320x240. One tick is one `game.tick()`; drawing runs every tick because the game's tick mixes logic with drawing.
- Start: `new_game` (the title screen's "New game", with the opening transmission). One `reset` per process.
- Buttons: left, right, up, down, jump, shoot, prev_weapon, next_weapon. No pause, map or inventory.
- Movement hints and the ledge scan use a model of `player.cpp`'s physics (`adapter.cpp`, `Phys`). Re-check it if `player.cpp` changes.

## Not covered

- Checked on macOS (Apple silicon) only.
- The game warns about missing `pxt/fx*.pxt` files at start. A stock install does too.
