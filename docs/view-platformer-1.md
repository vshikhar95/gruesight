# Standard view for platformers: `view` `platformer/0` (experimental)

Frozen 2026-11-25: no build until Phase 0 reports.

Status: spec only, nothing built; revised 2026-11-25 after an expert-panel review, then again (owner-approved) so that facts are learned by trying rather than handed over: sections 11 and 12 (now in `docs/facts-channels-0.md`; revised again after a three-lens review), A/B additions in 9, measured constants in 8.4 (log at the end). Roadmap item W1 (the roadmap should move into this repo). The file name keeps `-1` for links; the tag is `platformer/0` until the contract survives two real games (section 6.4).

Five adapters describe a platformer screen five ways. A general or fine-tuned model should learn one format, and a new adapter should not invent its own. This spec defines one optional block, `perception.view`, and a text rendering of it. **Order of work: Phase 0 first (section 1.3), the view only if Phase 0 says direction and threat lines help.**

Prototype and data: `scripts/view_proto.py` and its captured data (`scripts/view_proto_data/`) were removed before the public release, so the samples and token counts in section 5 are a record that can no longer be regenerated.

## 1. Rationale, alternatives, Phase 0

### 1.1 Evidence

| Fact | Source |
|---|---|
| The private game's text does give directions. What it lacks is a **designation**: which entity is the objective target (`ui.objective_target`, in `look json`, never rendered) and which one is the threat. | the private game's `look` and `look json` output |
| Two pplx-btn runs of the private game: the policy went left 66-68% of the time and the fight failed 3 times. | those run dirs (private) |
| **Hypothesis, not tested:** the missing designation (and three of eight entity lines being left of the player) causes the left bias. Phase 0 tests it. | |
| Mari0 and NXEngine already print tile distances, each in its own words. | the adapters' `look` text |

### 1.2 Alternatives considered

| | Option | Cost | Buys | Does not buy |
|---|---|---|---|---|
| a | Patch each adapter's text (add direction and threat lines where missing) | about 5 lines per adapter; no core work | fixes the private game's finding now | five dialects stay; nothing for W4 fine-tuning; no egocentric relations |
| b | A text convention document ("platformer text should say X, Y") | a doc | shared wording by goodwill | nothing enforces it; lint cannot check prose; every adapter still re-implements it |
| c | The `view` block (this spec) | about 750 lines Rust, about 350 SDK, about 140 per retrofit | one schema for W4 fine-tuning and for new adapters; structured fields a metric and the lint can read; egocentric relations (AHEAD, BELOW) computed once; strict handling by field | it is only worth it if (a) shows direction and threat lines matter |

**Decision: (a) in one adapter first (Phase 0), (c) only after.** The view is justified by two things (a) cannot give: one schema for training data and new adapters, and egocentric relations. It is not justified by the private game's finding alone.

### 1.3 Phase 0: the diagnostic (before any view work)

| Item | Plan |
|---|---|
| Change | The private game's adapter adds two lines to its existing text, about 5 lines of code; the parent session owns that game. `TARGET <id> <dist> right/left: <verb>` from `ui.objective_target`, and `DANGER <id> ... winding up/approaching`. They use the old text's own units (screen px) and wording so a reader can match them to entity lines, which carry no ids (+24 pieces on that game, table in 5.1) |
| Arms | current text; current text + the two lines |
| Method | `playtrace fork` at 100+ states per arm (private-game start, varied ticks and seeds), small policies **kev, laya, pplx** in `buttons` mode, offline per decision, same states in both arms |
| Metrics | share of decisions that move **toward the target** or **away from the threat**; per-button yes/no agreement with the reference input at that tick, where a reference exists |
| Rule | Only if the lines move these metrics does the case for `objective` and `danger` as standard fields stand. Otherwise stop here and keep (a) |

## 2. Prior art (all cited as supplied by the review; not re-read for this revision)

| Work | Takeaway used here |
|---|---|
| BALROG (arXiv 2411.13543) | text beats images; LLMs read raw ASCII grids poorly, so the grid is off by default |
| SPRING (2305.15486), BabyAI-Text | relational text about nearby objects ("goon 3 right") works |
| GVGAI-LLM (2508.08501) | coordinate confusion on grids: use egocentric words, not absolute coordinates, in the text |
| MiniGrid | a fixed, versioned enum table: closed vocabularies (section 3.4) |
| NLE language wrapper | grid plus text together, not grid alone |
| AtariARI | per-adapter "field to game source" tables: section 8.2 |
| lmgame-Bench | "knowing-doing gap": a model that knows the jump is needed still mistimes it, hence the optional `physics.hold` |

Nothing found is a drop-in: none covers provenance, strict mode, or five heterogeneous engines.

## 3. The `view` block

### 3.1 Conventions

| Item | Rule |
|---|---|
| Tag | `view.v = "platformer/0"` while experimental. No per-observation `experimental` flag. Consumers ignore an unknown `v` (6.4) |
| Type | `Perception.view` is a plain `Option<Value>` (6.1) |
| Units | tiles. `tile_px = [w, h]` is the tile in the game's pixels or world units; a continuous-world game declares a nominal tile of about one body width |
| Axes | x right, y down. Absolute coordinates (origin top-left of the frame) appear in JSON only |
| **Anchor** | one anchor: the **centre**, for `player.pos`, `things[].pos`, and any dx/dy. Offsets are target centre minus player centre |
| Grid anchor | the grid `@` is the cell containing the body's bottom-centre |
| Rounding | every float is stored rounded to 0.1 tile (and 0.1 tile/s), **half away from zero**; trailing `.0` is dropped in text; `-0` becomes `0`. Camera and grid values are integers. No NaN or inf (lint warns) |
| Provenance | **one shape: a per-object string `src` (`game`, `derived`, `authored`)** on `player`, `objective`, each thing, `terrain`, `grid`, `reach`. A mixed object is split by the adapter. `authored` objects are removed whole under `--strict`. A missing `src` counts as unspecified: kept, lint warns. Provenance is JSON only and never printed |
| Required | `v`, `tile_px`, `player.pos`, `player.facing`, `player.pose`, `things[].id`, `things[].pos`, `things[].kind`. Everything else is optional and **absent means unknown**, never false and never empty |
| Omit, don't invent | no state, no field; nothing is authored per level (the one exception is Open question 2) |

### 3.2 JSON shape

```jsonc
{
  "v": "platformer/0", "tile_px": [16, 16],                      // R
  "tick_hz": 60, "frame": "level1-room2",                         // optional; tick_hz goes into the key
  "reports": ["enemy"],                                           // kinds the adapter reports at all (lets "none in view" be said)
  "player": {"pos": [110.5, 11.5], "vel": [0.0, -3.2],            // R pos (centre); vel tiles/s, y down, null = unknown
             "facing": "right", "pose": "airborne",               // R   pose: grounded|airborne|hanging|climbing|swimming|other
             "hp": {"cur": 3, "max": 3}, "src": "derived"},
  "status": {"place": "1-1", "weapon": "none", "coins": 1, "time": 363, "lives": 3, "size": "small"},   // from ui, optional, all keys optional
  "flags": {"dialogue": false, "menu": false, "paused": false, "cutscene": false, "controls_locked": false, "dead": false, "game_over": false, "last_damage": "spikes"},
  "flag_hints": {"dialogue": "press confirm to advance"},         // adapter supplies the button words for a non-free flag
  "text": ["door here (press up)"],                               // on-screen prompts, verbatim, screen only
  "objective": {"id": "flagpole#1", "kind": "goal", "label": "flagpole", "pos": [198.5, null], "verb": "reach",
                "text": "the game's own objective sentence, verbatim", "src": "derived", "rule": "flag.x - mario.x"},
  "things": [{"id": "goomba#1", "kind": "enemy", "label": "goomba", "pos": [113.5, 12.5], "state": "approaching", "src": "game"}],   // cap 12
  "around": {"ahead": {"k": "wall", "at": 1, "h": 6}, "behind": {"k": "clear", "n": 8},    // k: wall{at,h} | pit{at,w} | clear{n}
             "headroom": 2, "headroom_open": false, "ground": 0, "src": "derived"},
  "terrain": {"bg": "air", "shapes": [{"c": "solid", "x0": 95, "y0": 13, "x1": 119, "y1": 13}], "src": "game"},   // absolute, JSON only
  "reach": [{"kind": "ledge", "dx": 2, "dy": -2}],                // derived; see 4.3
  "physics": {"jump_h": 2.0, "jump_len": 5.0, "fall_safe": 3.0, "run_speed": 6.0, "hold": 16, "placeholder": true},
  "grid": {"at": [5, 3], "rows": ["#######....", "..."], "src": "game"}                  // 11x7 raw window, see 3.6; off by default
}
```

### 3.3 Fields

| Field | Type | Notes |
|---|---|---|
| `things[].id` | string, **unique in the view** | `label#n`, e.g. `goon#6`; `n` is the game's instance number or adapter-assigned and stable within a run. Built from game-visible names, **never internal ids** like `studyroomMainDoor` |
| `things[].pos` | `[x,y]` centre | required; the renderer computes offsets, so JSON holds no `dx, dy` |
| `things[].state` | closed enum | `approaching` `moving away` `still` `winding up` `attacking` `recovering` `locked` `open`; computed relative to the player (a goomba walking toward you is `approaching` whatever its screen direction). Unknown value: dropped, lint warns |
| `objective` | object, optional | 3.5. `pos[1]` may be `null` (height unknown, text says "height ?") |
| `around` | object, optional | the egocentric blocker facts (4.1), computed by the adapter from its cells with the SDK helper. Absent for games without tile data (the private game, Hawkthorne): then those lines are absent, which means unknown |
| `flags` | optional | **absent means unknown**: the text prints no `FLAGS` line. When present, all booleans listed are the truth; `free` is printed only from a present, all-false `flags` |
| `terrain.shapes` | merged inclusive rectangles | canonical order `(y0, x0, c)`. `bg` is the majority class (`air` or `solid`); the shapes list the other class |
| `physics.placeholder` | bool | true when any constant is a guess; the text then marks REACH `assumed` (or omits it). `physics` and `reach` are **told** content (`facts-channels-0.md` 11.2): dropped when told is off |
| `physics.hold` | int, optional | jump frames to hold; printed in the REACH caveat |

### 3.4 Kinds: a minimal standard vocabulary

The lenses disagreed and the disagreement stays visible. **Why-auditor:** a standard kind is added only when 3 adapters carry it **and** a core consumer reads it. **Agent-UX:** the agent needs gate, loose floor, pressure plate, save point, pickup and so on named. **Resolution:** the standard set is minimal; specifics go in `label` (which is printed), and terrain-like classes live only in `terrain`.

| Closed enum | Values |
|---|---|
| `things.kind` | `enemy` `npc` `item` `door` `other` |
| `terrain.shapes[].c` | `solid` `platform` `slope` `hazard` `pit` `liquid` `ladder` `air` |
| `around.*.k` | `wall` `pit` `clear` |
| `player.pose` | `grounded` `airborne` `hanging` `climbing` `swimming` `other` |

Unknown values: a lint warning, rendered as `other`. Candidates, **admitted by the 3-adapter rule** (carried by 3 adapters and read by a core consumer; today none has a consumer, so none is admitted):

| Candidate | Seen in (of 5) | Core consumer | Admitted |
|---|---|---|---|
| gate (barrier that opens) | SDLPoP, private game | none | no (2/3), `door` + `locked` |
| loose floor | SDLPoP | none | no (1/3), terrain `platform` |
| pressure plate / switch | SDLPoP | none | no (1/3), `other` |
| save point / checkpoint | NXEngine | none | no (1/3), `other` |
| pickup (coin, power-up) | NXEngine, Mari0, SDLPoP potion | none | covered by `item` |
| spring, moving platform, breakable block | Mari0, private game | none | no |

### 3.5 `objective` and `danger`

| | `objective` | `danger` (the `DANGER` line is computed by the core from `things`, `around`, `terrain`) |
|---|---|---|
| Meaning | where the game wants the player to go or hit next | the one thing that can hurt soonest |
| Sources | game: route marker, scripted target id (private game: `ui.objective_target`), exit or flag object, forced-scroll direction, the door to the next scene; derived: a stated rule over one of those | nothing authored: derived from `things` (kind `enemy`), a `pit` in `around.ahead` while grounded, `hazard` shapes within 4 tiles ahead |
| Text | the game's own objective sentence **verbatim** (when it has one), then the target with id, offset and verb | one line, the top entry |
| Order | n/a | tier first: `attacking` / `winding up` (0), `approaching` and pits or hazards ahead (1), everything else (2); then squared distance, then id. An attacker outranks a nearer idle enemy |
| None | **omit the field** (planner goal text is then the only source); Open question 2 | `none in view` is printed **only** when `reports` lists `enemy`; otherwise the line is omitted. There is no seen/unseen mark: a thing the player cannot see is not in the view unless the game itself shows it (arrow, map) |

### 3.6 Terrain and grid

- Terrain: cells merged greedily row-major into rectangles of one class, from tile data (never sprites). The absolute rectangles are **JSON only**. The text carries the `around` lines plus at most 3 relative shapes (`TERRAIN platform 4.4 right, 9.8 up, 3 wide`) for `hazard`, `pit`, `liquid`, `ladder`, and platforms at least 2 tiles above or below you.
- Grid: **off by default.** When on, a raw egocentric window **11 wide x 7 high**, centred on the player's cell, fixed legend `. air # solid = platform / slope ^ spikes : pit ~ water H ladder ? outside the map`. The text overlays `@` and adds a **column ruler** (digits = tiles away) and **relative row labels** (`u3 u2 u1 @ d1 d2 d3`). JSON rows keep the real class under the player (the `@` hides the floor in SDLPoP otherwise). RLE is a storage option and an A/B-arm option only; the agent never reads RLE.

## 4. The text the agent reads

### 4.1 Format

Rendered by **one renderer, in the core** (`view-text/0`), from the post-cap, post-strict JSON. A line is omitted when its part is absent.

```
KEY   (3 fixed lines, below)
YOU facing <left|right>, <on ground|in the air|...>, <still | moving left 2.1, rising 3.2 | speed ?>[, hp c/m]
STATUS place .., weapon .., coins .., time .., lives .., small|big        (from ui; optional)
FLAGS free | dialogue: press confirm to advance; dead; game_over; last_damage spikes   (optional)
OBJECTIVE "<game sentence>" target goon#4, 2.8 right, same height: hit it
DANGER goon#5 winding up, 3.2 right, same height | none in view          (pits ahead included)
AHEAD wall 6 high at 1 right | pit 3 right, 2 wide | clear 8
BEHIND (same forms, the other side)
ABOVE headroom 2          (a trailing + means "at least": the window ended)
BELOW ground 0            (free tiles above ground; "no ground in view")
NEAR <id> <kind>, <offset>[, <state>]                      (one thing per line, 6 max, enemies and hazards first)
TEXT "<verbatim prompt, quotes escaped>"                    (screen text only)
TERRAIN <class> <offset>, <n> wide; ...                     (3 max, relative)
REACH [assumed] (path not checked[; hold jump 16 frames]) ledge 2 right, 2 up; drop 1 right, 1 down   (grounded only)
EXPERIENCE jumps / falls / run ...                          (core-added from the player's own trace; `facts-channels-0.md` 11.3; `jumps: none yet` on a cold start)
NOTES [<id>] <fact> [checked: ok]                            (planner input only, 5 max; `facts-channels-0.md` 12.4)
GRID ...                                                     (off by default, 3.6)
```

**Words, not letters.** Offsets read `3.1 right, 1 down`; facing `facing right`; motion `moving left 2.1`, `rising 3.2`, `falling 3.2`. **Signed numbers are never printed.** Zero is explicit: an axis under half a tile reads `same column` / `same height`, both `here`. Unknown is `?` (`height ?`, `speed ?`). No `[d]` or other provenance mark appears in agent text.

**Key (printed by the core, never through authored `hint:` lines, which `--strict` hides).** Three fixed lines; only the two numbers vary:

```
KEY tiles. "3 right, 1 down" is where a thing is from your centre (same column/height under half a tile); 60 ticks/s.
KEY AHEAD/BEHIND: first wall or pit along your row; ABOVE/BELOW: free tiles to ceiling/ground; left/right are screen sides.
KEY enemy hurts, npc talks, item is picked up, door leads elsewhere, other is scenery or a trigger; ? is unknown.
```

The tick rate lets the agent turn a distance into step frames. Run speed is **not** in the key (it is told content): an experience line replaces it, `EXPERIENCE run: 12 frames covered 4.0 tiles` (`facts-channels-0.md` 11.3), so the key stays a single variant. The key is in every observation under `only` (stateless policies need it); it costs about 147 pieces, shown separately in 5.1.

**REACH.** Always derived by the adapter, never when airborne. Omitted or marked `assumed` when `physics.placeholder`. The caveat "path not checked" is mandatory (a line is "within one jump by the numbers", never "will succeed"). Rule: a standable cell is an air cell with solid, platform or slope below and air above; `ledge` needs `1 <= up <= jump_h` and `|dx| <= jump_len`; `drop` needs `down <= fall_safe`; nearest per (kind, side).

### 4.2 Budget and cut order

- **Count** the whole policy input, not the view alone: view text + `ui` under `only` (objective, prompts and `objective_target` move into the view; dialogue, choices, card stay) + `goal`, `summary`, `deltas`. The last three are identical across arms and cancel in a comparison, so the table in 5.1 counts text + `ui` with the **`pieces`** metric (each alphanumeric run `ceil(len/3)`, each punctuation character 1: pessimistic). `c/4` is shown for the old core estimate only.
- **Cut order** when over budget: grid, far terrain (hazards and pits stay), things beyond the 6 nearest (this is the standing `NEAR` cap, so the step is a no-op past it), reach, then NOTES, then `EXPERIENCE run` and falls (`facts-channels-0.md` 11.3, 12.4); the jumps line is never cut. **Never cut `OBJECTIVE`, `DANGER`, `AHEAD`, `FLAGS`** (nor `YOU`, `NEAR`, `TEXT`). The prototype self-tested this order.
- **Lint threshold:** no "300-400 tokens" claim stands. The warn threshold is set from the measured maximum plus margin: measured max of the five samples with grid is 440 pieces of text, so **warn above 660 pieces (1.5 x max)**, to be re-set after the first retrofits.

## 5. Real observations

Method: `playtrace fork <game>/runs/<run> --at <tick> --out <scratch> --game <game>`, then `act ... look` and `look json` (other repos read, never modified). The prototype parsed those, built the view JSON and text, and counted. Fields the adapters do not expose are hand-filled and listed per game under "needs adapter data". Flags are hand-filled all-false in every sample except SDLPoP (omitted: unknown); run speed, tick rate and physics in the samples are placeholders (measured values: 8.4).

### 5.1 Token table (pieces, whole text + `ui`, same screen)

| Game | A: old text + ui | P0: old + 2 lines | B: view only | B without key | B + grid | B + reach (if grounded) |
|---|---|---|---|---|---|---|
| Private game | 505 | 529 | **449** | 302 | - | - |
| SDLPoP | 332 | - | **288** | 141 | 421 | - |
| NXEngine | 668 | - | **316** | 169 | 449 | 366 |
| Mari0 | 583 | - | **334** | 187 | 467 | 395 |
| Hawkthorne (excluded, 8.3) | 161 | - | **269** | 135 | - | - |

Reading it honestly: the view is smaller on four games (11% to 53%), but **larger on Hawkthorne (+67%)**: its old text is already short and has no terrain, so the fixed 147-piece key outweighs the gain. Without the key the view is smaller everywhere. The grid costs about 130 pieces; REACH about 50-60. These are estimates, to be replaced by measured input tokens from `agent.jsonl` in the A/B.

### 5.2 Private game
The sample from a private game was removed.

### 5.3 SDLPoP: `sdlpop/runs/20261125T055149Z-s0` tick 180 (start `start 1`)
```text
YOU facing right, on ground, speed ?, hp 2/3
STATUS place level 1, room 2, time 59:44
DANGER none in view
AHEAD clear 2
BEHIND clear 7
ABOVE headroom 1+
BELOW ground 0
NEAR edge#1 door, same column, 1 up
NEAR edge#3 door, 3 right, same height
NEAR edge#6 door, 7 left, same height
```
Fixed from the draft: the map's `@` cell hid the floor; the view marks the real class under the player (read from level fg, `platform` = one walkable-ground class for `_` and pillars `p`), so terrain is one rectangle `platform x0-9 y1`. `FLAGS` is absent (the adapter does not expose them), not `free`. **Resolved:** a row-r `_` is the floor of its own cell (`data.h:506`, `seg005.c:124`, script-verified, sdlpop notes section 6), so `BELOW ground 0` is right for a Kid on a row-1 `_`. Caveat: the printed column is not monotonic mid-run (`dx_weight`), so trust the column only for a standing Kid.

### 5.4 NXEngine: `nxengine-evo/runs/20261124T191131Z-s9` tick 5000 (start `new_game`)
```text
YOU facing right, in the air, speed ?, hp 3/3
STATUS place Start Point, weapon none
FLAGS free
DANGER none in view
AHEAD wall 1 high at 2 right
BEHIND wall 6 high at 1 left
ABOVE headroom 2
BELOW ground 1
NEAR door#21 door, 4 right, 2 up
NEAR droplet#41 other, 2 right, 4 down
NEAR recharge#23 other, 8 right, 2 down
NEAR save point#22 other, 9 right, 2 down
```
`BEHIND wall 6 high` and `ABOVE headroom 2` reproduce the old text's "wall 6 tiles high" and "2 tiles of headroom" (the prototype's self-test asserted it). The player is airborne, so REACH is skipped; forced grounded it prints `REACH assumed (path not checked; hold jump 16 frames) ... ledge 2 right, 2 up`, agreeing with the game's own "Ledges within one jump: 2 up, 2 right". Needs: `vel`, `jump_len`/`run_speed`/`tick_hz` (placeholders; `jump_h` 2 and `hold` 16 are the game's own hint), the hostile flag per object kind.

### 5.5 Mari0: `mari0/runs/20261121T212543Z-s5` tick 900 (start `1-1`)
```text
YOU facing right, in the air, speed ?
STATUS place 1-1, coins 1, time 363, small
FLAGS free
OBJECTIVE target flagpole#1, 88 right, height ?: reach it
DANGER goomba#1 approaching, 3 right, 1 down
AHEAD clear 9
BEHIND clear 15
ABOVE headroom 11+
BELOW ground 1
NEAR goomba#1 enemy, 3 right, 1 down, approaching
NEAR goomba#2 enemy, 4 right, 1 down, approaching
NEAR koopa#1 enemy, 6 left, 1 down, moving away
```
Needs: `vel` (speedx/speedy exist), physics constants (placeholders 4/6/6), brick and question tags (merged to `solid`), goomba numbering.

### 5.6 Hawkthorne: `hawkthorne/runs/20261121T203633Z-s4` tick 2500 (informational: recommended **excluded**, 8.3)
```text
YOU facing left, on ground, still, hp 100/100
STATUS place Greendale - studyroom, coins 0
FLAGS free
NEAR door#2 door, 0.5 left, 0.6 down
NEAR door#1 door, 6.3 left, 1.6 down
NEAR door#3 door, 11.5 right, same height
TEXT "door here (press up)"
```
**Distance:** the draft said 11.3 where the old text said 12. The draft measured left edge to left edge; the old text counts centre to centre in whole tiles (11.55 rounds to 12). Now centre to centre throughout (one anchor): 11.5, which also rounds to 12 in whole tiles. The old "touching" door reads `0.5 left` (centres are 0.47 tile apart). Ids are adapter-numbered, not `studyroomMainDoor`.

## 6. Protocol and core

### 6.1 `Perception` and the stable parts: what really changes

`Perception` has no `deny_unknown_fields`, so a core that does not know `view` **silently drops it**. Accepted: such a core cannot reproduce a view-mode run (its policy input would be the old text), and old run dirs stay readable. The earlier claim that the stable tier is "untouched" was wrong. What changes, and why each is acceptable:

| Change | Why acceptable |
|---|---|
| `Perception.view: Option<Value>` (plain, **not** `lenient`: a wrong type must not become a silent default; lint warns on a non-object or an empty object) | optional field, `Stability`: "a new optional field ... does not bump the version" |
| `schema/perceive_response.json` regenerated (+ `view`); `imitation_example.json` gains `observation.view`; new `schema/view_platformer_0.json` | all optional; old adapters still validate |
| `lint` gains warnings (6.3), still exit 0 | warn-only |
| `Header` gains an optional `view` (default mode for `act`/`export-imitation`); `Header` has no `deny_unknown_fields`, so older cores read the file and ignore it | additive |
| `playtrace/1` and `hello` unchanged; no `capabilities` entry (an adapter that sends `view` has it) | |

`view` is tier **Experimental** next to `autoplay`.

### 6.2 Policy input, strict, recording

| Option or point | Rule |
|---|---|
| `--view off\|only` | on `autoplay`, `new`, `session`. `off` = today's text. `only` = `observation.text` is the view text and `ui` keeps dialogue, choices, card (objective, prompts, objective_target moved into the view); the old `lines` are not shown. **`add` is an A/B arm only** (old text then view); **`auto` is a later default change** after the A/B. No `--view-grid`, no `--view-delta` until each is measured (the grid is an A/B ablation, 9) |
| Builder | both `autoplay::policy_input` and `export-imitation` go through `observation(obs, strict)`: one place |
| **Strict** | `provenance::strict_view(&Value) -> Value` is called in `strict()` (for `Perception.view`) **and** in the builder before rendering, so JSON and text cannot disagree. It removes every object whose `src` is `authored` (objective, a thing, terrain, grid, reach); an object with no `src` is kept with the usual note. One `src` shape everywhere (3.1). **Test:** an authored `objective` is absent from both the view JSON and the rendered text under `--strict` |
| Recording | per autoplay invocation, the **config segment** gets `view: "only"` and `view_renderer: "view-text/0"`; `ImitationExample.provenance` carries both. `observation.view` in the export is the **post-cap, post-strict JSON the text was rendered from** |
| `--facts` | which channels are on (`facts-channels-0.md` 11); recorded in the config segment and an optional `Header.facts`. `--notes off\|planner\|both` (display only, default off), `--notebook PATH` (12.3). The config segment also records `experience-text/0` and the notes snapshot hash |
| Replay | never perceives; hashes unchanged; a view cannot cause a divergence |

Rust work, re-estimated honestly (about 750 lines with tests, not 150): text renderer with offset words, tiers, cut order and key (about 350); `View` struct with serde and `JsonSchema` for lint, renderer and the schema file (about 120); `strict_view` plus tests (about 60); lint checks (about 150); flag, header, config segment, export fields (about 80).

### 6.3 `lint` (warn-only)

| Check | Warns when |
|---|---|
| shape | `view` is not an object or is empty; `v` unknown; required field missing; enum value outside its list; `x0 > x1`; NaN or inf; float finer than 0.1 |
| ids and pos | duplicate `things[].id`; missing `pos`; an id that looks internal (contains `@`, `:` or a path) |
| provenance | missing `src`; `derived` objective without `rule`; `reach` without `physics`; `reach` present while airborne |
| consistency | terrain shapes overlap; grid not 11x7; grid `@` cell not the player's bottom-centre cell |
| **purity** | **double-perceive:** perceive twice at the same tick, and once around `state_hash` and `layout`; the two views must be identical. `stress` additionally compares the **canonical view JSON** across processes |
| budget | rendered text above the threshold set in 4.2 |
| told tags | a `told:` hint or rule on a line the adapter sends without `lines` (cannot be filtered); `told:` text inside `text` of a line tagged otherwise; a near-miss prefix; an untagged hint with a digit next to a unit or physics word; a number in the genre primer (11.1) |
| experience | a `takeoff` with no later `land` and no run end; `land` without `takeoff`; `apex` outside a flight or not stamped at its detection tick; a float position (11.3) |
| oracle | the purity tests of 11.4 (double perceive byte-equal, `state_dump` before and after, per-step event multisets and blind text of P3 equal to P1); `stress` can force the oracle through the `facts` field on perceive |
| notes | an unreadable line in the notebook; a contradicted `claim` (12.4); evidence naming a missing run or tick (reported as missing) |

SKILL guidance that follows from purity: build the view from tile and object data, **never from draw** (draw order and animation are not stable state).

### 6.4 Versioning under `platformer/0` to `/1`

| Additive (stays `platformer/0`) | Breaking (needs `platformer/1`) |
|---|---|
| a new optional field or line; a new optional `status` key | renaming or removing a field; making an optional field required |
| a new value in a closed enum: consumers map unknown to `other`, lint warns | changing a unit, the anchor, the rounding, the axes |
| | changing a line's wording or order in `view-text/0` (bump `view_renderer` instead; recorded per run) |

Consumers **ignore an unknown `v`** (treated as no view; lint warns). Unknown fields are ignored and **never rendered**. Promotion `/0` to `/1`: Phase 0 positive, two real games with an unchanged contract.

### 6.5 Schema and SKILL.md

`schema/view_platformer_0.json` is generated from the Rust `View` struct that lint also uses (the same mechanism as the other schemas). `SKILL.md` gets one **experimental** section, "Platformers: emit the standard view (experimental)", linking this doc; it is **not** in the Done criteria. Content: required parts, `objective` and `danger` rules, build from tile data never by hand and never from draw, declare `physics` or send no `reach`, keep the old text until the A/B passes.

## 7. SDK helpers (first two retrofits only)

C in `sdk/c/playtrace.h` (`#define PT_VIEW`) for **NXEngine**; Lua in `sdk/lua/playtrace/view.lua` for **Mari0**. Other languages wait for evidence. The prototype was the reference implementation (`merge_rects`, `around`, `reach`, `window`).

| Helper | Does | Complexity |
|---|---|---|
| `merge(cells, w, h, x0, y0)` | greedy row-major rectangles, canonical order `(y0, x0, c)` | O(W*H) typical, O(W*H*(w+h)) worst |
| `around(cells, px, py, facing, grounded)` | `ahead`, `behind`, `headroom`, `ground` | O(W+H) |
| `reach(cells, px, py, phys)` | nearest ledge and drop per side by the numbers | O(W*H) |

Removed from the earlier draft: `view.render` / `pt_view_render` (one renderer, in the core), `encode`, `jump_from` (adapters state their constants), RLE. Rules: pure, integer math on cells, floats only in `pos` and `vel`, Lua encoder emits `[]` and `{}` correctly (SKILL encoding rules). Estimate: about 200 lines C, about 150 lines Lua.

## 8. Retrofit

### 8.1 Cost and order

| Adapter | Session | Est. lines | Notes |
|---|---|---|---|
| Private game | parent session | Phase 0: about 5; view: about 60 | Phase 0 first. `ui.objective_target` exists. No tile data: no `around` |
| NXEngine | `nxengine-adapter` | 140 | first retrofit (C). Grid and "ledges within one jump" exist |
| Mari0 | `mari0-adapter` | 90 | second retrofit (Lua). Grid, flagpole, nearby exist |
| SDLPoP | `sdlpop-adapter` | 100 | unblocked: cell semantics resolved (5.3); constants in 8.4 |
| Hawkthorne | none | 0 | excluded (8.3) |

Retrofitting NX adds experimental events, so its event stream changes: its replay fixtures must be re-pinned or regenerated. Line counts are estimates (+-40%), adapter side only. Total with the core and SDK: about 750 Rust + 350 SDK + 330 adapter lines for NX, Mari0 and the private game.

### 8.2 Field to game source (AtariARI-style)

| Field | Private game | NXEngine | Mari0 | SDLPoP |
|---|---|---|---|---|
| `player.pos` | player entity world box | `Object` x,y | mario object x,y | Kid column/row |
| `player.vel` | not exposed | `xinertia`, `yinertia` | `speedx`, `speedy` | none: omit |
| `player.pose` | entity state | `blockd` bits | `state_dump` fields | `char_action` |
| `things` | entities | object list + kind | enemy objects | guard, items |
| `things.state` | entity state text, mapped to the closed enum | object `state` | enemy direction vs player | guard frame |
| `objective` | `ui.objective_target` (derived) | none (omit) | flagpole x | exit room: unverified |
| `flags` | `ui` banner/dialogue | scene, text-box, `controls_locked` | not exposed | not exposed |
| `status` | `ui` | place, weapon, hp | HUD: coins, time, size | level/room, time |
| `around`, `terrain` | none | 21x16 tile attributes | 25x14 tile grid | 3x10 `level.fg` |
| `physics` | none | jump hint (2 tiles, 16 frames) | `mario.lua` constants (unverified) | frame tables (unverified) |

### 8.3 Hawkthorne: exclude or DEPTH

Hawkthorne is 2.5D: pressing up walks into the room, and the doors are in different depth lanes. Two options: exclude it from `platformer/0`, or add a `DEPTH` line (lane in front/behind). **Recommendation: exclude.** It has no terrain, no enemies in the sample, the view is larger than its old text (5.1), and a lane axis would be a field no other platformer uses (the 3-adapter rule, 3.4). Open question 3.

### 8.4 Measured constants (replace the placeholders)

Sources: each adapter's own notes, measured by script against the running game. Units are tiles (`tile_px`), tiles/s, and ticks of the adapter's `tick_rate`. These are the **truth for the A/B and the oracle check**; a `told` hint may quote them only if it computes them from the engine constants, as NX now does (11.2). **The NX numbers were already revised once:** the cadence probe (5ddb298) found the earlier 33 px full jump was a ceiling cap; the full jump is 3.05 tiles with a 39+ frame hold. Treat every cell as provisional until the check below passes.

| | Mari0 (notes 9, 80d3ded) | NXEngine (notes 10, 0151528) | Private game (CHAPTER_PLAN, tuning.lua) | SDLPoP (notes 6, 31fec96) |
|---|---|---|---|---|
| Tick rate | 60 Hz | 50 Hz | fixed 1/60 | 12 Hz (fights 10 Hz, unmeasured; the adapter reports 12) |
| Tile | 16 px | 16 px | **none: nominal tile = 32 world px** (the game's own step grid; `tile_px = [32, 32]`) | 32 px wide x 63 px tall (`tile_px = [32, 63]`) |
| Speed (tiles/s) | walk 6.4, run 9.0 | run 4.64 on ground, 4.96 in air; 23 ticks to max | 220 px/s = 6.9 (air and run) | run 2.79 |
| Tap jump (high) | 1.92 walking, 2.04 running | 1.27 (6-frame hold 1.69) | variable: releasing early halves upward speed (`JUMP_CUT 0.5`) | none: standing jump 6 px, running 14 px |
| Full jump | 4.87 high, 5.97 long walking; 5.19 high, 8.70 long running | 3.05 high (hold 39 frames or more); 6.53 long at max speed | 0.8 s, 112 px = 3.5 high, about 176 px = 5.5 long | jump-up grabs exactly 1 row, never 2; running jump 4.4 long, clears 3 empty columns not 4, gains no row; standing jump 2.6 long, clears 1 column |
| Fall | not measured | terminal 9.4 tiles/s; no fall damage | not measured | 1 row free, 2 rows cost 1 HP, 3 or more kill |
| Sample placeholders (5) | 4 / 6 / 6 | 2 / 5 / 6, hold 16 (the old wrong hint) | none | 1 / 3 / 4 |

| Column | Source | Reproducer |
|---|---|---|
| Mari0 | adapter notes 9 (80d3ded), measured | the notes' jump script on the running game (not re-run for this revision) |
| NXEngine | adapter notes 10 (0151528) and `reports/cadence-probe-2026-11-25.md` (not published) (5ddb298) | scripted holds of 1, 6 and 39+ frames from flat ground, reading `y` per tick; the probe report |
| Private game | **from `tuning.lua` constants, not measured** | none yet: read the constants, then measure |
| SDLPoP | adapter notes 6 (31fec96), measured | the notes' scripted jumps; PoP has no hold, so no apex time |

**Verification step before any A/B:** a jump script (or the oracle, 11.4) must reproduce the NX and Mari0 rows of this table within **0.1 tile**. A cell that does not is re-measured and the table fixed first. **Apex time per game** (used by the notebook claims and the learnability metric) is read from this table: NX 39 frames (about 0.78 s), Mari0 from its full-jump hold in the notes.

- **Tile-less games (the private game).** The view declares a nominal tile in `tile_px`; 32 world px is the game's own step height (tuning.lua: a 96 px three-tile step). All distances use that unit; the old text's screen px (1.29 x world) are never mixed in. No tile data, so no `around` lines, and `reach` only from an oracle (11.4), never from a formula.
- **PoP.** `tile_px = [32, 63]` makes `dx` columns and `dy` rows. The printed column is not monotonic while running (`dx_weight`): **trust the column only for a standing Kid.** Moves are animation steps, so experience joins are coarse (11.3).
- Section 5 was not updated: its samples and token counts depend on the placeholders, so a partial edit would desynchronise it. The prototype also hard-coded NXEngine at 60 Hz (it is 50).

## 9. A/B plan (after Phase 0)

| Item | Plan |
|---|---|
| Arms | **A** current text; **P0** current text + `TARGET`/`DANGER` lines (Phase 0, private game; the equivalent lines for NX and PoP where they have a source); **B** view (`only`); ablations **B-no-reach** and **B+raw-grid** (11x7, 3.6); **add** (old then view) as an A/B arm only |
| Games | the private game, NXEngine, SDLPoP (PoP only after its cell question is answered) |
| Small models, offline | per-decision on **100+ forked states per arm**; kev, laya, pplx in `buttons` mode; toward-target / away-from-threat share and per-button yes/no agreement |
| Blind Haiku | `scripts/agent_cycle.sh`, `ACTS=40`, **at least 5 seeds per arm per game**, same seeds across arms, arm recorded in the run header (the agent shell cannot pick it) |
| Margin (pre-registered) | progress not lower than A by more than **1 progress unit**; invalid rate not higher by more than 5 points; tokens per decision lower |
| Minimum detectable effect | n=5 per arm, alpha 0.05 two-sided, power 0.8: about **1.8 SD** of the progress metric. Showing non-inferiority at margin 1 unit needs the seed SD below about **0.85 units**; a pilot of A fixes the real SD first. If the SD is larger, 5 seeds cannot support the "no worse" claim and the A/B reports "inconclusive" instead of passing |
| Metrics | progress, decisions, tool calls, invalid rate, and **tokens per decision including the history window** (measured input tokens from `agent.jsonl`, not `c/4`) |
| Scope of the claim | the view is **privileged-state text** (tile data, object lists). Its results are **not comparable with VideoGameBench** (pixels only) |
| Tooling | `scripts/view_ab.py` (about 80 lines): reads `metrics.json` per run and arm, prints mean and range per metric and the verdict against the rule |
| Order | Phase 0, then NX and Mari0 retrofits, then this A/B, then (only on pass) a default change |

### 9.1 Fact-channel arms and learnability (channels: `facts-channels-0.md` 11)

Same forked states and seeds across arms; the arm is `--facts` (and `--notebook PATH`, so arms never share a file), recorded in the header. Games with a measured full jump (NX, Mari0; 8.4), after the 8.4 verification step. **Events are emitted in every arm; `--facts` gates the text only.** The genre primer is on in every arm.

| Arm | `--facts` | What the policy has |
|---|---|---|
| **N** none | `none` | the primer and the screen only |
| **T** told | `told` | the corrected told hints (11.2). Control **T-wrong**: the old NX hint ("a full jump is 2 tiles") to test whether a wrong hint is obeyed |
| **X** experience | `experience` | EXPERIENCE lines (11.3) |
| **O** oracle | `oracle`, assisted, C games only | simulated probes (11.4) |
| **X+notes** | `experience`, `--notes both` | arm X, second run, with the notebook its first run wrote (12) |

**Stages (each only if the previous is conclusive).**

| Stage | Arms | Design | Answers |
|---|---|---|---|
| 1 | N vs T vs T-wrong | NX, 10 seeds, **paired on the same forked states**; effect sizes with intervals | the owner's claim: does a wrong told hint steer the model, and does a right one help |
| 2 | X vs N | same design | does experience beat nothing |
| 3 | O, X+notes | same design | oracle and notebook, only if stages 1 and 2 are conclusive |

**Learnability metric.** Scenario: a forked state in front of a ledge only a full jump reaches (NX: 3 tiles; a tap rises 1.27, a 6-frame hold 1.69; Mari0: a ledge above the 2.04 tap). `attempts_to_clear` = number of `takeoff` events (cause `jump`) until the first that ends with the player standing on the ledge; `decisions_to_clear` the same in decisions. Budget `ACTS=40`; a run that never clears is **censored** at the budget and reported so (median by survival, never dropped). `correct_share` is dropped; apex time per game comes from 8.4. The MDE row above applies to 5 seeds; stage 1 uses 10 and reports intervals, not a pass/fail.

**Exploration metric (cold start).** Share of runs with jumps of **at least 2 distinct hold buckets** within the first N decisions (N = 10, tunable). Also reported: whether the first goal on an empty notebook was "learn the controls".

## 10. Deferred

- **Change detection (deltas).** Not built: the full view is sent every observation. When it is built it must keep: **things keyed by `id`**; terrain memory **reset per autoplay invocation**; terrain is **never suppressed for a stateless policy**; the core computes it from two observations, not the adapter.
- **3D.** The block extends with `z`, a yaw instead of `facing`, a bearing word per thing (`ahead|left|right|behind`) and a frustum-based visibility; the tag would be `platformer3d/0` with terrain as boxes.

## 11 and 12. Fact channels and the notebook (moved)

Sections 11 (how a fact reaches the player: genre primer, told, experience, oracle) and 12 (the per-game notebook) now live in `docs/facts-channels-0.md`, with their section numbers. Every "11.x" or "12.x" reference in this doc points there.

## Open questions for the owner

Decided (kept visible): **Phase 0 first: yes.** NXEngine **omits `objective`** (no authored per-scene waypoints; the former Q2). Hawkthorne is **excluded** from `platformer/0` (the former Q3; 8.3). All three remaining questions were decided by the owner on 2026-11-25:

| # | Question | Decision |
|---|---|---|
| 1 | Told in assisted | **On by default, but tested**: stage 1 of the A/B (N vs T vs T-wrong) decides whether it stays |
| 2 | Notebook location | **`<runs_dir>/notebook.jsonl`**, the game's runs folder (git-ignored); the `<game>/` file and the core cache are dropped. Writing is plain text through `playtrace note`, the tool adds the metadata (`facts-channels-0.md` 12) |
| 3 | `--notes` default | **Off until the A/B measures it.** It controls only whether the notebook is shown and `note` is offered; writing is never prompted or forced (12.3) |

Not owner questions: the samples in 5 still use placeholder constants (8.4 has the measured ones; they were not updated because the token counts, REACH lines and the prototype's tests all derived from them, and the prototype hard-coded NX at 60 Hz where it is 50).

## Future

Not started: the owner is interested in Inkling 2 Mini (Thinking Machines; ~20 GB looped MoE) as a future local planner or general player. Memory on the 32 GB M5: Inkling plus a 1-2 GB System 1 fits; Inkling plus qwen3-coder:30b does not.

## Review log

| Finding group | Resolution |
|---|---|
| A: private-game evidence, alternatives, Phase 0 (why-auditor, prior-art, ML) | 1.1 reworded (designation, not direction; hypothesis labelled); 1.2 options a/b/c; 1.3 Phase 0 first |
| B: scope cuts (why-auditor, protocol) | `--view off\|only`; one core renderer; SDK for NX and Mari0 only; Rust re-estimated; deltas deferred; grid off; tag `platformer/0` |
| C: agent UX (words not letters, egocentric lines never cut, FLAGS, OBJECTIVE/DANGER, NEAR, budget) | 3.2 to 3.5, 4.1, 4.2, table 5.1 |
| D: protocol (strict, typing, silent drops, recording, versioning, purity, schema, SKILL) | 3.1, 6.1 to 6.5 |
| E to H: kinds, SDLPoP `@`, Hawkthorne, key, A/B, prior art | 3.4, 5.3, 5.6, 8.3, 4.1, 9, 2 |
| 2026-11-25 owner revision: facts by trying | 11 (channels, told tag, experience events, oracle), 12 (notebook), 9.1 (arms, learnability), 8.4 (measured constants for four games), PoP cell question resolved (5.3, 8.1) |
| 2026-11-25 three-lens review (why-auditor, agent-UX, deterministic replay) | Sections 11 and 12 moved to `docs/facts-channels-0.md` and rewritten there (its own log lists each finding). Here: 4.1 and 4.2 (key without run speed, EXPERIENCE and NOTES lines, cut order), 6.2 and 6.3, 8.1 (fixtures), 8.4 (sources, reproducers, NX revision, verification step), 9.1 (staged A/B, exploration metric, `correct_share` dropped), open questions cut to three |
