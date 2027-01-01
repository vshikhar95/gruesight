---
name: write-gruesight-adapter
description: Use when writing or reviewing a gruesight adapter for a game, bringing up determinism and replay for a game, or wrapping an existing game (LÖVE/Lua, C/C++, or in-engine) so an agent can play-test it as text. Covers the separability assessment, choosing the Lua SDK, the C header or in-engine route, the adapter skeleton, determinism hazards, perception wording, the lint/replay/check bring-up loop, finding events in unfamiliar code, the blind smoke test and done criteria.
---

# Write a gruesight adapter

An adapter is a process that speaks JSON lines over stdin/stdout so the gruesight core can drive a game: `hello`, one `reset`, then `step` / `perceive` / `state_hash` / `state_dump` / `layout`, then `quit`. Everything else (traces, replay, checks, projections) is the core's job. The adapter's job is three things: **deterministic stepping**, **honest events**, and **perception text a blind agent can play from**. Most of the effort and most of the quality risk is in the last one.

Sources of truth, read before you start (they live in the gruesight repo, two directories above this file; backticked paths elsewhere in this skill are relative to that repo root): [PROTOCOL.md](../../PROTOCOL.md) (contract, encoding rules, "Common causes of replay divergence"), your SDK's README ([Lua](../../sdk/lua/README.md), [C](../../sdk/c/README.md), [JavaScript](../../sdk/js/README.md), [Godot 4](../../sdk/godot/README.md)), [tests/mock_adapter.py](../../tests/mock_adapter.py) (toy adapter). Where this skill and `src/protocol.rs` disagree, the Rust types win. Do not edit the core to fit a game; if the core is wrong, write it down in the notes file.

**Additive only: never edit or copy the game's own code.** Every adapter file is new, and no game file changes. Do not paste game code into adapter files either, not even a startup sequence or a loop body: a copied function makes the adapter a derivative of the game's licence (GPL for many source ports), so it can no longer ship under the core's Apache-2.0 licence. Hook, wrap, patch at `require` time or compile with `-D` renames instead. Three shipped adapters broke this and carry the other licence for it: SDLPoP's `adapter.c` copies three loop functions (GPL-3), NXEngine-evo's `adapter.cpp` adapts movement and screen-position code (GPL-3), Hawkthorne's `adapter.lua` re-implements three vendored library updates (their licence notices). If a game cannot be driven without an edit or a copy, stop and record why in the notes file instead of doing it. Before writing any file, run `git check-ignore -v <dir>/x` on the adapter directory: NXEngine's upstream `.gitignore` swallows `/tools`, so its adapter lives in `gruesight/`. Use `gruesight/` when `tools/gruesight/` is ignored.

**Where the adapter lives.** In the gruesight repo, in `adapters/<game>/`: only your files, at the paths they take inside the game, plus `adapter.toml` (`upstream` URL, full `commit`, `tree` hash, and an optional `[sdk]` table mapping a path under `sdk/` to a path in the game). Add a `[needs]` table with the programs, libraries, packages and user-supplied data the game needs, so that `gruesight doctor` can check a machine for it (PROTOCOL.md, "Fetched games"). `gruesight adapter fetch <game>` clones upstream, adds those files and the SDK, commits them, checks the tree hash and builds; it refuses to overwrite an upstream file. After changing an adapter or SDK file, run `gruesight adapter fetch <game> --out <new dir> --repin` and commit the new `tree`. Never commit upstream code, game data or built binaries, and list a folder that is not wholly Apache-2.0 in `REUSE.toml`.

**The SDK is a copy inside the game** (`adapter fetch` makes it; for a game you keep elsewhere, vendor it by hand and record the core commit). Never reference the core checkout by absolute path (`package.path`, `-I`, `include`): runs pin the game tree, so an SDK edit would silently change every old run (Mari0 did this). The adapter must work with the core repo moved aside.

**Reference files.** Open only what your game needs, when you need it:

| File | Read it |
|---|---|
| [references/lua.md](references/lua.md) | writing a Lua or LÖVE adapter |
| [references/c-cpp.md](references/c-cpp.md) | writing a C or C++ adapter |
| [references/other-engines.md](references/other-engines.md) | no SDK covers your language or engine (Godot, Unity, Rust, Java, ...) |
| [references/determinism.md](references/determinism.md) | assessing hazards, and on any replay or `lint` hash mismatch |
| [references/perception.md](references/perception.md) | before writing `perceive` and the hints |
| [references/pinning.md](references/pinning.md) | writing `gruesight.toml`, renderers, or when `new` or pinned replay fails |
| [references/blind-play.md](references/blind-play.md) | once lint, replay and check are clean |

## 1. Assess separability (before writing code)

**Get the game and its assets first.** If the assets are already in the game repo, leave them. Otherwise find the official data source (it may sit only in a package manifest, not the README), verify its checksum, keep the assets in their own directory outside git, never commit them, and name any extractor step. Assets outside git are an unpinned input: pass their path as a `hello.settings` key (it lands in the trace header) and hash a few key data files into the state dump, so replaying against different data fails loudly.

Spend the first pass reading, not coding. Answer each item with file:line evidence and mark claims you did not verify. Write the answers into `GRUESIGHT_NOTES.md` section 1.

1. **Frame loop and timing.** Where is the per-frame function (`love.update`, `play_level_2`, `Game::tick`)? Is `dt` fixed or measured/clamped? Does pacing come from a wall clock (`SDL_GetTicks`, `sleep`, `do_simple_wait`) or an audio clock? Does the game ever run at two rates (SDLPoP: 12 Hz, 10 Hz in fights)? Pick `tick_rate` as an integer; one tick = one logic frame.
2. **Input path.** Callbacks (`love.keypressed`) or polling (`key_states[]`, `isDown`)? Is there a replay or demo-recording path that injects input (SDLPoP `moves[]`, a `.p1r` file)? If one exists, it is the best entry point: it was built for determinism. Mouse input needs a fake mouse that exists before the game loads if the game caches `love.mouse.getX` in a local.
3. **Where state lives.** Globals, singletons, heap objects, tables keyed by objects? Is there a savestate list the game already maintains (SDLPoP `quick_process`)? That is your hash whitelist. List what can never be hashed: closures, images, cycle roots (`world`, `parent`, `containerLevel`), pointers, RNG state you cannot read.
4. **Determinism hazards.** Grep for wall clocks, RNG seeding, hash-ordered iteration, uninitialised memory, files read back, audio-gated logic. See section 4.
5. **Headless stepping.** Can one frame run with no window or GPU? LÖVE: yes under `luajit` with the stub, unless `love.draw` writes state the update reads (Mari0: the camera). C/SDL: dummy video and audio drivers, software surfaces; keep drawing if it carries logic (`drawn_room`, text timers). When logic and draw are interleaved inside one tick function (NXEngine's `game_tick_normal` builds the object list, text timers and fades while drawing), render-free stepping needs source edits: draw every tick into a software renderer on the dummy video driver instead (cheap at 320x240).
6. **What writes files.** Saves, config, hall of fame, screenshots, replays, caches, logs, generated assets. For each: which keys or paths trigger it, and how you stop it (in-memory stub, private empty `HOME`, key never sent, adapter stops first).
7. **Entry point and flow.** How do you reach gameplay without menus (`-l level` flag, `menu_load()` + `game_load`, `init_game(level)`)? What does "game over", "restart" and "level end" do (longjmp to the title, new scene, nothing)? Is a second `reset` in one process possible? Singleton modules usually forbid it; the core sends exactly one, so refusing a second with `internal` is fine.
8. **Build step.** Generated, gitignored or compiled inputs (Hawkthorne's `maps/*.lua`, SDLPoP's binary) will be missing from the pinned snapshot. Plan for `prepare` or an on-demand converter (section 6).
9. **Third-party libraries** that iterate object-keyed tables (HardonCollider, hump Timer, tween). Each one is a cross-process hazard under LuaJIT.

### Coupling table template

Fill one row per subsystem; the third column is the deliverable.

| Subsystem | Coupling (evidence, file:line) | What the adapter does |
|---|---|---|
| Main loop | | |
| Input | | |
| Time | | |
| Randomness | | |
| Physics / collision | | |
| Level or scene loading | | |
| Rendering (does draw write state?) | | |
| Audio (does anything wait on it?) | | |
| Saves / config / generated files | | |
| Libraries with hidden iteration order | | |

### Go / no-go

Go when you can name: one function that advances exactly one logic frame, one way to inject a button mask for that frame, a bounded state whitelist, and a way to seed the RNG. No-go signs: logic driven by real threads or the audio device with no skip path, state in an engine you cannot read, or a loop you cannot step. In that case say so in the notes and stop; do not fake determinism by recording and replaying wall time. Engines that own their main loop need their own tests: [references/other-engines.md](references/other-engines.md).

Say go or no-go in writing, and for every part you cannot support (the whole game, or one piece of an otherwise go: a mode, a menu, an input device, audio-timed logic, a platform) fill one row. "Not supported" without all three columns is not an answer.

| Unsupported part | Reason (file:line or observed behaviour) | What would unblock it |
|---|---|---|
| e.g. mouse aiming | read from the OS cursor inside the physics step (`input.c:88`) | a replay field for the cursor, or interposing `SDL_GetMouseState` |

## 2. Choose the route

| Route | Use for | Trade-offs seen |
|---|---|---|
| **JavaScript SDK** (`sdk/js`) | A Node-compatible game with deterministic update and observable screen | Run `gruesight init-js GAME` to vendor the SDK and adapter starter. Bind reset, one logic frame and the game's screen. Supply a plain-data snapshot for engine objects. Run `gruesight lint GAME --stress` and verify a blind completion with `gruesight score RUN --goal EVENT`. A runnable example ships with `--example`. |
| **Lua SDK + LÖVE kit** (`sdk/lua`) | LÖVE or plain-Lua games | Cheapest. `boot.load` + `boot.step` + `input` cover stub, seeding, fixed dt and key edges. Cost: the stub's objects are tables, not userdata, so `type(x) == "table"` tests in the game misfire (patch at `require` time); pixel-data games need the SDK's PNG `ImageData`; `love.draw` must be run if the update reads what it writes. |
| **C single header** (`sdk/c/gruesight.h`) | C and C++ games | A separate process, so you own build and control inversion. Header gives stdio loop, strict JSON reader/writer, FNV dump hashing, `gs_protect_stdout`, `gs_lines` provenance. SDLPoP's hand-rolled version was 744 lines; the header removes about 130 and stops game `printf` corrupting the pipe. NXEngine (C++) passed `lint` on its first build with it. |
| **Godot 4 SDK** (`sdk/godot`) | Godot 4 games (GDScript) | Vendor `gruesight.gd` and `run.sh`. Runs `godot --headless --no-header --fixed-fps 60` with isolated `user://` data and tagged-wire stdout isolation; loads your adapter via `GRUESIGHT_ADAPTER` after `[autoload]` singletons register. Supports 1:1 ticks or tween-settled turn-based ticks (`is_settled()`). Frame rendering needs a separate non-headless OpenGL3 pass (`[renderer] frames`). |
| **In-engine** (the game's own code) | Games you author, with a render-free sim | Zero stub, but needs a controller extraction (menus and key mapping out of engine states) and the adapter lives with the game. Only sensible when you can change the game. |

Rule of thumb: if the game is Lua, use the Lua SDK; if it is native, use the C header and invert the loop; only go in-engine for a game you own. For `.NET`/Unity and other runtimes there is no SDK: the [Lua SDK README](../../sdk/lua/README.md) lists interposition options (`DYLD_INSERT_LIBRARIES`, `LD_PRELOAD`, Frida, Harmony); prefer a native-process adapter speaking the protocol directly ([references/other-engines.md](references/other-engines.md)).

The additive rule holds for a game you own too: the adapter is new files only. If an engine can only be reached by editing a project file or refactoring the game, put that in the unsupported-part table; changing the game is its owner's separate decision and commit, not part of the adapter.

### Unknown engine: fallback order

When no SDK route obviously fits, try these in order and stop at the first that gives one logic frame per call, injected input and a bounded state. Note in section 1 of the notes why each earlier one failed.

1. **The engine's own replay or demo path.** Recorded-input playback, TAS or ghost files, attract-mode demos, netcode rollback. It was built to be deterministic; feed it your button mask.
2. **Its headless or test mode.** A headless or dedicated-server flag, a test runner, a simulation callable without a window, a scripting console that can advance one frame.
3. **Interposition.** Hook the frame, input, clock and RNG calls from outside without editing the game: `DYLD_INSERT_LIBRARIES`, `LD_PRELOAD`, Frida, Harmony (.NET/Unity). The adapter is then your own native process, or library, speaking [the protocol](../../PROTOCOL.md) directly.
4. **No-go.** None of the above works. Fill the unsupported-part table (section 1), write it into the notes and stop.

Route details: [references/lua.md](references/lua.md) (Lua / LÖVE) and [references/c-cpp.md](references/c-cpp.md) (C / C++, including engines like NXEngine-evo).

## 3. The adapter skeleton

### hello

```
protocol "gruesight/1" (legacy "playtrace/1" and "playtrace/0" are still accepted), game, game_version, tick_rate (int), screen {w,h},
buttons, event_kinds, capabilities ("blind","assisted","state_dump", "layout" if you have it),
starts, continuous_starts, settings, hints
```

- **buttons**: logical names (`left right up down jump attack interact select start`), one per physical action. Include pause and menu buttons only if the agent needs them; a button that opens an unreadable menu is a trap.
- **event_kinds**: keep the game's vocabulary and add `standard` where it fits. Standard mappings the generic projections read: `scene {place, time?}`, `actor_enter {actor, from?}`, `actor_exit {actor, to?}`, `dialogue_line {speaker?, line}`, `choice {options, picked, consequence?}` (committed, not cursor moves), `objective {text}`, `attempt {challenge}`, `fail {challenge?, reason?}`, `retry`, `success {challenge}`, `music_cue {track, action}`, `sfx {name, source?}`. A mapped event with missing or mistyped standard fields ends the run. Typical map: level/room enter to `scene`, level begin to `attempt`, level clear to `success`, death to `fail` (with `reason`), respawn to `retry`, enemies spawning to `actor_enter`.
  - `from` and `to` are noun phrases ("left edge", "above"); the screenplay says "enters from the {from}". Give unique actor names (`goomba#3`) so `entrances` matches the right sprite.
  - Mapping a sound kind to `sfx` makes `coverage` demand a perceived sound at that tick. Only map it if you also fill `sounds`; SDLPoP left it unmapped.
  - Never declare `act`, `check_failed`, `run_end`, `decision` or `goal` (reserved).
  - `dialogue_line` for paged text (TSC `<MSG...<NOD`, RPG boxes): one event per page, when it has finished typing and waits for a key; add `page`/`pages` ints if you have them. Flush a partial page when the box is cleared or closed, never on a scene change in the same tick (the new scene's text often arrives in that tick). A game with no speaker names (portraits only) leaves `speaker` out; do not author a portrait table.
- **starts**: the first is the default. `continuous_starts` names the starts that are normal flow (New Game); the others jump in mid-story (a level select, `-l studyroom`).
- **settings**: list every setting `reset` accepts with its default; undeclared `gruesight.toml` settings are refused, and the merged values go in the trace header.
- **hints**: free text printed after `new`/`session` as `hint: ...`, and hidden in `--strict`. Use for scale and rules a human learns in minute one: "told: walking speed about 6 tiles/s", "shift with a direction grabs ledges", "after a death `wait-until respawn`". Hints are authored; never put game facts there that perception should carry. **Tag told text.** A hint (or a perception line's `rule`) that says how the world responds (speeds, jump heights, rules, "X clears Y") starts with the exact, case-sensitive prefix `told: ` (the closed set is `told: ` and `simulated: `); a number about the world with no tag is told text hiding as interface. The core shows `told: ` text only with the told channel on (assisted by default) and `lint` warns on near misses (`Told:`, ` told:`) and on untagged hints with a digit next to a unit or physics word. What a button does and units/rates ("jump is the A button", "50 ticks per second") stay untagged. A blind run does not see `told: ` text by default, so anything a blind player must have goes in perception lines or in an untagged hint about the controls. Optional and experimental, platformers only: emit flight events (`takeoff`, `apex`, `land`: docs/facts-channels-0.md 11.3) so the core can write EXPERIENCE lines from the player's own jumps.

### reset

Seed everything from `req.seed` (RNG, `love.math`); apply `req.settings`; start `req.start`; zero tick counters, press-edge memory and event buffers. Return `{tick = 0, events = ...}` with the opening scene, the cast and the starting music as tick-0 events. The core sends one reset per process, so a second one may be refused.

### step (the hard contract)

- `req.frames >= 1`; `req.buttons` is held for **every** tick of the step. A button held this tick but not last tick is a press; nothing is held before tick 1.
- Return `tick = prev + frames`, and events with `prev < event.tick <= tick`, kinds declared. Stamp each event with the tick of the frame being simulated (inside the per-tick loop), not the tick when the command started.
- **Split-invariant**: `step(m)` then `step(n)` equals `step(m+n)`. Keep held mask, previous mask, timers and event diff baselines in persistent state, never in locals of `step`.
- Events come from wraps/hooks on the game's own functions and from diffing a small observation between ticks (level, actors present, hp, coins, dialogue page, music). Sort what you emit within a tick for tidiness; order is not significant to the core.
- Drain buffers per step; return empty lists as arrays (`json.array` in Lua).

### perceive (blind versus assisted)

- **Blind**: only what a human sees and hears: HUD, dialogue box, visible entities with visible pose and telegraphs, menu text, the layout of what is on screen. No timers, AI states, hidden inventory, off-screen facts, or "what will happen". Declare `"blind"` in `capabilities`.
- **Assisted**: blind plus internals (exact coordinates, velocities, hp, AI state, room links) and `admissible` actions. Declare `"assisted"`.
- Return `{tick, t_ms, mode, text, ui?, entities?, sounds?, admissible?}`. Build `text` from `lines` with provenance (`gruesight.perception{...}`, `gs_lines`); `text` must equal the lines joined with `"\n"`.
- `sounds`: if you map `music_cue`, put the current track in `sounds` (an entry whose id or source contains the track name) or `coverage` fails with "music cue started but no sound plays it". Derive `position_s` from ticks, never the audio clock.
- Observation is pure: `perceive`, `state_hash`, `state_dump` and `layout` must not advance an RNG, a timer or a "since last look" buffer. If the game's draw code mutates state, read state directly (SDLPoP reads `level.fg/bg`, never `get_tile`, which writes `curr_room_tiles`), or draw with a frozen RNG, and call `love.draw` every tick in `step` if the update needs its side effects.
- `entities`: `{id, kind, name?, world, screen, drawn, scale, facing?, state?}`. Scenery and props get `kind: "prop"` or `"scenery"`. Coerce numeric fields with `tonumber` (a string `"54"` from map data closed a Hawkthorne run). `screen` boxes you source as `game` must match the drawn sprite; see [references/perception.md](references/perception.md).
- `layout` is optional but unlocks the layout checks (`entrances`, `overlap`, `contrast`, ...). Without it they are skipped. Give at least sprite boxes if you can. `coverage` exempts text-less layout panels only when the item id contains `hud`, `dialogue` or `objective` (`check.rs`), so name HUD and dialogue chrome that way (`dialogue.box`).

### state_hash and state_dump

Whitelist the state; one field per dump line, stable names. Include the tick, held buttons and previous mask, **RNG state**, timers, every entity's scalar state and position (in creation-id order), scene or level, dialogue cursor, current music, and adapter state that shapes later events (pending dialogue page, last observation, next entity id). Leave out closures, images, cycle roots and addresses. Float format `%.17g` (the SDKs do this). A hash without RNG state lets a divergence hide until it shows in effects. If the RNG is unreadable (LuaJIT `math.random`), replace it with an adapter-owned generator (xorshift or LCG) whose state is a plain field, and hash that; if you cannot, say so in the notes.

### Encoding rules (the core rejects violations)

Integers are JSON integers (`30`, never `30.0`): `tick`, `seed`, `frames`, `tick_rate`, `screen.w/h`, `page/pages`, `z`. Empty lists may be `[]`, `{}` or absent. Strings must be valid UTF-8 (convert CP437 or Latin-1 game text). Logs go to stderr; flush every line; `quit` answers `{}` and exits 0. The SDKs do all of this; where an SDK covers your language, do not hand-roll JSON, hashing or the stdio loop. Where none does, see [references/other-engines.md](references/other-engines.md).

## 4. Determinism hazards and fixes

Replay re-runs everything in fresh processes and compares hashes, so a game that is deterministic inside one process can still diverge. In every case remove a hidden input. Concrete bugs the four adapters hit:

The table of hazards seen so far, with fixes, is in [references/determinism.md](references/determinism.md).

Also: do not call `setlocale(LC_ALL, "")` in C adapters; keep one RNG stream per system so one more draw in one system does not shift another.

When replay says `hash mismatch at tick T (last match: S)`, the divergence is in ticks S+1..T. With `state_dump` declared the core prints the first differing field, or says the two fresh replays disagree (adapter nondeterminism) or agree (recording came from another build). Run `gruesight replay <run> --diff` on good runs too.

## 5. Perception wording

Perception is the product. A blind agent's success depends on the text, not the harness. Failure of a blind run is an adapter bug until proven otherwise.

Read [references/perception.md](references/perception.md) before writing `perceive`: twelve wording rules and good/bad examples.

## 6. The bring-up loop

Commit the adapter first: runs pin to the game commit, and `new` refuses a dirty tree (use `--allow-dirty` only while iterating; the snapshot then lands in the run). Binary: `gruesight` (build with `cargo build --release` in the core repo, `target/release/gruesight`). Installed as a plugin, the core repo is the plugin's root, two directories above this file; you need Rust (`cargo`) and, if the binary is not on `PATH`, its full path in every command.

1. `gruesight.toml` in the game root: `adapter = ["luajit", "tools/gruesight/adapter.lua"]` (argv, no shell), optionally `workdir`, `runs_dir`, `hash_interval`, `[settings]`, `[checks]`, `prepare`. A fetched game already ignores `runs/`; elsewhere add it to `.gitignore`.
2. **`gruesight lint <game>` until clean, then `gruesight lint --stress <game>`.** Plain lint runs two fresh processes (the second splits every step), validates every payload with the path of each bad field and compares hashes tick by tick; it perceives only at the start and end, so it misses impurity and address-dependent bugs. `--stress` drives seeded random input in three processes (plain, split steps, `perceive` + `layout` before every step) and compares hashes tick by tick. It catches impure observation (perceive or draw mutating state) and cross-process differences (pointer- or address-keyed ids, hash-order iteration). Run both: Mari0's camera and NXEngine's ids each passed plain lint. Random input in quiet rooms still missed Hawkthorne's timer-order bug, which only real play found.

   **Then `gruesight lint --probes <game>`**, a fixed set of edge cases, each in a fresh process and bounded by a timeout. Pass means: a step with `frames: 0` is refused (`bad_request`) or changes nothing; one step as long as the longest play command (`tick_rate` x 600 frames) answers within 300 s; every button held at once, then released, gives the same hash whole or split; a second `reset` is refused or gives the first tick-0 hash again; `quit` with buttons still held, or after a refused step, answers `{}` and exits 0. Split steps are not probed here because plain lint and `--stress` already split. The zero-length and second-reset probes compare only the tick and `state_hash` (and events), so state you leave out of the hash can leak unseen. Get plain lint clean first: a broken `hello` or `reset` fails all five.
3. `gruesight new <game> --seed 1` then a few `gruesight act <run> hold right 30`, `look`, `wait 5`, `hold jump 1`. Note: `hold` and `wait` take ticks (`help` says how many make a second); `wait-until <event-kind> [--max <ticks>]` runs until an event. Read the output as the agent would. **Test every claim**: for each imperative line in the view ("press jump to continue", "press down at the door"), do exactly that and check the next view changed. `lint` and replay cannot catch a false instruction (NXEngine told agents to press jump on a tick the engine ignored it).
   **Save each move as a check.** Before any model plays, show that every action needed for progress can be done with `hold` and `wait`, and keep it in `move-checks.json` beside `gruesight.toml`; `gruesight lint` replays each one through `new` and `act` and fails on any mismatch:

   ```json
   {"checks": [
     {"name": "leave_start_room", "start": "2", "seed": 0, "steps": ["hold left 33", "wait 8"], "tick": 41, "hash": "48269b1d87b3c238"}
   ]}
   ```

   `steps` are `act` lines; `tick` and `hash` are what `gruesight act <run> hash` prints after them (`start` defaults to the first one, `seed` to 0). Keep each check to one move (a jump, a climb, a fight), not a route through the game. A change to the simulation or to the hashed state breaks them: look at the run before you record new values. If a move cannot be done, the adapter is missing a button or hides state.
4. `gruesight replay <run>`: expect `ok: replayed N ticks, verified M hashes and every tick's events`. Replay in several processes (3 is the done bar; a loop of 6 is cheap) to catch intermittents; real agent play found a bug random input did not.
5. `gruesight check <run>` and read each finding. Fix adapter bugs; for false positives (ceiling spawns, flip-screen falls) tune `[checks]` (`teleport_px`, `teleport_exempt`, `entrances_trust_from`) and note why. Skipped layout checks: say so.
6. Fix, commit, repeat. After each adapter change old runs are tied to the old commit; use `replay --against-head` when you want to ask whether HEAD still plays a recorded run.
7. **Mismatches.** Declare `state_dump`. `replay --diff` shows the first differing line. The dump names should be meaningful (`player.x`, `room`), not `q17`.
8. **Purity.** `lint --stress` covers it. For one specific run, `act` the same inputs with and without a `look` after every step; final hashes must be equal and `replay` must pass.
9. **Keep scratch output** (logs, `2>err.log`, probe scripts) out of the game tree; an untracked file makes `new` refuse the run.
10. **Blind runs come in two sets.** Reserve the held-out seeds before the first blind run. Bring-up runs are yours to read and fix from; held-out runs are only for the done check and you never look inside them ([references/blind-play.md](references/blind-play.md)).

Snapshot, renderer, `prepare` and cache behaviour that trips adapters: [references/pinning.md](references/pinning.md).

## 7. Finding events in unfamiliar code

Events are the second pillar of what the agent and projections see. Find the one or two functions that matter (die, win, level start, damage, pickup, dialogue open) and hook them, then diff cheaply for the rest.

Recipes: [Lua](references/lua.md), [C and C++](references/c-cpp.md).

## 8. The blind smoke test

After lint, replay and check are clean, hand the game to a small model (Haiku) that has only the command interface. Failures are perception bugs, not model bugs. Do not ask it to write per-step notes or explain its reasoning; observe its behaviour (commands issued, ticks used, where it got stuck, how it ended) from the run directory.

The brief to paste, what to observe and how to turn failures into fixes: [references/blind-play.md](references/blind-play.md).

## 9. Done criteria

All of these, with evidence in the notes:

1. `gruesight lint <game>`, `gruesight lint --stress <game>` and `gruesight lint --probes <game>` are clean (0 failed), `move-checks.json` covers the moves needed to progress (or says in the notes which cannot be done), and `layout` is either present or its absence is stated with the list of skipped checks.
2. `gruesight replay` is `ok`, 3 separate times each, for at least 3 recorded runs: one scripted by you, one played by an agent, one containing a single step of 600 ticks or more. The final hash (`gruesight act <run> hash`) is identical with and without a `look` after every step. RNG state is in the dump, or its absence is stated.
3. `gruesight check` reviewed finding by finding: each failure is fixed or explained as a false positive, with the `[checks]` change that documents it. Skipped checks listed.
4. Blind play without source access ([brief](references/blind-play.md)): every perception fix the bring-up runs drove is committed and re-tested, and then at least 2 of 3 held-out Haiku runs reached the first goal, judged by `gruesight score` without you opening them.
5. A `GRUESIGHT_NOTES.md` exists in the game repo with these sections: 1. Separability assessment (coupling table, hazards); 2. Adapter design (files, hello, reset, step, perceive, state hash and dump, layout); 3. Line counts split into game-specific and generic; 4. Problems hit and how fixed (the determinism bugs, with tick and cause); 5. Proof (which code ran, as below; lint output including `--probes`, replay and check output, a sample blind perception); 6. Blind play (the goal sentence, the `score` event, the command limit, seed sets, bring-up attempts, what confused it, fixes, every held-out result); 7. Not covered or unverified (RNG state unhashed, skipped checks, unreachable content, approximations), each with its reason and what would unblock it; 8. Asks for the core and SDK. Be honest about unverified claims.
   **Which code ran.** Open the proof section with three commits, taken from the run you quote and not from memory. `head -n1 runs/<id>/trace.jsonl` is the run header: `build.commit` is the game-repo commit that holds the adapter and the vendored SDK, `core.sha` is the gruesight commit of the binary that recorded it (absent when the binary was built outside a git checkout: say so and give `core.version`). The third is the gruesight commit the vendored SDK was copied from, in the note beside your copy. A header with `build.snapshot` (an `--allow-dirty` run) or without `build` (game outside git) is not proof of any commit: record a clean run, or say so.
6. The adapter, the vendored SDK (core commit noted) and `gruesight.toml` are committed, no path refers to the core checkout, `git check-ignore -v` is clean for every adapter path, the game's own files are untouched (or the `-D` renames are named), and nothing was pushed.

Leave the SDKs and core alone unless asked; record gaps under "Asks for the core and SDK".
