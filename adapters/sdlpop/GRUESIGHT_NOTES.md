# Gruesight adapter: SDLPoP

Goal: drive SDLPoP (C reimplementation of DOS Prince of Persia, `src/`) through the gruesight protocol (gruesight's `PROTOCOL.md`) without editing the game. These files are added to an untouched upstream checkout by `gruesight adapter fetch sdlpop`. Paths and line numbers are relative to `src/` and refer to the commit this branch is based on.

## 1. Separability assessment

### Frame loop and timing

- Entry: `pop_main()` (seg000.c:38) loads options, opens SDL, loads sprites, then `init_game_main()` (seg000.c:155) and `start_game()` (seg000.c:191), which ends in `init_game(level)` (seg003.c:27) and `play_level()` (seg003.c:50). None of these return: the whole game is nested blocking loops.
- `play_level()` is `for(;;)`: load level (cutscene first if any, seg003.c:62-78), `load_level`, `pos_guards`, `do_startpos`, `draw_level_first`, then `play_level_2()` (seg003.c:346) and, on return, loops with the returned level number.
- `play_level_2()` is the real frame: `check_quick_op`, set `timer_1` length (`custom->base_speed` = 5, or `fight_speed` = 6 while the sword is drawn, data.c:869-870), `timers()` (seg003.c:735), `play_frame()` (seg000.c:863), then either return (`is_restart_level` -> same level, or `next_level != current_level && !check_sound_playing()` -> next level) or `draw_game_frame()` (seg000.c:916), `flash_if_hurt`, `do_simple_wait(timer_1)`.
- **Rate**: `init_timer(BASE_FPS = 60)` (types.h:1373), one logic frame per 5 timer ticks, so **12 logic frames per second** (10 while fighting). The adapter reports `tick_rate` 12; fight frames therefore last 0.1 s of game time against a 1/12 s tick (a drift only in the time the adapter would convert to seconds, not in game logic).
- Pacing is wall-clock: `do_simple_wait` (seg009.c:3799) spins on `has_timer_stopped` (seg009.c:4225, `SDL_GetPerformanceCounter`). Both return at once when `is_validate_mode` or `replaying && skipping_replay`.
- **Level start**: `init_game` (seg003.c:27-45) sets `rem_min = 60`, `rem_tick = 719`, `hitp_beg_lev = 3` (`custom->start_minutes_left` etc.). The clock counts minutes of 720 frames.
- **Death**: `control_kid` (seg006.c:1394) sets `Kid.alive = 0` when `hitp_curr == 0`, then `play_kid` (seg006.c:1350) walks `alive` up to 7. The "Press Button to Continue" text (288 frames, seg006.c:1380) waits for shift. `process_key` (seg000.c:536, line ~577) turns shift-while-dead (`Kid.alive > 6`) into Ctrl+A, which sets `is_restart_level` (seg000.c:~612).
- **Restart / title**: `start_game()` is called from deep inside frames (text timeout `draw_game_frame` seg000.c:960-970, `expired()` seg001.c:644, demo level end, win). Its second and later calls clear the screen and `longjmp(setjmp_buf, -1)` (seg000.c:207) back to the first call's `setjmp` (seg000.c:202).
- **Level end**: `SEQ_END_LEVEL` (seg006.c:~662) does `++next_level`. In normal play `play_level_2` then waits until the end-level music stops (`check_sound_playing`, seg003.c:~388). Special exits: level 6 falling exit and level 12 seamless exit in `play_frame` (seg000.c:~890-905).
- **Win**: entering room 5 on level 14 reaches `check_the_end` (seg000.c:1256) -> `end_sequence()`, which blocks, plays the ending and calls `hof_write()` (seg001.c:777).
- **Time out**: `play_frame` calls `expired()` (seg000.c:911) when `rem_min == 0` -> `time_expired` cutscene -> `start_game()`.

### Input

- `control_kid` (seg006.c:1429) calls `do_paused()` (seg000.c:1703), which calls `read_keyb_control()` (seg000.c:1773) to turn `key_states[SDL_SCANCODE_*]` into `control_x` (left -1, right +1), `control_y` (up -1, down +1) and `control_shift` (held -1), then `process_key()`. `key_states` is filled by `process_events()` (seg009.c:3427) from SDL events.
- `read_user_control()` (seg006.c:1557) derives `control_forward/backward/up/down/shift2` edges (press = was released last frame) from those three values. So "a button held now but not last tick is a press" holds without any adapter logic.
- **Replay injection**: `control_kid` does `if (replaying) do_replay_move()` right after `do_paused()` (seg006.c:1431-1432). `do_replay_move` (replay.c:730) overwrites `control_x/y/shift` from `moves[curr_tick]` (one byte: x:2 y:2 shift:1 special:3, replay.c:~42), ignores shift while `Kid.alive > 6`, and turns the `special` field into `MOVE_RESTART_LEVEL` (restart) or `MOVE_EFFECT_END` (see "Sound" below).
- With `replaying && skipping_replay`, `do_paused` returns at once (seg000.c:1705), so SDL keyboard, pause menu and `process_key` never run.

### State

All of it is global (data.h, `data.c`), no heap structures except the surfaces:

| state | symbol | notes |
|---|---|---|
| Kid, Guard, Char, Opp | `Kid`/`Guard` (data.h:258/290), `char_type` (types.h:302) | `Char`/`Opp` are scratch copies swapped by `loadkid`/`loadshad` |
| level | `level` (data.h:162, `level_type` 2305 bytes: `fg[720]`, `bg[720]`, links, guards) | modified in place by play: loose floors, gates (`bg` = open amount), buttons |
| room | `Kid.room`, `drawn_room` (data.h:98), `next_room`, `different_room`, `room_L/R/A/B` | `drawn_room` follows `next_room` in `check_the_end` and decides which trobs animate (`is_trob_in_drawn_room`), so drawing is part of the logic |
| hit points | `hitp_curr`, `hitp_max`, `guardhp_curr`, `guardhp_max` | |
| timers | `rem_min`, `rem_tick`, `is_feather_fall`, `resurrect_time`, `united_with_shadow`, `guard_notice_timer`, `grab_timer`, `exit_room_timer`, `text_time_remaining/total` | |
| animation tables | `trobs[TROBS_MAX]` + `trobs_count`, `mobs[14]` + `mobs_count` (data.h:429/500) | gates, spikes, chompers, loose floors, falling tiles |
| RNG | `random_seed` + `seed_was_init` (data.h:229/231); `prandom()` (seg009.c:410) is a plain LCG | seeded from `time(NULL)` if `seed_was_init == 0` |
| savestate list | `quick_process()` (seg000.c:256) | the game's own list of state variables, shared by quicksave and replay savestates; no pointers |

### Determinism and the replay path

- A `.p1r` replay (doc/replay_format.txt) holds: an embedded savestate (`quick_process`), the options section, `start_level`, `saved_random_seed`, and one `moves[]` byte per frame. Replaying sets `random_seed = saved_random_seed; seed_was_init = 1` at `curr_tick == 0` (replay.c:733) and feeds `moves[]`.
- Sound is the one wall-clock input in vanilla play: `check_sound_playing()` (seg009.c:2478) reads flags the SDL audio thread clears, and it gates: the death delay (seg006.c:1362-1400), level exit (seg003.c:388), the level-1 intro crouch (`need_level1_music`, seg005.c:316-323), feather fall length (seg003.c:~515). Replays cannot see that, so the recorder writes `MOVE_EFFECT_END` into `moves[]` when the sound ended (seg003.c:522, seg005.c:323).
- `replaying && skipping_replay` (and `is_validate_mode`) disables all of it: `play_sound_from_buffer` returns first thing (seg009.c:2435), `delay_ticks`, `start_timer`, `do_wait` do nothing, cutscenes are skipped (seg003.c:72). This is the `prince --validate=file.p1r` path (seg000.c:81), which the project uses to check replays headless in CI.
- Not deterministic by itself: nothing found. No `time()` besides the unseeded `prandom` and the replay header, no `SDL_GetTicks` in logic, no uninitialised memory in the `quick_process` list (all structs are packed byte structs, globals are zero-initialised). Verified across processes (see section 3).

### Headless stepping

- Yes, one frame can be stepped without a window. `is_validate_mode` skips `SDL_CreateWindow` (seg009.c:2600); `SDL_Init(VIDEO)` still runs, so the adapter sets `SDL_VIDEODRIVER=dummy` and `SDL_AUDIODRIVER=dummy`. Software surfaces (`onscreen_surface_`, `offscreen_surface`) work as usual and the game still draws every frame into them. Drawing is kept on purpose: `draw_game_frame` carries logic (`drawn_room`, text timers, `play_next_sound`).
- Throughput: 5000 frames in about 0.12 s.

### What writes files

| write | where | when | handled |
|---|---|---|---|
| `SDLPoP.cfg` | menu.c:2410 | in-game menu changes | menu never opens (`do_paused` skipped) |
| `PRINCE.SAV` | seg000.c:2151 | Ctrl+G | key never sent |
| `QUICKSAVE.SAV` | seg000.c:381 | F6 | key never sent |
| `PRINCE.HOF` | seg001.c:780 | end of game (`hof_write`) | the adapter stops before `end_sequence` |
| replays | replay.c:821 | recording only | never recording |
| screenshots | screenshot.c:35 | F12 | key never sent |
| `~/.local/share/SDLPoP/...` | `get_writable_file_path` mkdir, seg000.c:2487 | only on the writes above | `HOME` is a private empty temp dir, removed at exit |

Reads: `SDLPoP.ini` and `data/` are found relative to the cwd first (`locate_file_`, seg009.c:137), so the adapter works from a read-only snapshot. Checked: a `chmod -R a-w` copy runs 600 ticks with no error output and no new files.

### Coupling table

| Subsystem | Coupling | What the adapter does |
|---|---|---|
| Main loop | `play_level_2` blocks forever and sleeps on wall-clock timers | The adapter owns the loop: it copies the body of `play_level_2` and the loop head of `play_level` (about 50 lines) and calls the game's own `timers`, `play_frame`, `draw_game_frame`, `load_level`... |
| Restart / title | `start_game()` longjmps to a stale `setjmp` | `first_start = 0`, then the adapter does its own `setjmp(setjmp_buf)` around every frame; a landing means "game over", handled below |
| `end_replay()` | called from the text-timeout and the win check; would `exit(0)` or reload options | seg000.c is compiled with `-Dend_replay=gs_end_replay`; the adapter longjmps to the same landing |
| Boot | `pop_main()` is one function and never returns | seg000.c is compiled with `-Dinit_game=gs_init_game`; the adapter's `gs_init_game` longjmps back to `main()` once everything is loaded, so `pop_main`/`init_game_main` run unmodified |
| Input | `key_states` -> `control_*`, or `moves[]` in replay | Replay path: write `moves[1]` before every frame |
| Sound | wall-clock `check_sound_playing` | Never plays (replay skip). Level exit is instant, death-to-"Press Button" is instant, the level-1 crouch lasts 2 frames, feather fall lasts 225 frames (the game's own cap, seg003.c:~518). The adapter synthesises `MOVE_EFFECT_END` for the last two |
| Cutscenes | `load_intro` blocks | Skipped, as in any replay (`replaying`) |
| RNG | LCG in `random_seed` | `reset.seed` is stored before boot (`seed_was_init = 1`) |
| Files | see table above | none reached |
| SDL | video init, surfaces | dummy video and audio drivers, no window |

Worth knowing: "validate mode" alone is not enough to make the game headless and deterministic. `is_validate_mode` only drops the window and the waits; `replaying && skipping_replay` is what silences sound and the input polling.

## 2. The adapter

Files (no game source edited):

| file | what |
|---|---|
| `gruesight/adapter.c` | protocol loop, tiny JSON reader, game driver, events, perception, hash, `state_dump` |
| `gruesight/run.sh` | builds the adapter on demand into `${GRUESIGHT_CACHE:-$HOME/.cache/gruesight}/sdlpop-adapter/<sha of sources>/` and execs it |
| `gruesight.toml` | `adapter = ["sh", "gruesight/run.sh"]`, `hash_interval = 60`, `[checks] teleport_px = 400` (a falling Prince covers about 33 world units per tick, so two samples 10 ticks apart can be 330 apart) |
| `.gitignore` | added `runs/` (the core writes runs next to the game) |

`run.sh` compiles every `src/*.c` except `main.c` (which only has `main`) plus `adapter.c` into a temp dir with the Makefile's flags, in parallel, then `mv`s the dir into place (parallel replays race safely). Cold build about 1.5 s. Game build logs go to stderr. `.gitignore` swallows `*.o`, `prince`, `*.cfg` and `*.p1r`, none of which the adapter needs; `git check-ignore` is clean for `gruesight/*`.

### Boot, reset and ticks

- `reset` stores the seed and the start level (`"1"`..`"14"`), sets `HOME`/`SDL_*` env, argv[0] = `./prince`, and runs `pop_main()` up to the jump into `init_game`. It then sets the replay flags (`replaying = skipping_replay = is_validate_mode = 1`, `replay_seek_target = replay_seek_2_end`, `num_replay_ticks = INT_MAX`, `g_deprecation_number = 2` so the DOS-compatible RNG waste in `loose_shake` happens), gives every sound slot an inert buffer so `play_sound` records the id, copies `init_game`'s body and runs the level setup.
- One protocol tick = one `play_level_2` iteration (`timers`, `play_frame`, restart / next-level / `draw_game_frame`). A level change or restart is completed inside the same tick (`free_peels`, level setup), so the state seen after a tick is always a playable frame.
- `curr_tick` is pinned to 1 before each frame so `do_replay_move` never takes its first-tick branch (reseed, savestate restore) and `moves[]` never overflows.
- Buttons map to the replay byte: left/right -> x, up/down -> y (left and up win when both are held, like `read_keyb_control`), shift -> shift bit. Specials are pure functions of state: shift while `Kid.alive > 6 && rem_min != 0 && level != 15` -> `MOVE_RESTART_LEVEL`; `need_level1_music == 2` or `is_feather_fall > 225` -> `MOVE_EFFECT_END`.
- Game over: `start_game()` and `end_replay()` land at the per-frame `setjmp`. Cause is read from state: text 288/36 frames -> "did not press a button after dying"; `rem_min == 0` -> "time ran out"; level 14 win -> the run is finished (perception says THE END, steps keep counting ticks); anything else -> "back to title". Except for the win, the adapter then begins a new game on the start level (the game would show the title and wait for a key).
- Seed: `random_seed = reset.seed` before `pop_main`, so every RNG draw from the first level load on is reproducible. This is earlier than a replay (which reseeds at its first gameplay frame); it is equivalent for a fixed seed.

### hello

- Buttons: `left right up down shift`.
- `tick_rate` 12, screen 320x200, capabilities `blind assisted state_dump` (no `layout`).
- Starts `1`..`14` (default `1`), `continuous_starts = ["1"]`. Level 15 (potions) and the title are not offered.
- Event kinds (standard mappings in brackets): `room_enter` [scene], `level_start` [attempt], `level_clear` [success], `death` [fail, reason spikes/chomper/fell/guard/unknown], `level_restart` [retry], `guard_enter` [actor_enter, `from` only when the guard appears in column 0 or 9], `guard_exit` [actor_exit], and unmapped `hp_change`, `guard_hp_change`, `potion` (life, feather fall, inversion), `sword_pickup`, `gate_open`, `gate_close`, `sound` (game sfx id and name), `game_over`.
- `sound` is deliberately not mapped to the standard `sfx`: the `coverage` check would then ask for a perceived sound at that tick, and the adapter does not produce `sounds`.
- Hints: tick length, the shift-to-grab/climb rule, shift to restart.
- `reset` returns tick-0 events (`level_start`, `room_enter`).

### perceive

- Blind text: level, room, HP; column (0 left .. 9 right) and row (0 top .. 2 bottom), facing, pose (standing, running, jumping, jumping up, hanging, climbing up, crouching, falling, drinking, fighting, dead...); what the Prince stands on; features along the row ahead and behind with distances (gaps with width, walls, closed/open gates, spikes, shaking floor, potions with colour, chompers, raised and flat pressure plates, exit door, sword, mirror, skeleton, an adjacent pillar); ledges one row up, with which way the Prince faces; the other character with distance, HP, facing, sword, and whether it is winding up a strike or striking (from `Guard.frame`); a 3x10 ASCII map, `@` the Prince, `M` the guard, with a legend of only the symbols drawn on it; the game's own message under the room while it shows (level number, time left, "Press Button to Continue").
- Only what is on screen (checked by rendering, 2027-01-01): a loose floor is drawn pixel for pixel like a floor, so it is named only once it shakes. The two pressure plates look different (raised, flat), so both are named by their look and neither by what it does. A pressed opener is drawn as plain floor while its door is held, and is not named then. Nothing says what lies past a screen edge. The room number is the level file's and serves only as a name for the screen.
- Every line carries a source (`derived` with a rule, `game` for the message, `authored` for the restart instruction), so `--strict` works. Hints are authored.
- Blind never says what a potion does: small health and poison both read "small, red" (as far as the sprite colour goes; the colour mapping of types 5 and 6 is inferred, not checked on screen).
- Assisted adds exact `x/y`, `frame`, `action`, `seq`, `fall_y`, remaining time ticks, feather and inversion state, `random_seed`, room links, guard AI fields, real potion effects, gate open amounts, and `admissible` (button combinations that do something in the current pose).
- Entities: the Prince (`player`), the guard (`character`: the adapter does not say who is hostile), and every notable tile of the room as `prop`. Blind `state` holds the visible numbers a program needs: column, row and pose for the Prince; column, row, HP and sword for the guard. `screen` boxes are in the 320x200 frame of the current room (x = column * 32, a tile is 32 px wide, y from `y_land`). `world` boxes are continuous across rooms: rooms are placed on a grid by walking the room links from the start room, and the game's own shifts (x by 140, y by 189 at a border) make the numbers line up. `Char.y` is a byte, so a Prince just above the room (level 7 entry) reads 248..255 and is converted to a negative value.
- Perception reads `level.fg/bg` directly. It never calls `get_tile` and friends, because those write `curr_room_tiles` (a hidden input).

### state_hash and state_dump

- FNV-1a 64 over: every field of `quick_process()` (the game's own savestate list, minus `curr_tick`), then the adapter's tick, level counter, finished flag, held buttons, text timers, `resurrect_time`, `exit_room_timer`, `different_room`, `next_room`, `is_restart_level`, `keep_last_seed`, `preserved_seed`, `hitp_beg_lev`, `checkpoint`, `seamless`, `mobs_count`, `trobs_count`.
- `state_dump`: one `name=value` line per field (scalars in decimal, characters expanded, big blobs as size and hash, per-room tile hashes, every trob and mob). The `qNN` names are a copy of the order in `quick_process`; they are labels only.

### Gaps

- **No `layout`**: the layout-based checks (`entrances`, `overlap`, `contrast`, ...) are skipped. The room geometry is easy to export; sprite boxes are approximate (22x45 px around `Kid.x`).
- **No real sound**: nothing audible happens; the `sound` events are the only trace. Consequences listed in the coupling table (instant death delay, instant level exit, 2-frame level-1 crouch).
- **Fight speed**: 10 Hz in fights, reported as 12 Hz ticks.
- **Level 14**: the win stops the run at room 5 (no ending cutscene, no hall of fame). Not walked through for real; the trap was exercised with a debug op that sets `next_room = 5`. Level 14 itself is a short hall where time does not run.
- **Level 15** (potions), the demo level 0 and the title screen are unreachable.
- **Cutscenes** between levels are skipped (as in replays).
- **Second `reset`** in one process is refused (`internal`); the core never sends one.
- Perception heuristics: "ledge to climb" assumes an open edge next to a floor one row up; chomper and spike timing are not described; falling past the bottom row is stated only as "falls off the bottom of the screen". Gate events (`gate_open`, `gate_close`) still name gates in any room of the level; changing them would change what old recordings replay against.
- Death reasons are inferred (frame 177 spikes, 178 chomper, airborne in the last 4 ticks "fell", guard in the room "guard"), `unknown` otherwise.
- `debug_set` (`rem_min`, `next_level`, `next_room`) is an adapter-only test hook, not part of the protocol.

### Friction with the core, specific to a C game

- A game that needs a build step cannot ship a binary in the snapshot (gitignored): `run.sh` builds on demand and every command (`act`, `check`, ...) pays the `shasum` of the sources before exec (about 25 ms).
- A game whose main loop blocks needs a control inversion. There is no hook in the core for that, so the adapter copies the loop; the same copy must be revisited when the game's loop changes (the source hash in `run.sh` changes with it, so stale binaries cannot be used).
- C headers have no JSON; the adapter carries a 60-line reader and writer. A cJSON-free reader is fine for the request shapes, but any adapter author would rediscover that `settings` and `buttons` need real parsing.
- stdout: game `printf`s go to the protocol pipe unless `dup2` is done before the first game call.

## 3. Proof (checked by the orchestrating session, not only by the adapter's author)

- Build: Homebrew `pkgconf` and `sdl2_image` were installed (sdl2-compat was already there). The stock Makefile needs `CPPFLAGS=-D_DARWIN_C_SOURCE` on current macOS (`strcasecmp`, seg000.c:76). `run.sh` passes that flag; no game file was changed.
- `gruesight new . --seed N` followed by `act step/look`: works. Different seeds give different `random_seed` at tick 0, so the seed reaches the game.
- `gruesight replay`, re-run in separate processes for every run: all ok.
  - `runs/20261121T212021Z-s1`: 3862 ticks, 66 hashes.
  - `runs/20261121T212033Z-s1`: 1875 ticks.
  - Haiku's real-play run `runs/20261121T212247Z-s11`: 1159 ticks, 124 hashes, 3 of 3 processes identical.
- `gruesight check`: the 6 checks that run pass. The 8 layout-based checks are skipped.
- `project gameplay` and `project screenplay`: correct scene log, `level 1: 4 attempts, 3 fails (guard), 3 retries`, and "GUARD enters" in room 3.
- Ground truth for the blind map: the real game's `prince megahit 1 --screenshot` (dummy video driver, run from a scratch copy) shows the start room. In an eyeball comparison of that one room, the gap, ledge, torch row, pillars and the loose-floor tile (confirmed by tile id) match the ASCII map. Decorative rubble shows as plain floor, which is walkable, so that is correct. `--screenshot-level` (the whole level) shows that row 1's left side is brick and that level 1's way left is along row 0.
- `checks.json` for Haiku's run: teleport, objective_target, dead_walk, stuck, claims and hud_words pass. The other 10 are skipped (no `layout`, no provenance).
- Core tested at commit `db24c08`.

## 4. Haiku, blind, level 1

Brief: only the `act` commands, the button list, "frozen between commands, use big steps". No source, no advisor, at most 150 commands.

- **Result:** not cleared. About 118 commands; rooms 1, 2 and 3 reached; 3 deaths, all to the room-3 guard, each followed by a restart.
- **Perception gaps it exposed (adapter side, not yet fixed):**
  1. **Edges list a neighbouring room even when the way is blocked.** Verified: a scripted `step 24 left` from the start emits `gate_close {room 5, col 9, row 0}` at tick 4. That is the gate that slams shut behind the Prince at the start of level 1. After that, "bumped" fires and he stays in room 1. The game's whole-level screenshot shows room 5's column 9 is brick on row 1, so going left is blocked by design and the adapter has no bug. But the blind text says "plain floor to the room edge" and "left edge -> room 5", while a sighted player sees the closed gate drawn at the screen edge. Perception should describe the neighbouring room's facing column ("closed gate just past the left edge"). Haiku spent about 30 commands on this.
  2. **Nothing says the Prince is unarmed.** Haiku tried shift as an attack. The text should say "no sword" and that an unarmed Prince cannot fight.
  3. **Pillars.** `p` sometimes blocks and sometimes doesn't. The map should mark pillars that block movement.
  4. **Turning and bumping eat input.** No hint covers this. Running momentum makes short steps overshoot by 1-2 columns.
  5. **Ambiguous text.** "floor directly above you" doesn't say whether that edge can be grabbed.
- **Positive:** the ASCII map plus "ledge to climb N rows up, M columns right" was enough for it to find the shift-jump-grab-climb sequence without reading any source.

## 5. Verdict and asks for the core

**Reused unchanged:** the protocol, schema, `new`/`act`/`session`/`replay`, pinning, `check`, screenplay, gameplay, tick-0 events and `hints`. Nothing in the core was edited or needed editing.

**Adapter size:** `adapter.c` 744 lines, `run.sh` 33, `gruesight.toml` 6. That is 783 new lines in total, against Hawkthorne's 923 total. There is no vendored code: the JSON reader and writer are hand-written (about 60 lines). That is a known shortcut, and swapping in cJSON is the fix if request shapes grow. No game source edits, only two `-D` renames when compiling seg000.c.

**Time:** about 40 minutes of wall clock from clone to Haiku's result. The adapter itself took 28 minutes, written by one subagent.

**Why determinism was easy here:** the game's state is all global packed structs, and it already has a replay path built for determinism. That path skips sound and wall-clock waits. Unlike LuaJIT there is no address-ordered iteration, and real play replayed cleanly the first time. The hard parts were turning the blocking main loop inside out and writing perception.

**What the core/protocol should change for non-Lua games:**

1. ~~A build/prepare hook~~ **Already in the core:** `prepare` in `gruesight.toml` (commit 3793cb2) runs once per snapshot. The adapter should move the compile from `run.sh` into `prepare`, building into the snapshot so it no longer pays a source hash per spawn. That is an adapter follow-up, not a core ask. Remaining core ask: let `prepare` run where a C toolchain exists, and say so in `lint`.
2. **A C adapter SDK** (a single header): the stdio loop, a JSON writer and a reader for request shapes, FNV hashing and error codes. The Lua SDK covers only Lua. Every C or C++ adapter will otherwise hand-write the same 100 lines, along with the `dup2` that keeps the game's `printf` off the protocol pipe.
3. ~~Make `state_dump` standard~~ **Already in the core** (e3f0548). The adapter declares and implements it, and replay's first-differing-field report works with it.
4. **Let checks fall back to `perceive` entity boxes when there is no `layout`.** `entrances`, `overlap` and `story_active` need only entity boxes, yet today 8 checks skip on any adapter without `layout`.
5. **Variable game time.** SDLPoP runs at 10 Hz while fighting and 12 Hz otherwise. Options: an optional `t_ms` in the `step` response, or an optional `dt` per tick. Today fight time is reported 20% short.
6. **Flip-screen games.** Allow an optional `room` (or `space`) on entities. `teleport` and `dead_walk` would then compare positions within one coordinate space, and adapters wouldn't have to synthesise world coordinates by walking room links. Today a fall legitimately covers about 330 units per 10-tick sample, so `teleport_px` had to be raised to 400 for the whole game. Per-kind or velocity-aware thresholds would avoid weakening the check everywhere.
7. **Decouple `sfx` from `coverage`.** By design (a0c705a), mapping game sounds to the standard `sfx` makes `coverage` demand perceived `sounds`, so the adapter left sounds unmapped. A game with no audible-sound model, like a headless replay-path driver, would want `coverage` to require perceived sounds only when the adapter declares a `sounds` capability.

**Verdict:** engine-agnostic reuse holds. A C, flip-screen, fixed-rate game with a blocking main loop fit the protocol with zero core changes and an adapter smaller than the Lua one. The protocol's demands (split-invariance, pure observation, deterministic replay) were cheap to meet in a game designed with replays in mind. The cost is per-game: control inversion, and above all perception. A blind agent's success depends on the perception text, not on the harness.

## 6. Constants for the standard view

Sources: `src/` at this branch; runs are `runs/<id>` (gitignored; reproduce with the command given); "driver" means `gruesight/measure.py <scenario>` (commit 1e7e17f), which talks to the adapter directly because the core CLI cannot send `debug_set`. `debug_set` gained two adapter-only options for that (commit 5d87f91): carve a tile (`tile_room/row/col/type`) and stand the Kid at `kid_x/kid_y/kid_dir`. Nothing under `src/` changed. Units: `Char.x` is internal units (14 per tile), `Char.y` is screen px (1:1), all tick numbers are protocol ticks (one logic frame each).

### Q1: what a map cell means

A row-r `_` is the floor of its **own** tile: the Prince in row r stands on the floor line at the **bottom** of row r's cell, not on the top of the tile below.

- `y_land[] = {-8, 55, 118, 181, 244}` (data.h:506). `Char.y` for a Prince standing in row r is `y_land[r+1]` (55, 118, 181): `land()` snaps `Char.y = y_land[Char.curr_row + 1]` (seg005.c:124; ledge grabs do the same, seg006.c:1213) and `do_fall` keeps falling while `y_land[curr_row+1] > Char.y` (seg005.c:42), then `tile_is_floor(tile at curr_row)` decides between `land()` and `inc_curr_row()` (seg005.c:105-109). `y_to_row_mod4(y) = (y+60)/63 % 4 - 1` (seg006.c:804) inverts it (55 -> 0, 118 -> 1, 181 -> 2).
- Drawing: `draw_room` draws row r with `draw_bottom_y = 63*r + 65`, `draw_main_y = draw_bottom_y - 3` (seg008.c:129-131); the floor piece is `tile_table[1]` with base_y 1 (seg008.c:30), so its slab sits at the bottom of the cell, directly under the line y = 63r+55 where the feet are. The adapter's own tile boxes use the same rule: `sx()` gives row r the box `y_land[r+1]-63 .. y_land[r+1]` (adapter.c:427).
- `get_tile` is only called with `Char.curr_row` for "what am I standing on" (`get_tile_at_char`, seg006.c:1008 area); the tile array index is `row*10 + col` (seg003.c:154).
- Adapter row: perception prints `Kid.curr_row` clamped to 0..2 (adapter.c:453-460) and puts `@` on map row `kr` at column `kc` (adapter.c:496). `curr_row` is the game's own field: `start_fall` and `do_fall` increment it (seg006.c:1103, seg005.c:108), `SEQ_UP` (climbing) decrements it (seg006.c:603), room changes recompute it from y (seg002.c:411, 416). Column is `get_tile_div_mod_m7(dx_weight())` (seg006.c:123), which depends on the animation frame: the printed column is **not** monotonic while running (run `runs/20261125T065006Z-s1` t=27..33: c1 c2 c1 c1 c2 c3 c2). Use the column only for a standing Prince.
- Scripted check, run `runs/20261125T065006Z-s1` (`printf 'step 12\nstep 1\nstep 1\nstep 1\n' + 30 x 'step 1 right' | gruesight session . --seed 1 --mode assisted`; map row 1 is `@__p.#####`):
  - t=12 landed on row 1 col 0 (`_`), y=118, row 1; t=19 standing (frame 15), still y=118, no fall.
  - t=20..38 runs along row 1 `_` cells, y=118 constant, HP 3.
  - t=39 reaches col 4 (`.`): action 3 falling, row 2 (y 121); t=43 fall_y=18; t=44 lands on row 2, y=181, HP 3 (a one-row fall is free).

### Q2: constants

| constant | value | source | measured |
|---|---|---|---|
| tick rate, normal | 12 logic frames/s (timer 60 Hz, 5 ticks per frame) | `BASE_FPS 60` types.h:1373; `base_speed = 5` data.h:869; `set_timer_length(timer_1, base_speed)` seg003.c:367; a displayed second = `rem_tick % 12` seg003.c:327 | game-clock side only: `rem_tick` 719 -> 707 after 12 ticks (run `20261125T064258Z-s1`, t=0 and t=12). **Wall clock not measured**: the adapter is frozen between commands and never sleeps, so 12 Hz is the source value, not a stopwatch reading |
| tick rate, while fighting | 10 frames/s (`fight_speed = 6`, used while `Kid.sword == sword_2_drawn`) | data.h:870; seg003.c:364 | not measured (no fight; the adapter reports 12 Hz regardless, see section 5 ask 5) |
| tile width | 14 internal units = 32 px; 10 columns = 140 units = 320 px; units to px: `(x - 58) * 320 / 140` | `TILE_SIZEX 14`, `SCREENSPACE_X 58` types.h:1427,1431; adapter.c:557 | room wrap: x 196 -> 61 between t=31 and t=32 (+5 run dx, room 11 -> 14 is +140), run `20261125T064534Z-s1-2` (`--start 9`) |
| tile height | 63 px, 3 rows = 189 px (screen play area 192) | `TILE_SIZEY 63` types.h:1430; `SCREEN_GAMEPLAY_HEIGHT 192` types.h:1440; floor lines `y_land` 55/118/181 data.h:506 | y at landings 118 and 181 (run `20261125T065006Z-s1` t=19, t=44); vertical room wrap: y 205 + fall 33 = 238 = 49 + 189 (driver `fall`, 3-row case, t=17 -> 18) |
| run speed, steady | 26 units per 8-tick cycle = 3.25 units/tick = 39 units/s = **2.79 tiles/s** (89 px/s, 4.3 ticks per tile) | run cycle `runcyc1` dx 5,1,2,4,5,2,3,4 (seqtbl.c:251-259) = 26 over frames 7..14 | frame 7 at t=39 x=82, t=47 x=108, t=55 x=134 (26 each), room 14, run `20261125T064534Z-s1-2`; across the room seam t=31 x=196 -> t=39 x=82+140 = 222 (26). Start-up is slower: frames 1-6 (seqtbl.c:246-250) cover x 77 -> 91 in t=20..26 |
| jump up, 1 row | reaches a ledge 1 row up, climbs onto it. Press-to-hang 12 ticks, hang to standing on the upper row about 10 more ticks | `check_jump_up` seg005.c:693 -> `can_grab` seg006.c:1606; needs floor in front-above and no floor above the Prince | driver `jumpup1`, Prince at x=126, press up t=0: hanging t=12 (frame 78), climb by up from t=15: row 1, y=118 at t=22, standing t=33. Grab works only for x >= 124 of the column (the last 4 of 14 units before the ledge): x 114..123 jump and drop back (min y 175) |
| jump up, 2 rows | **no**. A jump with nothing above rises only 6 px (dy -4, -2) and drops back | `highjump` seqtbl.c:637-650 (`jump_up` seg005.c:734). A grab looks only at `curr_row - 1` (seg006.c:1285). The 2-row "super high jump" needs feather fall (seg005.c:748-761, `is_feather_fall`) | driver `jumpup2`: floor on row 0, Prince on row 2, x 114..127, all 14 positions: poses jumping up -> standing, min y 175 (181 - 6), never hangs. Feather-fall super jump **not measured** (no potion setup) |
| running jump, length | 62 units (4.4 tiles) from frame 34 takeoff to frame 44; clears a gap of **3** empty columns, not 4; takeoff is auto-aligned to the edge when an edge is within 2 tiles (`run_jump`) | `runjump` seqtbl.c:402-413 (dx 5,6,3,5,7,12,8,8,4,4 = 62); `run_jump` seg005.c:898-920 | driver `runjump`: takeoff t=14 at x=106, frame 44 at x=168 (62); gap cols 4-6 (W=3) CLEARED, gap cols 4-7 (W=4) fell to row 2. A takeoff made 29 units early (x=85) clears only W=1 |
| running jump, height | 14 px peak (dy -3, -9, -2, then +11, +3); no row gained (row = 63 px) | seqtbl.c:408-413 | driver `runjump`: y 118 -> 104, back to 118 on landing |
| standing jump, length | 36 units (2.6 tiles) to frame 27; clears a gap of **1** empty column; must start within 8 units of the edge | `standjump` seqtbl.c:381-399 (dx 2x5,7,9,5,1,4 = 36) | driver `standjump`: frame 16 -> frame 27 x +36 every time; W=1 cleared from start x=106 (gap begins x=114) up, fell from x<=104; W=2 and W=3 fell from every start x |
| standing jump, height | 6 px (dy -6, +6) | seqtbl.c:391-392 | driver `standjump`: y 118 -> 112 |
| fall, 1 row | free: lands with fall_y 21 (< 22), crouch, 0 HP | `fall_y < 22` seg005.c:174; `FALLING_SPEED_ACCEL 3` types.h:1436, max 33 types.h:1435 | real run `20261125T065006Z-s1` t=39..44 (fall_y 18 at t=43, lands t=44, HP 3); driver `fall` 1-row case, same numbers |
| fall, 2 rows | costs **1 HP** (of 3), crouch; fatal if only 1 HP left | `fall_y < 33`, `take_hp(1)` seg005.c:187-198 | driver `fall` 2-row case: fall_y 18, 21, 24, 27 at t=13..16, lands t=17 with `hp_change -1`, HP 3 -> 2 |
| fall, 3+ rows | **death** (`take_hp(100)`, sound 0) | else branch seg005.c:202-209; `FALLING_SPEED_MAX 33` types.h:1435 | driver `fall`: 3 rows fall_y 30 -> 33 at t=17 -> 18, `hp_change -3` at t=19; 4 rows same, dies at t=21. Real run `20261125T064533Z-s1-2` (`--start 7`): starts above room 1, falls rows into room 3, fall_y 33 at t=12..15, lands t=16 `hp_change -3`, `death reason fell` |

Rows fallen, not height, decide: the thresholds read `fall_y` at the landing tick, and `fall_y` grows 3 per tick from 0 (cap 33), so a fall that starts with a non-zero `fall_y` (for example out of a running jump, `rjumpfall`, seqtbl.c:519) can reach a threshold sooner. Not measured: the HP cost of such falls.

### Source versus measurement

- No number disagreed with its source constant: run cycle 26, standing jump 36, running jump 62, fall thresholds 22/33, `y_land` 55/118/181.
- One surprise, the printed column flickers backward while running (see Q1); it is `dx_weight()`, not an adapter bug.
- Two gaps between a spec author's expectation and the game: a running jump clears 3 empty columns (lands on the 4th), and the sword-fight rate (10 Hz) is not visible through the protocol.
- Not measured: wall-clock tick rate, fight tick rate, feather-fall super jump, falls that begin with non-zero `fall_y`, the width of the floor slab sprite itself (only its row base `draw_bottom_y = 63r+65` comes from the source).

## 7. Frame renderer

**Built.** `gruesight/render.py` (stdlib only) implements the core's `[renderer] frames` contract (`gruesight.toml`: `frames = ["python3", "gruesight/render.py"]`). It reads the run header and `inputs.jsonl`, spawns `sh gruesight/run.sh`, speaks the normal protocol (hello, reset, `step` split exactly at the target ticks, quit) and at each target sends the adapter-only op `render {path}`. The adapter saves `onscreen_surface_` with `IMG_SavePNG`. `--sheet` composes the frames into a 4-column grid in Python (`frames/sheet.png`); `--out DIR` overrides `<run>/frames`; `--log F` appends the adapter's stderr to F. Any failure exits 1.

**Why that surface, and why it is pure.** The game draws a tick into `offscreen_surface` and `draw_game_frame` copies the dirty rects (or the whole room on a room change) into `onscreen_surface_`, a 320x200 24-bit RGB software surface. In the headless validate path that blit still runs (`update_screen`, the texture upload, is what is skipped, and it is not needed), so after a `step` the surface already holds the finished frame, bottom HUD line and message text included. The only overlays (`draw_overlay`) are debug-cheat timers, off by default. `render` only reads that surface and writes a file: no game global is touched, so `state_hash` is identical with and without it (test 2). It is not in `hello.capabilities` and not in `perceive`, and the core never sends it during play or replay.

**Calling it.**
- Directly: `python3 gruesight/render.py runs/<id> 120,240 --out /tmp/x [--sheet]` (cwd = game root).
- Through the core: `gruesight bundle <run> 0-60 --frames-every 12` (frames land in `<bundle>/frames/`, listed in `manifest.json`).
- Tests: `python3 gruesight/test_render.py` (byte-identical PNGs across two invocations, hash purity across a render, frames differ when the Kid moved).

**Speed** (M-series Mac, warm adapter build cache): one frame at tick 600, including process boot, reset and replay: about 210 ms wall. 88 frames every 12th tick of a 1062-tick run: 0.49 s total, **5.6 ms per frame** amortised. Boot dominates; stepping is about 0.1 ms per tick.

**Checked end to end.** A run made on the clean commit pinned `build.renderer`; `bundle 0-60 --frames-every 12` wrote 6 frames (0,12,...,60), all listed in `manifest.json`; `gruesight replay` still verified all hashes and events. The tick-60 frame shows the Prince in the bottom row at column 5 of room 1, matching the blind text.

**Proposal for the core.**
- `gruesight frame <run> --at T[,T..] | --every N [--out file.png|dir] [--sheet]`, a thin wrapper over the renderer, so an operator does not need a bundle to look at one tick.
- **Blind-safety.** The contract writes frames to `<run-dir>/frames/`, and a blind player that can read the filesystem could open them. Suggest the renderer output go outside the run (a cache dir keyed by run id and tick, or the bundle only), or that the core refuse to run it while a blind run is live and document that frames are operator-only. Until then, only render after the run has finished.
- The renderer re-plays from tick 0 on every call, so `--every N` with many calls pays boot each time; the core should pass all wanted ticks in one invocation (it already does) and cache by (run, tick) since output is byte-deterministic.
- The core could verify a renderer's frames by hashing: since PNGs are byte-identical per (run, tick, commit), a `frames.sha` in the bundle manifest would make evidence tamper-evident.
- Exit status alone says failure; a `--log` line per tick would help diagnose a tick past the end of the run (the renderer rejects it with a message).

## 8. Recording human play

### What was built

| file | what |
|---|---|
| `gruesight/adapter.c` | `--live` mode (`live_main`): window, keyboard, 12 Hz pacer, pause, raw log. Shares `start_run()` (boot + tick 0) and `do_tick()` with the protocol path |
| `gruesight/run.sh` | passes `"$@"` to the adapter and sets `GS_BUILD=<source hash>` (recorded as `adapter_build`) |
| `gruesight/record.py` | live session -> raw log -> `gruesight session` -> `replay` -> compare live hashes; writes `human.json`, `live.jsonl`, `feedback.jsonl` into the run |
| `gruesight/test_record.py` | scripted fake human, no window |

**Command** (from the game root, tree committed; add `--allow-dirty` otherwise):

    python3 gruesight/record.py --start 2 --tag "first try"

`--seed S` is optional (default: a random 32-bit seed, shown in the run id). Keys: arrows move, either Shift is shift, **Esc** pauses and resumes, **Q** or closing the window ends the session. The window opens at 3x and **starts paused** (title says PAUSED, the picture is dimmed): press Esc when ready. Losing window focus pauses too; Esc resumes. The terminal prints `live: level 2, seed S. ...` at start, `live: paused at tick N ...` at each Esc pause, `live: ended at tick N`, then the four end-of-session questions, then:

    run /.../runs/<id>
    ticks N  replay ok  feedback K
    verified M live hashes

The run lands in `runs/<id>/` (gitignored), next to every other run, and is an ordinary run: `gruesight replay`, `check`, `project`, `bundle`, the frame renderer all work on it.

Also in the run dir (none of them read by the core): `human.json` (`player: "human"`, `player_tag`, `tick_rate`, `ticks`, `adapter_build`), `live.jsonl` (the raw log: header, RLE input runs, notes, live hashes), `feedback.jsonl`.

### How it works

- Live mode runs the same code as a protocol `step {buttons, frames:1}`: `boot_game` -> `setup_level`, then per tick `moves[1] = move_bits(held)` and `do_tick(held)` (events, specials, `held_prev` edges, hash fields). The differences: `is_validate_mode` is 0 while `pop_main` runs, so the game creates its own window and renderer (set to 1 again right after, as in the protocol path), and the video driver is left alone (the test sets `dummy`). Audio is always the dummy driver.
- Display: each tick the adapter copies `onscreen_surface_` into its own texture on the game's renderer and presents. Pause dims it.
- Raw log (`--out`): header `{seed, start, settings:{}, tick_rate, player:"human", tag, adapter_build}`, then RLE runs `{"buttons":[..],"frames":n}` (flushed on change, at every hash, and at the end), `{"tick":T,"hash":H}` every 60 ticks and at the end, and `{"note",tick,time}` lines. The log is crash-safe up to the last hash. `record.py` merges runs, sends `hold <buttons> <n>` / `wait <n>` lines to `gruesight session . --seed S --start N --mode blind`, then `quit`; the core writes inputs, trace events, hashes and the build pin.
- Provenance choice: **sidecar `human.json`**, not hello settings. The core has no per-run settings flag (settings only come from `gruesight.toml`), and editing the toml per run would dirty the tree and break the pin. The sidecar leaves the header, and so every agent run and every old run, byte-identical. Cost: `player` is not in the header, so core tools do not see it until the core adds the field (proposal below).
- Verification: after replay, every live hash must exist in `hashes.jsonl` at the same tick and be equal (`verified N live hashes`), else `HASH MISMATCH at tick T`. A tree with uncommitted changes is refused before playing, since the live adapter would not be the pinned one.

### Determinism risks

| risk | handling |
|---|---|
| wall-clock dt | the pacer (`SDL_GetPerformanceCounter`) only decides when `do_tick` is called. Nothing reads it in game logic. If the machine falls more than 6 ticks behind, the deadline resets: no catch-up bursts |
| input polling timing | keyboard state is sampled once per tick, right before `do_tick`, and that value is what is recorded. A key pressed and released between two samples is latched into the next sample, so a quick tap is not lost. Whatever the human did between ticks is by definition not in the game |
| RNG seeding | `--seed` is stored before boot (`seed_was_init = 1`), exactly as `reset`; `record.py` picks a random seed and puts it in the run id |
| pause / menu keys | Esc is taken by the live loop; the game's own pause menu and `process_key` never run (they are skipped on the replay path). A paused loop neither simulates nor records, and `held_prev` is untouched, so the press edges after resuming are the same as in a recording made without the pause. Test: same script with and without pauses gives identical `inputs.jsonl` and hashes |
| focus loss | auto-pause, same as Esc (no notes prompt text). Resuming needs Esc |
| sound | **known gap**: live play is silent (dummy audio, replay path skips sound). Real `check_sound_playing` would feed the audio thread's wall clock into logic (death delay, level exit, level-1 crouch, feather fall). The adapter's synthesised specials apply instead, so the human sees the same timings the agent sees: instant level exit, 2-tick level-1 crouch, 225-tick feather fall. A human played silently differs from the real game there, but the run is consistent with replay |
| window / fullscreen | `start_fullscreen` from `SDLPoP.ini` is turned off; the window never feeds back into state |
| tty / paused-note reads | read only while paused; never in a tick |

### Feedback

Two kinds of text, both in `runs/<id>/feedback.jsonl`, one line each: `{"tick", "question" (null for a free note), "text", "time"}`, `time` a UTC `YYYY-MM-DDTHH:MM:SSZ`. Nothing personal is recorded (no user name, host or path).

- **Pause notes.** When you press Esc, the terminal prints `live: paused at tick N ...`. Type a line in that terminal and press Enter to save it (an empty line is nothing). The adapter reads `/dev/tty` with `select`-style non-blocking reads while paused, so the window stays alive and ignoring the prompt costs nothing; Esc resumes. Notes go to the raw log with the tick, and `record.py` copies them. Focus-loss pauses accept notes the same way.
- **End questions.** After the session `record.py` asks `QUESTIONS` (a list constant at the top of `record.py`; placeholders: hardest and where / what changed how you played / anything confusing or broken). Enter skips one. Answers get `tick` = the last tick. `--answers FILE` supplies them (one per line) for tests. With no terminal, they are skipped.
- No speech input: macOS dictation works in any text prompt.
- **Not agent memory.** These are evaluation and grounding data, never notebook entries, never in `trace.jsonl` or `inputs.jsonl`. If one is ever promoted to a notebook note it is `by: human`, which the reading rule treats as `told`, so a blind agent never sees it.
- Nothing is simulated or recorded while a prompt is open (the prompt only exists while paused). Tested: with and without pause + notes, same `inputs.jsonl`, same `hashes.jsonl`; `feedback.jsonl` has the expected ticks.

### Tests

`python3 gruesight/test_record.py`: a script (`hold N [buttons]`, `esc`, `blur`, `note TEXT`, `wait N`, `quit`) drives the live loop under the dummy video driver at `--speed 20`; one test runs at real pace (30 ticks, about 2.5 s). Each recording is replayed by the core and every live hash compared (`record.py` asserts it). Also: the same script twice gives identical inputs and hashes; adding an Esc pause with a note and a focus loss with a note changes nothing; `feedback.jsonl` holds exactly the expected lines. **Not tested:** the windowed path (real SDL window, real keyboard, `/dev/tty` note reads, focus events, the 3x resize, dimming). It compiles and the loop is shared with the tested script path; only `live_events`' SDL branch, `keys_now`, `tty_poll` and the window calls are exercised only by a person playing.

### SDLPoP's own .p1r recording (assessment from source; nothing run)

Can a `.p1r` recorded in the real `prince` with sound be replayed in the adapter? **Mostly, but not faithfully in level 1, and not with feather fall.**

- A `.p1r` holds the savestate at tick 0, option sections, start level, `saved_random_seed` and one byte per tick (`replay.c` `do_replay_move`; `doc/replay_format.txt`): x, y, shift and a 3-bit `special`. The adapter's `move_bits` makes the same byte. Directions and shift convert one to one; the seed and start level map to `reset`.
- The snag is `MOVE_EFFECT_END` (`seg003.c:510,521`, `seg005.c:322`). The recorder writes it the tick the real sound ended (level-1 crouch music, feather-fall music). The adapter synthesises it from state: crouch ends after 2 ticks, feather fall at 225. A recording with real sound has its crouch end seconds later and its feather fall usually before 225, so the adapter diverges: level 1 from its first ticks, any level with a feather potion later. Other sound gates (death delay, level exit) do not consume `moves[]`, so they do not matter.
- Second risk: the recording starts from a savestate (HP, timers, options such as `g_deprecation_number`, fixes) that the adapter does not load; for a plain new game on the same start level these match, not guaranteed for a modded `SDLPoP.ini`.
- **Option B**: the human plays real `prince` with sound and records `.p1r`; a converter reads the file, and the adapter replays honouring the recorded specials. Cost: a `.p1r` parser (about 100 lines), an adapter input channel for `special` (the protocol carries buttons only, so either a hidden pseudo-button, which appears in `hello.buttons` and so to agents, or a side file the adapter reads by tick, which the core's replay does not know), a check that option sections match, and acceptance that the core would replay by the adapter's own run (hash-consistent) rather than the real game's. Gain: real sound, real menu, native window, no live loop. Not built: not trivial, and A already gives replayable, verified recordings.

### Proposal for the core (additive)

- `gruesight record --game . --start 2 [--config run.toml] [--tag T]`: launches the adapter in live mode, writes the run, replays and verifies, so `record.py` stops being per-game.
- Protocol: capability `live` and an op `play_live {}` run after `reset`: real-time until the human quits, returns `{tick, inputs:[{buttons,frames}], events:[...], hashes:[{tick,hash}], notes:[{tick,text,time}]}`. The core writes the run itself (no step-replay conversion) and verifies live hashes against its own replay.
- Header: `player: "human" | "agent"` (default agent), `player_tag`, no model. Old runs unchanged.
- `feedback.jsonl` is evaluation data and, like `frames/`, sits in the run dir where a blind player with shell access could read it. The core should keep human-only files (feedback, frames, `human.json`, `live.jsonl`) out of player-facing paths, e.g. a `<run>/private/` the blind `act` cannot see.
- Core could own the end-of-session questions (config list) and the Esc prompt UI, so every game gets the same notes without adapter work.

### Portability

- **LÖVE games** (Mari0, Hawkthorne, eventually a human baseline per level): variable `dt` is the risk. Fix: run `love.update` with a fixed dt from an accumulator (one logic tick per `1/rate` of wall time), sample the keyboard once per tick, record the tick's buttons, hash at the usual interval. The raw log -> `session` conversion and `record.py` are unchanged; only the live loop is per game.
- **NXEngine (C++)**: like SDLPoP: own the main loop, call the game's tick, pace on wall clock, sample keys once per tick.
