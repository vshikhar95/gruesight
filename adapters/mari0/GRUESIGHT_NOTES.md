# gruesight adapter for Mari0 AE: notes

Reuse test of gruesight's Lua SDK (`sdk/lua` in the gruesight repo) on a second LÖVE game. The adapter lives in
`tools/gruesight/` (`adapter.lua`, `shims.lua`), the config in `gruesight.toml`. The game's own files are untouched.
Run it with `gruesight lint . / new . / act / replay / check / project`. Runs go to `runs/` (excluded from git by the fetch).
`gruesight adapter fetch mari0` assembles the game: upstream at the pinned commit, these files, and the SDK copied from
gruesight's `sdk/lua/gruesight/` to `tools/gruesight/sdk/gruesight/`. Run ids, commit hashes and outputs quoted below are from
the earlier standalone build; those runs are not shipped.

## 1. Separability assessment

| area | verdict |
|---|---|
| update/draw coupling | **Surprise: tight.** The camera globals `xscroll`/`yscroll` are *set by `game_draw`* from `splitxscroll[split]` (and floored), and `game_update` reads them (enemy spawning, scroll limits, Mario's screen clamp). Skipping `love.draw` changes the simulation. The adapter calls `love.draw()` after every `love.update`, as `love.run` would. |
| input path | Clean. `love.keypressed/keyreleased` plus `love.keyboard.isDown` (wrapped by `main.lua`, falls through to the stub's `Stub.held`). Portals are `love.mousepressed` plus the mouse position read through `love.mouse.getX/getY`, which `main.lua` captures into locals at load, so the fake mouse had to exist *before* `dofile`. |
| randomness | `math.random` everywhere (seeded once in `reset`), `love.math.random` is not used by the game. `love.draw` also consumes `math.random`, which matters for observation purity (see below). RNG state is not readable from LuaJIT, so it is **not in the state hash**. |
| timers | Clean. The game integrates `dt`; `love.update(1/60)` is exact because `main.lua` clamps with `min(0.01666667, dt)`. `love.timer.getTime` is only used by shaders/netplay. `os.time()` only seeds the RNG and the daily challenge (unused). |
| physics | Own tile/AABB engine (`physics.lua`), no `love.physics`. Deterministic once `pairs()` order is fixed. |
| level loading | Text files via `love.filesystem.read`, parsed in `loadmap`. Fine on the stub. Tile properties (collision, breakable, coinblock, ...) are **encoded as pixel alpha in the tileset PNGs** (`quad.lua`), so a pixel-less ImageData stub breaks collision entirely. |
| audio | `Source:play()` only; nothing waits for a sound to end except `endingmusic:isPlaying()` (stub sources never finish, never started). |
| filesystem | Config/save go through `love.filesystem` to the stub's memory; defaults are used. Nothing in the repo changes during a run. |
| pairs() order | Present: physics and update loops iterate string-keyed tables (`objects`, ...). One global fix covers it. |
| menu flow | `game_load(world, true)` then `levelscreen` then `startlevel`. The adapter calls `menu_load()`, `game_load`, sets `mariolevel`, forces the level-screen timer and runs two updates. |

## 2. Adapter design and game-specific shims

`reset` runs once per process (the core sends exactly one): seed `math.randomseed` and `love.math.setRandomSeed`, `menu_load()`,
start the level (`start`), diff once for tick-0 events. `step` per tick: `Stub.set_tick`, button edges, `love.update(Stub.dt)`,
`love.draw()`, restart if the game fell back to the menu after "game over", `observe()` (event diff). `S.held` persists across steps.

Shims and why (file: what):

- `adapter.lua` `pairs` override: a global `pairs` that iterates tables with any string key in sorted order. This is the whole determinism fix (no game edit).
- `adapter.lua` glyph wrapper: the game draws text as `love.graphics.draw(fontimage, glyphquad, ...)`. After load, `love.graphics.draw` is wrapped so a glyph draw becomes a one-character `love.graphics.print`, which `Capture` records; `screen_text` regroups glyphs into words and rows.
- `adapter.lua` `hook`s on game globals: `startlevel` (scene, attempt, retry, tile snapshot), `levelscreen_load("next")` (success), `hitblock` (block_hit), `shootportal` (portal_shot), `mario.die` (death reason). `observe` diffs: death (fail), actors (enter/exit by visibility), coins, power-ups, sfx/music from `Stub.played`.
- `adapter.lua` `draw_frame`: `love.draw` consumes `math.random`, so perceive draws with a throwaway RNG (otherwise a look changes the simulation).
- `adapter.lua` aim: portal buttons click at a point 8 tiles from Mario along facing direction (up held: 45 degrees up, down: 45 down, both: straight up) and call `p:updateangle()` first.
- `adapter.lua` observation: ASCII tile grid of the visible 25x14 tiles from `map` and `tilequads` flags, pits (columns without any solid tile), enemies relative to Mario, flagpole distance. Assisted adds exact numbers.
- `adapter.lua` `state_table`: whitelist (Mario, actors by id, changed tiles vs the level-start snapshot, score/coins/lives/time, scroll, held buttons).
- `shims.lua` ImageData: a real PNG decoder (zlib via `ffi`, all 8-bit colour types) behind a lazy `ImageData` registered in `debug.getregistry()`; `getPixel/setPixel/mapPixel/getFFIPointer/clone`.
- `shims.lua` `love.math.colorFromBytes/colorToBytes` (main.lua's 0-255 colour wrappers call them), `newFont` BMFont signature, drawable `getDimensions` on sprite batches, `love.mouse` backed by `Shims.mouse`, `package.preload` for `love.system`, `utf8` (LuaJIT has none), `socket`, `socket.http`, and the registry classes `Text/SpriteBatch/ImageData` that `main.lua` wraps at load.
- `shims.lua` source patches (as files are `require`d, nothing on disk): the stub's images and quads are tables, but `game.lua` and `enemy.lua` test `type(x) == "table"` to mean "a list of quads/images". Two regex patches make those tests ignore stub objects.

## 3. Line counts (non-blank, non-comment Lua lines)

| | lines |
|---|---|
| `adapter.lua` | 460 |
| `shims.lua` | 168 |
| **adapter total** | **628** |
| (a) game-specific code | ~382 |
| (b) generic plumbing the SDK should arguably provide | ~246 |

(b) breakdown: PNG/ImageData 101, `pairs` determinism 34, stub top-ups in `shims.install` ~36 (colour bytes, newFont, mouse, drawables, preloads, registry), button-edge handling 18, glyph text capture 27 (wrapper 10 plus regrouping 17), boot (path, print redirect) 12, pure-RNG draw 8, generic half of the step loop 10. Everything else is Mari0 (hooks, actors, grid view, state whitelist, levels, source patches).

SDK lines used: all six modules (`init` 8, `run` 79, `json` 174, `canonical` 100, `love/stub` 239, `love/capture` 117; 717 code lines). `json` and `canonical` are used implicitly through `run`/`state_table`. The adapter changes nothing in the SDK; the fetch copies it in as is.

For comparison, Hawkthorne's adapter was ~822 lines, about half generic. Here 628 lines, 39% generic, but 101 of the generic lines are a single item (PNG decoding), which the SDK could absorb as one module. The JSON/hash/stdio plumbing that the old adapters hand-rolled is zero lines here.

## 4. SDK bugs and gaps (workarounds), and suggested changes

All in `sdk/lua/gruesight/` of the gruesight repo, which the adapter does not modify. Line numbers are from the files as read at the time.

1. **`love/stub.lua` `newFont` (graphics table, `newFont = function(a, b) return new_font(type(a) == "number" and a or b)`)**: the BMFont signature `newFont("x.fnt", "image.png")` makes `size` a path string, so later `getWidth`/`getHeight` arithmetic fails. Workaround: `shims.lua` wraps `newFont` to pass size 8. Fix: accept a string first argument and ignore the rest.
2. **`love/stub.lua` ImageData is pixel-less** (`love.image.newImageData` returns an Image-like object; `getPixel`, `setPixel`, `mapPixel`, `getFFIPointer` are no-ops). Games that store data in image pixels (Mari0: tile properties) silently get nothing. Workaround: `shims.lua` PNG decoder. Fix: SDK should ship a real ImageData (zlib via `ffi`, or a small pure-Lua inflate) and register it on `debug.getregistry()`.
3. **`love/stub.lua` has no `love.math.colorFromBytes/colorToBytes`, `getBackgroundColor`, and no `debug.getregistry().Text/SpriteBatch/ImageData`.** LÖVE 11 games that wrap them for 0-255 colours (Mari0's first 150 lines) error at `dofile`. Fix: add colour helpers and empty registry classes.
4. **`love/stub.lua` `love.mouse` is constant (0, 0, up)** and games capture the functions at load (`local lmx = love.mouse.getX`). Needed: `Stub.mouse = { x, y, down }` read by the stub's functions, like `Stub.held`. Workaround: replace them before `dofile` in `shims.lua`.
5. **Stub images, quads, fonts are tables, not userdata**, so `type(x) == "table"` checks in games misfire (Mari0 `game.lua`, `enemy.lua`). Workaround: regex source patches at `require` time. A proxy-userdata design would fix games but would break `capture.lua`, which tests `type(drawable) == "table"` (line ~92-93); the two need to change together. At least document it in the README.
6. **`love/capture.lua` line ~97 (`iw * sx`) errors** when `drawable:getDimensions()` returns nothing, which is what stub sprite batches, particle systems and `newText` objects do (fallback no-op). Workaround: give those objects `getDimensions = 0, 0` in `shims.lua`. Fix: default `iw, ih = 0, 0` when nil.
7. **`love/capture.lua` cannot see bitmap-glyph text** (`draw(fontimage, quad, ...)`): draw items keep only `image` (path) and `quad = true`, not the quad or image objects, so a game cannot map a glyph back to a character. Workaround: wrap `love.graphics.draw` outside Capture to turn glyphs into prints (needs the game's own glyph table). Suggested: keep `quad` and `drawable` references on draw items, and ship a `Capture.words(frame)` that groups adjacent one-character texts into rows and words (I wrote ~17 lines for it).
8. **`Capture.draw` is not pure for games whose `love.draw` has side effects**: it consumes `math.random`, and in Mari0 it mutates the camera globals. Suggested: `Capture.draw{ rng = "freeze" }` that swaps `math.random`/`love.math.random` during the call, and a README note: "if your update reads state that your draw writes, call `love.draw()` every tick in `step`".
9. **`gruesight lint`'s "observation pure" check missed it.** The camera impurity (perceive changed `xscroll`, which changes later ticks) only showed as an `act` replay mismatch because `act` ends with a perceive and replay has none. Suggested lint step: run process A with `perceive` before every step and process B without, and compare hashes tick by tick at the end of the session.
10. **`run.lua`**: `print` is redirected only after `run` starts, but a LÖVE game prints while loading, and `hello` needs values (screen size) that come from the loaded game. Workaround: override `print` before `dofile`. Suggested: export `gruesight.redirect_print()`.
11. **No SDK helper for deterministic `pairs`.** PROTOCOL.md says "iterate sorted keys" but a LÖVE game iterates inside its own code. A 30-line `gruesight.det.install_pairs()` (sorted for tables with a string key, `next` otherwise) fixed Mari0 completely and could be shared; it is the single most valuable generic piece (Hawkthorne needed three game-specific fixes for the same cause).
12. **`package.preload` stand-ins** for `love.system`, `utf8` (LuaJIT lacks it; LÖVE ships one), `socket` would belong in `Stub.install`.
13. **Core, `entrances` check** matches an `actor_enter` to a sprite *by actor name*, so two goombas on screen give a wrong "claims to enter from the right edge but appears at ..." finding. Workaround: unique actor names (`goomba#3`) in events and entity names. Suggested: match on `data.id` against `entity.id`.
14. **Core, README/PROTOCOL**: the standard `actor_enter.from` phrase list ("left edge", "door") has no value for "spawned in view" or "level start"; I used `level start` and `spawn point` (accepted as "the adapter's explanation").
15. Hawkthorne-style `Stub.saves` worked as is. `getDirectoryItems` shells out to `ls`, so a snapshot cache dir with odd characters could bite; not seen here.

## 5. Proof outputs

Commands (in the game folder, tree committed first):

```
gruesight lint .
gruesight new . --seed 3                              # prints run dir and the first perception
gruesight act <run> step 70 right run                 # ... 17 act calls, see below
gruesight replay <run>
gruesight check <run>
gruesight project <run> screenplay    /    gruesight project <run> gameplay
```

Lint:

```
✓ hello: every field valid        ✓ reset: tick 0, valid opening events
✓ state_hash / state_dump         ✓ step: tick = previous + frames
✓ step: events in range, declared kinds, standard data
✓ perceive: valid in every declared mode   ✓ layout: valid   ✓ observation is pure   ✓ quit
✓ deterministic and split-invariant: two processes, same hashes at every tick
12 checks, 0 failed
```

Replay and check (1490-tick run: walks, jumps, two deaths and the respawn between them):

```
ok: replayed 1490 ticks, verified 41 hashes and every tick's events
teleport pass, story_active pass, entrances pass, overlap pass, contrast pass, proportions pass, objective_target pass,
banner pass, dead_walk pass, stuck pass, claims pass, coverage pass, hud_words pass, hud_panels pass, provenance pass
```

A longer run (5000 ticks, `step 5000 right run`, five deaths including one "game over" restart) also replays:
`ok: replayed 5000 ticks, verified 85 hashes and every tick's events`. All 32 starts (1-1..8-4) load, step 360 ticks and perceive without error.

Screenplay excerpt (`gruesight project <run> screenplay`):

```
## 1. WORLD 1-1
`0:00.0` · Present: Mario, goomba#1.
♪ _overworld starts._
**GOOMBA#1** enters from the level start.
The player takes on **1-1**.
The player holds RIGHT+RUN for 1.2 s, holds RIGHT+RUN+JUMP for 0.1 s, ...
**GOOMBA#1** exits to the left edge.
**GOOMBA#2** enters from the right edge.
The player holds RIGHT+RUN for 4.0 s, waits 6.7 s, then holds RIGHT+RUN+JUMP for 2.0 s.
**GOOMBA#3** enters from the right edge.
The player fails at **1-1**: enemy.
...
RETRY: enemy.
## 2. WORLD 1-1
```

Gameplay: `Challenges: 1 seen, 0 cleared; 1 attempts, 1 fails, 1 retries`, with `attempt` / `FAIL: enemy` / `retry: enemy` in the log.

Sample blind perceive (tick 1490 of that run, shortened):

```
MARIO    WORLD    TIME
000000    *00    1-1    397
Mario: small, on the ground, facing right.
View: 25 columns x 14 rows, 1 character per tile, @ is Mario (column 13, row 13).
.........................
......................?..
................?...B?B?B
............@......g.....
#########################
Legend: # solid (ground, stone, pipe), B brick, ? question block, u used block, o coin, = platform, : pit (no floor), ~ water, g goomba
Nearby: goomba 7 right, same height, moving left
Flagpole: 186 right
```

(The full grid has 14 rows; empty rows are trimmed here.) Assisted mode appends tick, state, lives, exact time, Mario's tile position and speed.

Verified outside `gruesight act` (throwaway Lua harness, not committed): success event at the flagpole/castle path (`levelscreen_load("next")`) by teleporting Mario next to the pole and jumping; pit rendering by teleporting to x=60.

## 6. Wall-clock time

Started Sun Nov 22 02:33:09 IST 2026, notes written ~02:55 IST: about 22 minutes (includes reading the SDK and game, ~15 probe runs, 8 commits).

## Not covered / unverified

- RNG state is not hashed (LuaJIT cannot read it); a divergence that has no visible effect would not be caught.
- Only the `portal` player type with the default (mouse) aim is wired. Gel cannon, Minecraft mode, multiplayer, the editor and netplay are out of scope.
- Pipes into sublevels and the vine/animation level transitions emit `scene` but were only smoke-tested (the 32-start run does not enter pipes).
- The aim hint (angles) is approximate: with `down` held Mario ducks and the portal source moves, so a nominal -45 degrees shot reported -108 (bearing: 0 up, -90 right, 90 left).
- `check` ran with `layout` limited to sprites (no tile scenery, no HUD labels), so contrast/overlap/banner checks pass vacuously.
- The adapter loads the SDK from `tools/gruesight/sdk/` (present only in a fetched game) and uses `ffi.load("z")` (macOS and Linux libz; not Windows).

## 7. Blind play: Haiku on 1-1

Run `runs/20261121T212543Z-s5` (seed 5). Haiku had only the commands, the button list and the printed hints. It read no source and had no advisor. It used 63 `act` steps.

- **Result:** it reached `Flagpole: 44 right`, starting from 195, so it covered about 150 of 1-1's ~195 tiles (~78%). It cleared goombas (by stomping), the pipes and 1-2 wide pits. Then it died three times, all in pits on the later stretch, got the game over and quit. It never touched the flag.
- **Replay** of its run: `ok: replayed 3398 ticks, verified 119 hashes and every tick's events`.
- **Gameplay projection:** 1 attempt, 3 fails (all `pit`), 2 retries, 0 cleared.

What Haiku found confusing (adapter fixes, ranked):

1. **Respawn delay isn't stated.** The fail-to-retry gap is ~458 ticks (7.6 s) of death animation plus the level screen. Short `step`/`look` calls after "Mario is dead" seemed to do nothing. Add a hint ("after a death, `step 480` to respawn"). A core-level `wait until <event kind>` command would fix this for every game.
2. **The `Pits:` line and the grid's `:` columns sometimes disagree**, e.g. "1 right, 1 wide" while Mario was already over the gap. Give pits as grid column ranges, consistent with the grid.
3. **No contact or blocking cues.** Add "blocked right by a block at column N" and what Mario will land on.
4. **The game-over hint misleads.** "Dying 3 times restarts the level" reads as an automatic restart, but the player sees GAME OVER. The view shows no lives count; it only appears in assisted mode.
5. **Enemy height relative to a jump arc** ("same height") is too coarse to plan a jump over a goomba.

Haiku also said "respawn restarts the level but not identically". That is the game: you respawn with the enemies' state and the timer moved on. It is not a determinism problem, and replay verifies.

## 8. Verdict: how thin is a LÖVE adapter on the SDK?

| | Hawkthorne (pre-SDK) | Mari0 (SDK) |
|---|---|---|
| adapter code lines | ~822 | 628 |
| hand-rolled JSON / hash / stdio loop | ~400 (about half) | **0** |
| generic plumbing still hand-written | (in the half above) | ~246 |
| game-specific | ~420 | ~382 |
| time to a lint-clean, replaying adapter | ~27 min | ~22 min |
| cross-process nondeterminism bugs | 2 (found late, one by Haiku) | 0 surviving (one global sorted `pairs` shim, plus a draw→update camera coupling caught by replay) |
| blind Haiku | run 1 stuck in the first room | ~78% of 1-1, 3 pit deaths |

- **The SDK did its job for the protocol.** No JSON, hash or stdio code was written, `lint` passed 12/12, and replays verified first time on every recorded run. Hashes and dumps come free from `state_table`.
- **The headless LÖVE stub is the gap.** About 246 lines were generic but not in the SDK: a PNG/ImageData decoder (101), `pairs` determinism (34), stub top-ups (36), glyph text (27), button edges (18), and boot, RNG and step-loop helpers (30). Fold §4 items 1-7, 10-12 into the SDK and the next LÖVE adapter is about **380 lines, all game-specific**. Those lines are mostly the blind view (ASCII grid, nearby enemies, pits), the event hooks and the state whitelist, and they should stay per game.
- So a LÖVE adapter is now "write the perception and the events", provided the game doesn't lean on stub-missing LÖVE features (pixel data, bitmap fonts, mouse). Mari0 leaned on all three.

Total wall clock for the whole reuse test, including the Haiku play and this report: ~30 min (02:30–03:00 IST).

## 9. Constants for the standard view

These are for `view-platformer-1.md` (W1). They apply to small Mario, the default `smb` character, on 1-1 flat ground, at adapter commit 4a171b1.

**Units.** World units are tiles, positions and `speedx` are in tiles/s, and `y` grows downward.

**How I measured.** Six `gruesight session --mode assisted` runs (seed 1, start 1-1, release binary at v1-freeze). Each run stepped 1 frame at a time:
1. a run-up holding `right` (90 ticks) or `right run` (40 ticks);
2. `jump` held for 1, 4 or 150 frames;
3. readings of `[assisted] mario tile x/y/speed` every tick until Mario landed.

In every run the horizontal speed stayed at top speed in the air (no wall contact) and there was no head bump. The landing `y` equals the takeoff `y`.

| constant | value | source |
|---|---|---|
| tick rate | 60 ticks/s | adapter `TICK_RATE`; the game clamps `dt` to 1/60 (`main.lua:1174`) |
| tile size | 16 px in world (1x), 32 px on screen (scale 2) | adapter `TILE`, `SCALE` |
| walk speed | 6.4 tiles/s | `variables.lua:22` `maxwalkspeed`; measured 6.40 over 20 ticks (runs …064242Z-s1, …064244Z-s1) |
| run speed | 9.0 tiles/s | `variables.lua:23` `maxrunspeed`; measured 8.7 tiles in 58 airborne ticks = 9.0 (…064246Z-s1) |
| time to top speed | walk ~0.8 s, run ~0.56 s | `walkacceleration` 8, `runacceleration` 16 (`variables.lua:15-16`) |
| jump height, walk: 1-frame tap / 4-frame / held | 1.92 / 2.42 / 4.87 tiles | …064242Z-s1 / …064243Z-s1 / …064244Z-s1 |
| jump height, run: 1-frame tap / 4-frame / held | 2.04 / 2.56 / 5.19 tiles | …064244Z-s1-2 / …064245Z-s1 / …064246Z-s1 |
| jump length, walk: tap / 4-frame / held | 2.88 / 3.20 / 5.97 tiles (27 / 30 / 56 ticks airborne) | same runs |
| jump length, run: tap / 4-frame / held | 4.20 / 4.65 / 8.70 tiles (28 / 31 / 58 ticks airborne) | same runs |

**Why these numbers** (all in `mario.lua`):
- Takeoff speed is `jumpforce + |speedx| / maxrunspeed * jumpforceadd`, i.e. 16 + 1.9 at full run (`mario.lua:3755-3759`; `variables.lua:112-113`).
- While jump is held and Mario is rising, gravity is `yaccelerationjumping` = 30. Otherwise it is `yacceleration` = 80 (`mario.lua:2363-2380`; `variables.lua:103-104`).
- So the held height is about v²/60: 5.02 tiles at walk and 5.34 at run analytically, against 4.87 and 5.19 measured. The gap comes from integrating once per 1/60 s tick.
- A tap's height is set mostly by the 80 gravity after release.

**Caveats.**
- These are for small Mario on the ground.
- Water (`uw*`), ice, portal physics (`portalphysicsjumpforce` = 10), other characters and the other power-up sizes differ.
- Any character JSON can override them through `characters.lua:56-102`.

Script: a throwaway Python driver of `gruesight session`, kept in scratch and not committed. The six runs (not shipped) have ids `20261125T0642{42,43,44}Z-s1`, `20261125T064244Z-s1-2` and `20261125T0642{45,46}Z-s1`.

## 10. Flight events (experimental, facts-channels-0 §11.3)

Kinds `takeoff`, `apex`, `land` are declared as game kinds with no `standard` mapping. Detection (`detect()` in `adapter.lua`) runs every game tick inside `step` (and once in `reset`) from Mario's state; its state `F` is in `state_table`.

- **Supported** = not `falling` and not `jumping`, or standing on a spring. **Position** = centre of Mario, integer tenths of a tile, y down. Apex ties are decided on the unrounded float y.
- **Fields.** `takeoff`: `flight`, `x`, `y`, `cause`. `apex`: `flight`, `x`, `y`, `at_tick`. `land`: `flight`, `x`, `y`. Flight ids count from 1 per `reset`. `takeoff.x/y` is the last grounded position (the previous tick), so rise matches the §9 ground-to-apex numbers. The event is still stamped on the first unsupported tick.
- **Cause.** Leaving the ground: `jump` if the game set `jumping`, `fall` if only `falling` (walk-off), else `other`.
- **Stomps and springs.** A stomp bounce (hooks on `mario.stompenemy` / `stompbounce`, only if `speedy < 0` afterwards) while airborne closes the current flight with no `land` and opens a NEW flight at the current position. A spring launch (`leavespring` / `leavespringgreen`) is a takeoff from the spring. Cause for both: `jump` if the jump button is held at that tick, else `other`.
- **Not flights.** No player, not in `game` state, dead, any `animation` (pipes, flag, vine start, death, grow), `vine`, `water`, `fence`. An open flight is dropped silently (no `land`, no pending apex) and the detector re-arms: the next tick is a "first tick" (airborne = `takeoff other`). A level start does the same.
- **Apex** is emitted only if the flight rose above its takeoff height; stamped at the first strictly worse tick, or the land / re-launch tick.
- **Order** within a tick: land, takeoff, apex (then flight id).

Samples (seed 1, start 1-1, assisted; both replay `ok`). Rise and length in tenths, §9 in brackets:

| run | takeoff | apex | land | rise / length |
|---|---|---|---|---|
| `20261125T075856Z-s1` (`step 40 right run`, `step 150 right run jump`: jump held from tick 41, never released in the window) | t41 `{"cause":"jump","flight":1,"x":64,"y":126}` | t76 `{"at_tick":75,"flight":1,"x":116,"y":74}` | t98 `{"flight":1,"x":151,"y":126}` | 52 [~52] / 87 [~87] |
| `20261125T075857Z-s1` (`step 90 right`, `step 1 right jump`, `step 100 right`: 1-frame tap at walk) | t91 `{"cause":"jump","flight":1,"x":100,"y":126}` | t104 `{"at_tick":103,"flight":1,"x":114,"y":107}` | t117 `{"flight":1,"x":129,"y":126}` | 19 [~19] / 29 [~29] |

Airborne ticks: takeoff to land is 57 and 26 ticks (§9 says 58 and 27: it counts from the press tick, one earlier).

Stomp on the first goomba of 1-1 (run `20261125T075847Z-s1`: `step 100 right`, `step 24 right`, `step 4 right jump`, `step 60 right`): flight 1 takeoff t125, apex t140, no land, then `takeoff {"cause":"other","flight":2,"x":167,"y":124}` at t153 (with the `stomp` sfx), apex t162, land t171.
