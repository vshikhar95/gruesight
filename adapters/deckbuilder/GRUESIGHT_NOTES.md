# Gruesight adapter: Deck Builder Tutorial (Godot 4)

Drives [`guladam/deck_builder_tutorial`](https://github.com/guladam/deck_builder_tutorial) (MIT, Godot 4) through the `gruesight/1` stdio JSON-lines protocol without editing or copying any upstream game code.

## 1. Separability assessment

Upstream commit: `91b408bc660e9b7389892dd4242a4d76e5bc9e77` (MIT). Assets ship in the repository (`art/`, `characters/`, `enemies/`, `relics/`, `scenes/`, `statuses/`). `.gitignore` ignores only `.godot/`; `gruesight/` is not ignored (`git check-ignore -v gruesight/x` is clean).

### Coupling table

| Subsystem | Coupling (evidence, file:line) | What the adapter does |
|---|---|---|
| Main loop | Godot 4 `SceneTree`; turns and transitions advance via `Tween`, `AnimationPlayer`, and `SceneTreeTimer` (`scenes/player/player_handler.gd:54`, `scenes/enemy/enemy.gd:100`, `scenes/map/map_room.gd:50`, `scenes/campfire/campfire.gd:14`, `scenes/treasure/treasure.gd:32`) | Runs `godot --headless --no-header --fixed-fps 60` via `sdk/godot/gruesight.gd` (`tick_rate = 10`). Each Gruesight tick acts on the first held button and pumps deterministic `1/60 s` Godot frames until gameplay animations/tweens settle (2 consecutive quiet frames, capped at 1200 frames). |
| Input | Mouse/UI controls (`MapRoom._on_input_event`, `CardUI.play`, `BattleUI.end_turn_button`, `RewardButton.pressed`, `CardRewards.take_button`/`skip_card_reward`, `Campfire.rest_button`, `Treasure._on_treasure_chest_gui_input`, `ShopCard`/`ShopRelic` `buy_button`, `EventRoomButton`, `BattleOverPanel.continue_button`) | One semantic button per choice (`card1..card10`, `enemy1..enemy5`, `path1..path7`, `pick1..pick6`, `end_turn`, `rest`, `continue`, `cancel`, `leave`), matching `adapters/slaytheweb`. Drives the live scene nodes' own methods and button `pressed` signals. |
| Time | Fixed-rate Godot loop; enemy block actions use `get_tree().create_timer(0.6, false)` (`enemies/*/*_block_action.gd`), `Shop` runs a cosmetic `blink_timer` (`scenes/shop/shop.gd:45`) | `--fixed-fps 60` disables wall-clock synchronization; all timers, tweens and animations step on fixed `dt = 1/60 s`. |
| Randomness | Two generators: (1) autoload `RNG.instance: RandomNumberGenerator` (`global/rng.gd:10`, calls `randomize()` in `_ready()`) used by deck shuffles, enemy action picker, battle rewards, shop cards/relics/prices, treasure, gamble event; (2) Godot's global RNG (`randf`, `randi_range`, `randf_range`, `pick_random`) used by `MapGenerator` (`scenes/map/map_generator.gd:54-237`), `BattleStatsPool` (`custom_resources/battle_stats_pool.gd:26`), `EventRoomPool` (`custom_resources/event_room_pool.gd:8`), `MapRoom` (`scenes/map/map_room.gd:37`), `Shop` (`scenes/shop/shop.gd:45`), `Shaker` (`global/shaker.gd:13`) | Seeds both `seed(req.seed)` and `RNG.instance.seed = req.seed` in `reset_game` after autoload `_ready()` runs, before instantiating `res://scenes/run/run.tscn`. `RNG.instance.seed` and `RNG.instance.state` are included in `state_dump` (as strings to preserve 64-bit precision). |
| Physics / collision | 2D `Area2D` layers for mouse drag/drop targeting (`project.godot` layers 1–4) | Bypassed cleanly because `CardUI.play()` accepts `card_ui.targets` directly and runs `Card.play(targets, char_stats, player_modifiers)`. |
| Level or scene loading | `res://scenes/run/run.tscn` (`scenes/run/run.gd:36`) instantiates `Map` and swaps `Battle`, `BattleReward`, `Campfire`, `Treasure`, `Shop`, `EventRoom`, `WinScreen` under `CurrentView`; autoloads (`Events`, `Shaker`, `MusicPlayer`, `SFXPlayer`, `RNG`) register in `project.godot` | `gruesight/gruesight.gd` boots with `--script` without referencing game classes at parse time, then dynamically loads `GRUESIGHT_ADAPTER=res://gruesight/adapter.gd` inside `_initialize()` once autoloads are registered. Instantiates `Run` with a fresh `RunStartup` (`NEW_RUN`, `Warrior`). |
| Rendering | `--headless` uses the dummy renderer; game logic does not read pixels or draw state | Headless simulation runs with `--headless`. Native PNG frames (`[renderer] frames = ["sh", "gruesight/render.sh"]`) run a separate non-headless OpenGL3 pass (`gruesight/render.gd`) that replays `inputs.jsonl`, verifies every hash in `hashes.jsonl`, and writes `root.get_texture().get_image().save_png(...)`. |
| Audio | `MusicPlayer` / `SFXPlayer` autoloads (`global/sound_player.gd`); nothing awaits `finished` | `--audio-driver Dummy` in both headless and render passes. |
| Saves / config / generated files | `SaveGame.save_data()` writes `user://savegame.tres` (`custom_resources/save_game.gd:4,19`); `.godot/` import + global class cache is gitignored | `sdk/godot/run.sh` isolates `HOME`/`XDG_DATA_HOME`/`XDG_CONFIG_HOME` in a fresh temp dir per process (cleaned up on exit). `gruesight/prepare.sh` runs `godot --headless --import` inside a temp copy and moves only `.godot/` back so Godot 4.4+ never modifies tracked `*.import` files or creates untracked `*.uid` sidecars. |
| Libraries | Pure GDScript; no third-party libraries | None. |

### Go / no-go

**Go.** Every room type (`Map`, `Battle`, `BattleOverPanel`, `BattleReward`, `CardRewards`, `Campfire`, `Treasure`, `Shop`, `EventRoom`, `WinScreen`) runs deterministically under `--headless --fixed-fps 60` with zero edits to upstream files, passes `lint`, `lint --stress`, `lint --probes`, and cross-process replay, and renders native Godot 4 frames through `gruesight/render.sh`.

| Unsupported part | Reason | What would unblock it |
|---|---|---|
| Wizard and Assassin starts | `characters/wizard/wizard.tres` and `characters/assassin/assassin.tres` have no starting decks or card pools in upstream (`characters/` contains cards only for `warrior`) | Upstream character decks and card definitions, then adding starts to `hello.starts` |
| Second `reset` in the same process | Autoload singletons (`Events`, `Shaker`, `MusicPlayer`) persist across scenes; core sends one `reset` per process | Refused cleanly with `bad_request` (`allow_second_reset() -> false`) |
| `layout` and `entities` | Not implemented (turn-based UI game without sprite/hitbox layout geometry) | Exporting screen-space `Control`/`Node2D` rects from the active view |

## 2. Adapter design

- **Files:** `gruesight.toml`, `move-checks.json`, `GRUESIGHT_NOTES.md`, `gruesight/gruesight.gd` (vendored from `sdk/godot/gruesight.gd`), `gruesight/run.sh` (vendored from `sdk/godot/run.sh`), `gruesight/launch.sh`, `gruesight/prepare.sh`, `gruesight/adapter.gd`, `gruesight/render.gd`, `gruesight/render.sh`.
- **`hello`:** `protocol = "gruesight/1"`, `tick_rate = 10`, `screen = {w: 256, h: 144}`, `starts = ["warrior"]`, `capabilities = ["blind", "assisted", "state_dump"]`, 33 semantic buttons (`card1..10`, `enemy1..5`, `path1..7`, `pick1..6`, `end_turn`, `rest`, `continue`, `cancel`, `leave`), events `floor` (`standard: scene`), `combat_won`, `death` (`standard: fail`), `won` (`standard: success`).
- **`reset`:** Seeds global RNG (`seed(seed_val)`) and `RNG.instance.seed = seed_val`, instantiates `Run` with `Warrior`, connects `Events.map_exited` and `Events.battle_over_screen_requested`, settles 2 quiet frames, emits opening tick-0 `floor` event.
- **`step`:** Fires once per tick on `held[0]` (canonical sorted order) so consecutive `hold pick1 1` / `hold card1 1` commands work without a release tick between them. Pumps `1/60 s` Godot frames until `is_settled()` observes 2 consecutive quiet frames (`get_processed_tweens().is_empty()`, no active `MapRoom` `"select"` / `Campfire` `"fade_out"` / `Treasure` `"open"` animations, and during active battle `not end_turn_button.disabled` and `acting_enemies.is_empty()`).
- **`perceive`:** Blind mode reports floor, HP, gold, relics, active room view (available paths + upcoming 5 map floors with deduplicated edges; battle block/mana/piles/enemies with species name from AI scene path, HP, block, statuses, intent icon + value, hand with cost/target/cleaned tooltip; victory/game-over banners; reward buttons and card choices; campfire heal; treasure chest; shop items with prices and affordability; event buttons; sorted deck). All lines carry `game` or `derived` provenance (`0%` authored share). Assisted mode appends `phase`, `floor`, and `RNG.instance.state`.
- **`state_hash` / `state_dump`:** Canonical sorted `path=value` lines (full-precision floats, unambiguous bracketed non-identifier keys) + SHA-256 over `tick`, `held`, `phase`, `floor`, `hp`, `max_hp`, `block`, `mana`, `gold`, `deck`, `relics`, `selected_card`, `rng_seed`, `rng_state`, full map graph (including each room's assigned `battle_stats` and `event_scene` resource paths), and active room state (hand, piles, enemies, intents, statuses, rewards, shop, treasure, event).
- **Frame renderer (`gruesight/render.sh` + `gruesight/render.gd`):** Runs Godot 4 with `--audio-driver Dummy --fixed-fps 60 --rendering-driver opengl3` (wrapped in `xvfb-run -a` on headless Linux when available), strictly parses `inputs.jsonl` and `hashes.jsonl` (requiring tick-0 and failing if any recorded hash tick is unreached or mismatches), replays through `adapter.gd`, and captures `<run>/frames/<tick>.png` (and optional `sheet.png`) synchronously via `RenderingServer.force_draw(false)` without advancing extra gameplay frames.

## 3. Line counts

- **Generic SDK (`sdk/godot/`):** `gruesight.gd` (500 lines), `run.sh` (43 lines) = **543 lines**.
- **Game-specific (`adapters/deckbuilder/gruesight/`):** `adapter.gd` (804 lines), `render.gd` (273 lines), `render.sh` (51 lines), `prepare.sh` (29 lines), `launch.sh` (9 lines) = **1,166 lines**.

## 4. Problems hit and how fixed

1. **Autoload parse order under `--script`:** Running `--script res://gruesight/adapter.gd` directly failed to compile upstream scripts (`Identifier not found: Events`) because Godot compiles the `--script` and its statically referenced `class_name`s *before* registering `[autoload]` singletons. **Fix:** Added dynamic delegation (`GRUESIGHT_ADAPTER`) to `sdk/godot/gruesight.gd` so `--script res://gruesight/gruesight.gd` parses with zero game-class references and loads `adapter.gd` inside `_initialize()` once autoloads exist.
2. **Godot 4.8 `--import` dirtying Godot 4.3 trees:** Running `godot --import` directly inside the checkout rewrote 180+ tracked `*.import` files and created 126 untracked `*.uid` sidecars, causing `gruesight new` to refuse the dirty tree. **Fix:** `prepare.sh` runs `godot --import` in a temp copy and moves only the gitignored `.godot/` directory back.
3. **Renderer tick-0 hash mismatch:** `render.gd` initially called `reset_game()` inside `_initialize()`, before `RNG._ready()` ran `instance.randomize()`. **Fix:** Deferred `reset_game()` to the first `_process()` frame, matching `gruesight.gd`'s exact lifecycle.
4. **Freed `Player` on death:** When the player dies (`scenes/player/player.gd:53`), `player.queue_free()` frees `battle.player`, causing a script error in `snapshot()` during `lint --stress`. **Fix:** Guarded `battle.player` reads with `is_instance_valid(battle.player)`.
5. **Consecutive identical presses:** Rising-edge button detection caused consecutive `hold pick1 1` presses on the reward screen (gold, then Add New Card) to ignore the second press. **Fix:** Fire once per tick on `held[0]`, matching `adapters/slaytheweb`, while staying split-invariant.
6. **Generic enemy names:** Duplicated `EnemyStats` resources lose `resource_path`, so enemies showed as `Enemy` / `Enemy2`. **Fix:** Derive species display names from `enemy.stats.ai.resource_path` (`Bat`, `Crab`, `Toxic Ghost`).

## 5. Proof

Recorded on macOS (Apple silicon) with Godot `4.8.stable.official.6b1d9928d`:

- **Commits (from `head -n1 runs/20270101T144623Z-s101/trace.jsonl`):**
  - `build.commit`: `01140b93a396a29f6463936a8f23c0d594b2b402` (`build.tree`: `a70bbb12661b1685062cae1ea183a5bae615c156`)
  - `core.version`: `0.1.0` (`core.sha`: `48851b15b2dd192cb69810235e1b58752cdf6416-dirty`, pre-commit dev build during bring-up)
  - Vendored SDK: `sdk/godot/{gruesight.gd,run.sh}` from this same PR (`feat/godot-sdk-and-example`).
- **`gruesight lint`:** `move checks: 3 of 3 match`, `12 checks, 0 failed`.
- **`gruesight lint --stress`:** `stress: 3000 ticks (657 steps), 3 processes agree at every step boundary [3.6s]`, `1 check, 0 failed`.
- **`gruesight lint --probes`:** `5 checks, 0 failed` (zero-length step, 600 s largest step, all buttons held/released split-invariant, second reset refused, quit mid-step).
- **Replay (3 separate processes each, plus `--against-head`):**
  - Scripted multi-floor run (`seed=1`, 160 ticks across `map`, `battle`, `battle_won`, `reward`, `card_rewards`, `shop`, `event`, `campfire`, `treasure`): 3/3 `ok` + `replay --against-head` `ok`.
  - Blind agent run (`seed=101`, 6 ticks, `combat_won`): 3/3 `ok`.
  - Single-step 600-tick run (`seed=1`, `hold path1 1` + `wait 600`): 3/3 `ok`.
- **Purity:** Identical final hash with and without `look` after every step.
- **`gruesight check`:** `teleport`, `objective_target`, `dead_walk`, `stuck`, `claims`, `hud_words` all `pass`; layout-dependent checks (`story_active`, `entrances`, `overlap`, `contrast`, `proportions`, `banner`, `coverage`, `hud_panels`, `provenance`, `provenance_share`) `skipped (adapter lacks the layout capability)`; `authored share 0%`.
- **Frame rendering (`gruesight bundle` + `gruesight view`):** Verified all hashes in non-headless OpenGL3 mode, verified sparse (`0,4`) vs. dense (`0,1,2,3,4`) capture lists produce bit-for-bit identical PNGs via `RenderingServer.force_draw(false)`, verified fail-closed error on missing/malformed `hashes.jsonl`, and inspected native 256×144 PNGs of Map, Battle, Victory, and Rewards screens plus static HTML view.

Sample blind perception (Floor 1 battle, `seed=1`):

```text
Floor 1 of 15. Warrior: 35/35 HP, 70 gold, relics: Healing Potion.
Battle: Block 0. Mana 3/3. Draw 6, discard 0.
enemy1: Bat, 8/8 HP, 0 block. Intent: attack 2x4.
enemy2: Bat, 8/8 HP, 0 block. Intent: attack 2x4.
card1: warrior_axe_attack (cost 1, single enemy): Deal 6 damage.
card2: warrior_true_strength (cost 3, auto): At the start of your turn, gain 2 Muscle.
card3: warrior_axe_attack (cost 1, single enemy): Deal 6 damage.
card4: warrior_block (cost 1, auto): Gain 5 block.
Play a card (card1..card4) or end_turn.
Deck (10): warrior_axe_attack, warrior_axe_attack, warrior_axe_attack, warrior_big_slam, warrior_block, warrior_block, warrior_block, warrior_slash, warrior_slash, warrior_true_strength.
```

## 6. Blind play

- **Model:** Gemini Flash (`flash` subagent, text-only blind mode, no file/source access).
- **Goal sentence:** `Win the first battle.`
- **Score event:** `combat_won`
- **Command limit:** `40` commands.
- **Seed sets (reserved before first run):** Bring-up: `101`; Held-out: `901`, `902`, `903`.
- **Bring-up result (`seed=101`):** Reached `combat_won` in 6 ticks (8 CLI commands, 33/35 HP remaining, zero stalled or wasted actions). `gruesight score` returned `"reached":true`, 3/3 replays passed. No perception fixes required after bring-up.
- **Held-out results (scored only via `gruesight score <dir> --goal combat_won`, never opened):**
  - `seed=901`: `"reached":true`
  - `seed=902`: `"reached":true`
  - `seed=903`: `"reached":true`
  - **Pass: 3 of 3 reached.**

## 7. Not covered or unverified

- **Global GDScript RNG internal state:** Seeded deterministically with `seed(req.seed)` in `reset_game`, but Godot does not expose the global RNG's internal state word to GDScript, so only `RNG.instance.seed` and `RNG.instance.state` (the autoload generator) are in `state_dump`. Unblock: Godot API exposing global RNG state, or upstream routing all calls through `RNG.instance`.
- **`layout` and `entities`:** Not implemented; all 10 layout-dependent `gruesight check` checks are skipped. Unblock: emit screen-space `Control`/`Node2D` bounds from the active scene.
- **Linux CI verification of Godot 4.8:** Tested on macOS (Apple silicon); `render.sh` includes an `xvfb-run -a` fallback for headless Linux, unverified on Linux hardware yet.
- **Full 15-floor boss clear (`won`) by a blind agent:** Verified through Floors 1–9 (including all room types: monster, shop, event, campfire, treasure) in scripted runs and Floor 1 `combat_won` in 3/3 held-out blind runs; full-spire boss win was not yet run end-to-end.

## 8. Asks for the core and SDK

- `gruesight adapter fetch` could run `gruesight.toml`'s `prepare` before its initial `hello` smoke check so adapters with a one-time asset import step do not also need a fallback check in a `launch.sh` wrapper.
- A reusable frame-renderer base in `sdk/godot/` (extracting `render.gd`'s generic JSONL replay + hash check + PNG/sheet writer) would shrink future Godot game renderers to a ~15-line subclass.
