# gruesight protocol v1

gruesight is a game-agnostic harness: an agent plays a game as text, every run is a replayable trace, and the harness builds evidence (frames, audio, video) for automatic checks and judges. The **core** (this repo, Rust) talks to a per-game **adapter** process. The Rust types in `src/protocol.rs` are the source of truth; `gruesight schema` writes their JSON Schema to `schema/`, which adapters implement. This file describes those types; if it disagrees with them, the types win and this file is a bug.

## Transport

The core spawns the adapter command named in the game's `gruesight.toml` and exchanges **one JSON object per line** over stdin/stdout. Adapter logs go to **stderr only** (the core passes stderr through). The adapter must flush stdout after every line.

- Request: `{"id": <int>, "op": "<op>", ...fields}`. `id` starts at 1 and increments per process.
- Response: `{"id": <same int>, "ok": <payload>}` or `{"id": <same int>, "error": {"code", "message"}}`. `id` is `null` only when the request line could not be parsed.
- Error `code` is one of `bad_request`, `unknown_op`, `unsupported`, `internal` (schema: `response.json`).
- One request is in flight at a time. The core sends `hello`, then exactly one `reset`, then any mix of `step`/`perceive`/`state_hash`/`layout`, then `quit`.
- EOF on the adapter's stdout before `quit` is a crash.

### Encoding rules (read these if your JSON encoder is Lua)

- **Integers are JSON integers**: `30`, never `30.0`. This covers `id`, `tick`, `seed`, `frames`, `tick_rate`, `screen.w/h`, `page/pages`, `z`. The core rejects a float where it expects an integer.
- **Optional fields** may be absent or `null`; the two mean the same.
- **Empty tables.** List fields (`events`, `buttons`, `items`, `entities`, `sounds`, `prompts`, `choices`, `starts`, `capabilities`, `event_kinds`, `admissible`) and the object fields `event_kinds[].fields` and `ui` may be absent, `null`, `[]` or `{}`. All four mean empty, so a Lua encoder may emit an empty table either way. Non-empty values must have the right shape.
- **Game payloads** (`Event.data`, `Entity.state`, `ui.card`, `admissible` items, `reset.settings`) are opaque JSON. The core stores them and never interprets them. `data` defaults to `{}`.

## Ticks

- After `reset`, the game is at **tick 0**. `reset` may return **tick-0 events** (`events`, each with `tick` 0): the opening scene, the cast, the starting music. They are validated like step events (declared kinds, standard data), written to the trace right after the header, before any `act`, and replay compares them as a multiset at tick 0.
- `step {frames: n}` simulates ticks `prev+1 .. prev+n` and responds with `tick = prev + n`. The core rejects any other value.
- An event's `tick` is the tick it happened on: `prev < event.tick <= tick`, in non-decreasing order. **Order within one tick is not significant.** Replay compares each tick's events as a multiset, and projections impose their own order.
- Time is `t_ms = tick * 1000 / tick_rate`; `tick_rate` is an integer number of ticks per second.
- **Steps must be split-invariant.** `step(b, m)` followed by `step(b, n)` must produce the same state, events and hashes as `step(b, m+n)`. Replay splits steps at hash ticks, so an adapter that breaks this fails replay.
- **Observation is pure.** `perceive`, `state_hash` and `layout` must not change the simulation or any state that later responses depend on. For example, a "since last look" buffer inside the adapter is forbidden, because replay never calls `perceive`.
- **Buttons.** `step` holds exactly the listed buttons for every tick of the step. A button held this tick but not last tick is a press. Before tick 1, nothing counts as held. Two presses of the same button therefore need a tick between them where it is not held.
- **Turn-based games** set `turn_based: true` in `Hello`. There each held tick is its own press, no time passes without a button, and an adapter given several buttons at once (an old recording, or a raw `step`) acts on one of them; which one it picks must not change between versions, or those recordings stop replaying. A player's `press <button> N` records `N` held ticks, and may not hold more than one button or more than one tick.
- **Names kept for later.** Not yet read or sent: `axes`, `pointers`, `text` and `player` on `step` and in `inputs.jsonl`, and `inputs` in `Hello`. Button names hold no spaces, `=`, `@`, `,` or quotes. `mouse_left`, `mouse_right`, `mouse_middle`, `wheel_up` and `wheel_down` mean what they say.

## Ops

| op | request fields | `ok` payload (schema file) |
|---|---|---|
| `hello` | none | `Hello` (`hello_response.json`) |
| `reset` | `seed: u32`, `start: string` (one of `starts`), `settings: object` | `{tick: 0, events?: [Event]}` (`reset_response.json`) |
| `step` | `buttons: [string]` (subset of `Hello.buttons`, may be `[]`), `frames: int >= 1` | `{tick, events: [Event]}` (`step_response.json`) |
| `perceive` | `mode: "blind" \| "assisted"` | `Perception` (`perceive_response.json`) |
| `state_hash` | none | `{tick, hash}` (`state_hash_response.json`) |
| `layout` | none (capability `layout`) | `{tick, camera: {x,y,zoom,w,h}, items: [LayoutItem]}` (`layout_response.json`) |
| `state_dump` | none (capability `state_dump`) | `{tick, dump: string}` (`state_dump_response.json`): the canonical text behind `state_hash`, one field per line (or `key=value` pairs); pure like `state_hash` |
| `quit` | none | `{}`, then exit with status 0 |

`Hello` = `{protocol: "gruesight/1", game, game_version, tick_rate: int, screen: {w, h}, buttons: [string], event_kinds: [{kind, description, fields: {name: description}, standard?}], capabilities: ["layout" | "blind" | "assisted" | "state_dump"], starts: [string], continuous_starts?: [string], settings?: object, hints?: [string], turn_based?: bool}`.

- `starts` is non-empty; the first entry is the default.
- `fields` documents the event's `data` keys. The core does not enforce it.
- `standard` maps the game kind onto a standard kind (see "Standard event vocabulary" below).
- `continuous_starts` lists the starts that are continuous game flow, such as New Game. The other starts jump in mid-story. Every entry must also appear in `starts`.
- `settings` lists every setting `reset` accepts, with its default. When it is declared:
  - the core refuses `gruesight.toml` settings the adapter didn't declare;
  - the core sends the defaults with the gruesight.toml values overlaid;
  - the trace header records those merged values.
- `hints` is free text for agents, such as "walking speed ~ 6 tiles/s" or "a door opens only when your feet are at its base". `new` and `session` print each as a `hint: ...` line after the frozen-time note, and the trace header records them (`hints`, absent when empty).
- The core validates `hello` and refuses the adapter if:
  - `protocol` is neither `"gruesight/1"` nor a legacy alias (`"playtrace/1"`, `"playtrace/0"` — identical wire contract kept for replaying historical recordings);
  - `tick_rate` is 0;
  - `starts` is empty;
  - names repeat within `buttons` or `event_kinds`;
  - an event kind uses a core-reserved name;
  - the run's perception mode is missing from `capabilities`.

`Event` = `{tick, kind, span?, data?}`.

- `kind` must be declared in `hello.event_kinds`. An undeclared kind is a protocol error and ends the run.
- `span` is an optional string id grouping related events (`"phase:market"`, `"dialogue:12"`).
- **Core-reserved kinds** are `act`, `check_failed`, `run_end`, `decision` and `goal`. Only the core writes them.

## Standard event vocabulary

Generic projections such as the screenplay and gameplay log read a small common vocabulary. An adapter keeps its own kinds and maps them onto standard ones by adding `standard` to a kind's entry in `hello.event_kinds`:

```json
{"kind": "phase_enter", "description": "...", "fields": {...}, "standard": "scene"}
```

Several game kinds may map to the same standard kind. An event of a mapped kind must carry the standard kind's fields in its `data`; extra fields are kept. The core checks this on every step, and a mapped event with missing or mistyped fields is a protocol error that ends the run. Schema: `standard_event.json`.

| standard | data fields | meaning |
|---|---|---|
| `scene` | `place`, `time?` | a new scene begins (screenplay heading) |
| `actor_enter` | `actor`, `from?` | a character comes into the scene (`from`: "left edge", "door"; render it as a noun phrase, the screenplay says "enters from the {from}") |
| `actor_exit` | `actor`, `to?` | a character leaves |
| `dialogue_line` | `speaker?`, `line`, `page?`, `pages?` | a line of dialogue became visible; for paged text emit **one event per page shown** |
| `choice` | `options: [string]`, `picked`, `consequence?` | an option was **committed**; cursor moves are not choices. Adapters mark decision points with `choice`: `press ... --until` and repeated real-time presses stop at one and never pick for the player |
| `objective` | `text` | the objective shown to the player changed |
| `attempt` | `challenge` | the player started a challenge |
| `fail` | `challenge?`, `reason?` | the player failed; `challenge` defaults to the latest attempt |
| `retry` | `challenge?`, `reason?` | the player was put back to try again |
| `success` | `challenge` | the player cleared a challenge |
| `music_cue` | `track`, `action: "start" \| "stop"` | music or ambience started or stopped |
| `sfx` | `name`, `source?` | a sound effect fired; `coverage` expects a perceived sound whose id or source contains `name` at that tick |

Unmapped kinds still appear in the timeline and Perfetto projections.

**Phrasing contracts of the screenplay.** The screenplay builds sentences from these fields, so write them to fit:

- `actor_enter.from` is a noun phrase, rendered "enters from the {from}" ("left edge", "ceiling vent"; a phrase already starting with "the" is kept). `actor_exit.to` is a noun phrase, rendered "exits to {to}" ("the gate").
- `scene.place` and `scene.time` are uppercased in the heading: `## 2. MARKET STREET — MORNING`.
- `dialogue_line.speaker` is uppercased; a missing speaker reads "(VOICE)". `page` and `pages` are each optional integers >= 1; `page <= pages` is checked only when both are present (`page` alone is valid: scripts that branch cannot know the total; a violation fails validation like any bad standard field); the screenplay shows "(page 2/3)" after the speaker, `press` prints it too. Additive within v1.
- A `choice`'s `consequence` follows an arrow: "CHOICE: bribe / **talk** → the guard lets you pass".

`Perception` = `{tick, t_ms: number, mode, text, ui?, entities?, sounds?, admissible?}`

- `text`: the observation an agent reads.
  - Blind mode: only what a human would perceive (HUD, dialogue box, visible characters and their visible poses and telegraphs).
  - Assisted mode: adds internals (phase, timers, AI state) and admissible actions.
- `ui`: `{objective?: string, prompts: [string], dialogue?: {speaker?, line, page, pages}, choices: [{label, detail?}], card?: any}`.
- `entities`: `[{id, kind, name?, world: Box, screen: Box | null, drawn: bool, scale: number, facing?: "left" | "right" | "up" | "down", state?: any}]`, covering everything on screen or story-active. Give props and scenery `kind: "prop"` or `kind: "scenery"`; projections leave them out of a scene's "Present" list.
- `sounds`: `[{id, kind: "music" | "sfx" | "ambience" | "voice", source, position_s, gain}]` audible now.
- `admissible`: assisted mode only, `[any]`. Each entry is one action that would have an effect now.

`LayoutItem` = `{id, kind: "sprite" | "label" | "prompt" | "panel" | "scenery", entity?, box: Box, scale, z: int, alpha, text?, collidable?, feature?}`. Scenery `feature` is one of "door", "spawn" (a declared spawner: ceiling drop, generator, trapdoor), "shutter", "stall", "ledge", "solid", "background". The `entrances` check accepts an `actor_enter` whose sprite touches a screen edge or overlaps a "door" or "spawn" item; a `from` that names an edge ("left edge") must agree with where the sprite appears; any other `from` text is taken as the adapter's explanation unless `entrances_trust_from = false`.

- `Box` = `{x, y, w, h}`, post-origin.
- Boxes are in screen pixels, except `Entity.world`, which is in world units.

`state_hash.hash` is a hex digest of a canonical state dump (sorted keys, floats `%.17g`). The core compares it as an opaque string, so the algorithm is the adapter's choice, but it must be stable across processes and runs.

## Provenance

Every piece of perceived content may say where it comes from. All of it is optional: an adapter that says nothing stays valid, and the content counts as unspecified (never an error).

| source | meaning | example |
|---|---|---|
| `game` | read directly from the running game: its state, its own names, text it draws | the HUD objective "Reach the gate"; an NPC's name from its data |
| `derived` | computed from game state by a rule the adapter states | "The guard is 40 px right of you." (rule: `distance = |x_guard - x_player|`); "touching"; "the door leads somewhere" |
| `authored` | the adapter author's judgement | a place name the game lacks, the phrasing of a hint, a description |

**The rule for adapters: never restate game data, only read it or derive it.** Restated data (a position typed in beside the game's own) drifts from the game, and the `provenance` check flags it.

- **Lines.** `Perception.lines` is `[{source?, text, rule?}]`, the observation split into lines; `rule` is for `derived` lines. `text` stays (the rendered string, for compatibility); when `lines` is present, `text` must be their texts joined with `"\n"`. The core reads `text`; a mismatch is a `gruesight lint` failure and a stderr warning, not a run-ending error.
- **Entities.** `Entity.source` labels the whole entity; `Entity.sources` overrides it per field (`{"name": "authored", "screen": "game"}`). The fields are `kind`, `name`, `world`, `screen`, `facing`, `state`, `story_active`.
- **Ui.** `Ui.sources` is keyed by ui field name: `objective`, `prompts`, `dialogue`, `choices`, `card`, `objective_target`.
- **Events.** `Event.sources` is keyed by `data` field (`{"place": "authored"}`). The core copies it into the trace event (`TraceEvent.sources`, absent when none). Replay does not compare it.

**Strict mode.** `new --strict` / `session --strict` record `Header.strict: true` (absent means false); every later `act` on the run is then strict. `act --strict` makes one call strict on any run. Strict output is what the agent may rely on:

- perception text is rendered from `lines` without the `authored` ones; an adapter that gives no `lines` gets its text plus one line, `note: this adapter declares no provenance; --strict cannot filter its text`;
- `look json` drops authored lines, sets authored optional entity fields (`name`, `screen`, `facing`, `state`, `story_active`) and authored ui fields to null/empty, and omits an entity whose `source` is `authored` with no per-field `sources`;
- authored fields of printed `event` data are omitted;
- `hint:` lines (`hello.hints`) are authored by definition and are not printed.

**Checks.** `provenance` (fail): an entity drawn with a screen box whose `screen` is sourced `game` (`sources.screen`, else `source`) must match its sprite layout item (`entity` = its id) within `[checks] provenance_px` (default 4) in x, y, w and h; a missing sprite fails too. One finding per stretch: "X's game-sourced position (x,y) doesn't match its drawn sprite (x2,y2): restated rather than read?". `provenance_share` (report only): a `game` line that is not found in anything drawn (a layout text item, a ui field, the dialogue; whitespace and case ignored; equal, contained or containing counts as found). Both need `layout`. `checks.json` also gets a top-level `provenance` object, `{lines: {game, derived, authored, unspecified}, entity_fields: {...}, authored_share}`, counted over all samples (no layout needed; a perception without `lines` counts each text line as unspecified), and `check` prints one summary line.

**Projections and judges.** Lines built from an event with an authored data field get a `†` in the screenplay, staging and storyboard (scene headings, entrances, dialogue and so on), authored entity names get one in the staging table, and a footnote "† authored by the adapter, not read from the game" closes the document. Judge `instructions.md` has a "Provenance" paragraph: authored content is the adapter author's words, never evidence of what the game shows. Bundle `perception.jsonl` carries the labels as given.

## Common causes of replay divergence

Replay runs every step again in a fresh adapter process and compares hashes and events, so a game that is deterministic inside one process can still diverge across processes. In every case the cure is to remove a hidden input. Use `gruesight replay` often, and implement `state_dump` (capability `state_dump`) so a mismatch shows which field differs.

| cause | fix |
|---|---|
| **Hash iteration order.** LuaJIT `pairs()` order on string keys changes per process (string-hash randomization), and for table or object keys it follows addresses (ASLR). Python sets and dicts of objects, Go maps and Rust `HashMap` are the same trap. | Iterate sorted keys, or keep an array beside the map. For object-keyed tables (collision shapes, timers, tween handles), stamp each object with a creation id and iterate in id order. Never hash an address or `tostring(table)`. |
| **Wall clock.** `os.time`, `os.clock`, `love.timer.getTime`, `Date.now`. | Derive time from the tick: `t = tick / tick_rate`. |
| **Unseeded or globally seeded RNG.** | Seed from `reset.seed`. Give each system its own stream seeded from `seed` plus a constant, so one more draw in one system does not shift another. |
| **Float accumulation.** `t = t + dt` gives different sums when steps split differently. | Count integer ticks, derive time from them, and use a constant `dt = 1 / tick_rate`. |
| **Frame-rate dependent logic.** Variable `dt`, `getDelta`, clamping against real frame time. | One fixed step per tick, whatever the step size: `step(m)` then `step(n)` equals `step(m+n)`. |
| **Iterating sets or dicts in any language** to emit events or pick "the first" match. | Sort what you emit within a tick and pick by a stable key. Order within a tick is not significant to the core, but it may be to your state. |
| **Reading files that change.** Saves, config, caches, generated assets, logs. | Keep writes in memory, read only files in the pinned snapshot, and start from a fixed state in `reset`. |
| **Audio and clock-driven logic.** Waiting for a sound to end, device callbacks, animations on real time. | Give sounds a length in ticks or drop the dependence, and drive animations from the tick counter. |

Also keep observation pure (`perceive`, `state_hash`, `layout` never advance a clock, RNG or buffer) and keep press edges across step boundaries. The Lua SDK in `sdk/lua` (JSON encoding rules, canonical hash, stdio loop, headless LÖVE kit) is built around these rules; see `sdk/lua/README.md`.

## `gruesight.toml` (in the game's root directory)

```toml
adapter  = ["luajit", "tools/gruesight/adapter.lua"]   # argv, no shell; required
prepare  = ["make", "assets"]                          # argv; optional, run once per pinned snapshot (see Build pinning)
renderer = ["love", ".", "--gruesight-render"]         # argv; optional, same as [renderer] frames = [...]
workdir  = "."        # adapter/renderer working dir, relative to the game dir (default ".")
profile  = "platformer/0"   # optional genre profile (primer on); default: inferred from the flight kinds; "none" turns it off
runs_dir = "runs"     # where runs are written, relative to the game dir (default "runs")
hash_interval = 60    # ticks between periodic state hashes (default 60)

[autoplay]            # optional: per-game defaults for `gruesight autoplay`
interval = "0.1s"     # decision cadence (0.25s if absent); the --interval flag wins
reaction = "50ms"     # observation staleness (0.2s if absent); the --reaction flag wins

[settings]            # passed verbatim as reset.settings and recorded in the trace header
danceAssist = false
```

`[autoplay]` (optional) sets `interval` and `reaction`, durations as in Autoplay (`"0.1s"`, `"100ms"`, bare seconds; a bad value is an error when the file loads). `autoplay` uses them when `--interval`/`--reaction` are not given; the flag always wins, and the resolved cadence is what the run's `autoplay/config.json` segment records (`interval_ticks`, `reaction_ticks`).

`[checks]` (all optional) tunes `gruesight check`: `sample_every` (10 ticks), `teleport_px` (160), `teleport_exempt` (event kinds that excuse a jump), `edge_px` (24, entrances), `entrances_trust_from` (true), `face_fraction` (1/3, overlap), `contrast_min` (4.5), `height_tolerance` (0.25), `ratios` (`[[checks.ratios]]` with `a`, `b`, `min`, `max`: allowed height of `a` / height of `b`, by character name or kind), `dead_walk_px` (2400), `stuck_s` (30), `stuck_bucket_px` (96), `hud_words` (design-note words banned from HUD text, whole words, any case: optional todo tbd placeholder lorem fixme debug wip temp), `key_names` (a prompt made only of these, or single letters/digits, names keys but not what they do), `max_hud_panels` (2, panels on screen at once; a panel inside another does not count), `provenance_px` (4, how far a game-sourced screen box may differ from its drawn sprite).

Unknown keys are an error. `act` and `replay` look for `gruesight.toml` one or two levels above the run dir (the default `<game>/runs/<id>` layout) and no further; otherwise pass `--game <dir>`. **Renderer.** `renderer = [...]` (frames only) or a `[renderer]` table with `frames`, `audio` (argv arrays) and `log` (bool). The core runs the argv with cwd = the (pinned) workdir, replacing `{workdir}` in any element with the absolute workdir, and appends:

- frames: `frames... <run-dir> <ticks> [--sheet] [--log <file>]`, where `<ticks>` is a comma-separated list of ticks (`10,20,30`). It must write `<run-dir>/frames/<tick>.png` for each tick, plus `frames/sheet.png` when `--sheet` is given.
- audio: `audio... <run-dir> <from>-<to> [--log <file>]`. It must write `<run-dir>/audio/<from>-<to>.wav`.
- `log = true` appends `--log <run-dir>/<frames|audio>-render.log` and judges the outcome by that file's last line (`FAILED` means failure), for launchers that lose stdout and the exit status (`open -W -g -n -a love --args`). Otherwise a non-zero exit is failure.

The renderer reads the run (`inputs.jsonl`, the header) to replay it; the core composes sheets, clips and video with ffmpeg.

## Run directory (written by the core)

`<runs_dir>/<run-id>/`. The run's record is its rows in the workspace database. The workspace is the folder `GRUESIGHT_WORKSPACE` names; when the variable is unset it is the game's runs folder (`<runs_dir>/gruesight.db`). The relay and the experiment tools require the variable; `run.id` (one line, 32 hex characters) names the row. The files below are a **projection** of those rows: `inputs.jsonl`, `trace.jsonl`, `hashes.jsonl` and `wall.jsonl` are rewritten whole from the database whenever a process takes the run's engine, and after any call that did not commit. One `act` call (a `;` list of inputs) is one **step**: the core appends the call's records to the files, commits them to the database in one transaction, and only then shows the result, so a step that fails (adapter error, a lost commit) leaves nothing in the record and the run closed `adapter_error`. A death (an event of the standard kind `fail`) ends the step at the end of its hash chunk: the input is cut there and the later inputs of the call are not run. A directory with no `run.id` is a run from before the store: `gruesight import` brings it in, and until then only the read-only commands (`replay`, `recap`, `bundle`, ...) work on it.

- `inputs.jsonl`, the source of truth: one `{buttons, frames}` line per agent step (`input_record.json`). Each line is one run-length-encoded run of held buttons. Replay means `reset` with the header's seed, start and settings, then every line in order.
- `trace.jsonl` (`trace_record.json`):
  - Line 1 is the header: `{type: "header", protocol, game, game_version, git, seed, start, settings, tick_rate, screen, mode, hash_interval, strict?, created, event_kinds, build?, core?, parent?}`. `build` is `{commit, tree?, prefix, snapshot?, paths?, adapter?, prepare?, renderer?}`; see Build pinning. `core` is `{version, sha?}`: the core that recorded the run (`CARGO_PKG_VERSION`; `sha` is the core repo's `git rev-parse HEAD` at build time, `-dirty` appended for uncommitted changes, absent without git). `parent` is `{run, tick}`, set only on runs made by `gruesight fork` (see Fork). `facts` (`["experience", "told"]`, any subset; absent on older runs, which show what they always did) lists the fact channels the run shows the agent, `profile` (`"platformer/0"`) the genre profile whose primer it shows, `auto_advance` the button `autoplay --auto-advance` presses through dialogue (see "Fact channels" below). Runs recorded before `core` existed have none; a header saying `playtrace/1` or `playtrace/0` replays like any other. `event_kinds` copies `hello.event_kinds`, standard mappings included, so the trace reads on its own. Runs recorded before it existed parse with an empty list. `hints` copies `hello.hints` (absent when empty). `turn_based` copies `hello.turn_based` (absent when false).
  - Every later line is an event: `{type: "event", tick, t_ms: int, kind, span, data, sources?}`.
  - Before each step's game events, the core writes `act`: `{tick: <tick before the step>, kind: "act", data: {buttons, frames, tip?}}`. `tip` names a harness hint shown with that step (e.g. `"batch_steps"`: after more than 10 consecutive buttonless 1–2 frame steps, `act` reminds the agent that the game is frozen between commands and `wait N` advances N ticks at once).
  - `run_end` closes the run, with data `{reason: "goal_reached" | "lost" | "tick_budget" | "step_budget" | "player_stuck" | "quit" | "closed_by_harness" | "adapter_error" | "turn_cap", message?, attempted?: {buttons, frames}}`. Since the run store, the file is a projection of the workspace database: `run_end` is derived from the run's end reason (the store's `adapter_failed` is written `adapter_error`, and `message` and `attempted` are null).
  - `decision` and `goal` (autoplay only, see Autoplay) are core kinds too, written at the tick of the decision or goal.
  - A closed run can be replayed but not continued.
- Replay also compares each tick's game events with the trace, as a multiset.
- `snapshot/` (only for runs made with `--allow-dirty`): a copy of the game's working tree (tracked plus untracked-not-ignored files) at creation.

**Fetched games.** `gruesight adapter fetch <game>` makes a game out of `adapters/<game>/adapter.toml`: `upstream` at `commit`, plus every other file in that folder and the `[sdk]` files from `sdk/`, committed on top with a fixed author and date. Adapters only add files: a file that upstream already has is refused. The manifest's `tree` is the git tree hash of that combined tree and **is the build pin**: fetch computes it and fails, leaving nothing behind, when it differs (`--repin` writes a new one). `gruesight adapter check [game]` makes the same comparison from upstream's file list alone, for every adapter in seconds, without downloading the game's files or building; run it after editing `adapters/` or `sdk/`. `move-checks.json` is copied beside the game but left out of the tree, so adding a check does not change the build. The optional `[needs]` table says what a machine must have to build and play the game, and `gruesight doctor` checks it for every adapter: `programs` (on the PATH), `libraries` (names `pkg-config` knows), `brew` and `apt` (the packages that provide them), and `data = { env, default, file }` for game data that the user supplies (the variable naming its folder, the folder without it, a file that must be in it). It is not part of the tree either, so editing it needs no `--repin`. The same manifest and files give the same commit and tree on any machine, so `header.build` names a build that can be fetched again; a run pinned to an older tree needs the game folder that made it (or a fetch from that version of `adapters/` and `sdk/`). Runs recorded in the earlier per-game forks keep replaying from those forks.

**Build pinning.** At creation the core finds the git repo holding the adapter workdir (a gitignored workdir counts as no repo). `header.build.commit` is the full sha of HEAD, `tree` its git tree hash (absent for a dirty snapshot and older runs), `prefix` the workdir relative to the repo root (`git rev-parse --show-prefix`: `""` or `"sub/dir/"`). A clean tree (no tracked changes, no untracked non-ignored files) is pinned to HEAD; a dirty tree is refused unless `--allow-dirty`, which copies it into `<run>/snapshot/` and sets `build.snapshot = "snapshot"`. Outside git, `build` is absent and the live tree is used. The adapter, and the renderer's `{workdir}`, then run from `<snapshot root>/<prefix>`, where the root is `<run>/snapshot` or the commit's read-only extract (`git archive`) at `<cache>/<repo dir name>/<commit>/` (cache: `$GRUESIGHT_CACHE`, else `$XDG_CACHE_HOME/gruesight`, else `$HOME/.cache/gruesight`; extracted on demand if missing, an error if the commit is gone from the repo). The config's `workdir` is ignored for pinned runs. **The command lines are pinned too:** `build.adapter`, `build.prepare` and `build.renderer` (`{frames?, audio?, log?}`) record the argv in effect at creation, and a pinned run uses those, not the live `gruesight.toml`, for replay, `act`, `prepare` and the renderer (so editing `adapter` later cannot change how an old run replays). A run without `build.adapter` (recorded before argv pinning) falls back to the live file; `replay --against-head` always uses the live file. Gitignored, LFS and generated files are not in a snapshot, so: (1) at creation, every adapter or renderer argv element that is a relative path (contains `/` or ends in `.lua .py .js .mjs .cjs .sh .rb`) and exists in the live workdir must exist in the snapshot, else `new` fails (message names it and suggests `git check-ignore -v`); ignored files in the adapter's directories get a stderr warning (up to 10 listed; the runs dir is exempt); (2) an optional top-level `prepare = ["cmd", "args"...]` in `gruesight.toml` runs once per snapshot right after extraction (cwd = snapshot workdir, before it is made read-only; also in `--allow-dirty` run snapshots) to generate such files, and a failure removes the half-made snapshot and reports the output tail. A `.gruesight-prepared` file in the snapshot root records that it ran, and the cache dir name is `<commit>-<8 hex of fnv(prepare)>` (just `<commit>` without `prepare`), so changing `prepare` re-extracts. Subdirectory games use a scoped cache key covering the workdir, all extracted paths and the prepare command. Older ambiguous extracts are rebuilt under a scoped key when the commit is available. Cached snapshots hold only the workdir subtree (`git archive <commit> -- <prefix>`), unchanged files are hard-linked to the most recently used other snapshot of the same repo, and each snapshot root has a `.gruesight-last-used` file touched on every use. `gruesight cache list` and `gruesight cache prune [--keep N (default 3 per repo)] [--older-than DAYS] [--dry-run]` manage the cache. `replay --against-head` skips pinning and runs the live tree; any divergence or adapter failure prints `REGRESSION: ...` to stdout and exits 1.
- On a hash mismatch, replay (`gruesight replay`, and every command that resumes a run) prints the first differing field when the adapter has the `state_dump` capability: it replays twice in two fresh processes to the mismatching tick and compares their dumps. If the two replays disagree, the adapter is nondeterministic and the first differing dump line is shown; if they agree, the recording came from a different build or a nondeterministic run. `replay --diff` runs that comparison at the end of a good run too. Dumps are never stored in the run.
- `wall.jsonl` (optional, written by every act): `{tick, frames, wall_start, wall_end, command?, agent_session?}`, one line per recorded step. `tick` is the tick before the step (the `act` event's tick), times are RFC 3339 UTC with milliseconds, `command` is the invoking command line, `agent_session` the `CLAUDE_CODE_SESSION_ID` of the invoking process. Wall time never enters `trace.jsonl`, so replay and hashes ignore it.
- `agent.jsonl` (optional, from `gruesight agent-ingest`): one `AgentEvent` per line (`schema/agent_event.json`), agent telemetry metadata sorted by wall time. `tool_call` events carry `acts`, the ticks of the `wall.jsonl` acts inside them. Never holds prompt, thinking or tool-output text; reply text only with `--keep-replies`.
- `header.agent` (optional): `{source: "claude-code", session_id, transcript?}`, set when the run was created with `CLAUDE_CODE_SESSION_ID`; `transcript` is a path only. It names the session that created the run (the "creator"). The session that played is the `agent_session` in `wall.jsonl` (the "player"; an orchestrator's forks differ); `agent-ingest` and `agent-timeline` list each distinct player session with its transcript path (found by file name `<config dir>/projects/*/<session>.jsonl`, never opened). Players are derived on read and never written to `trace.jsonl`.
- `hashes.jsonl`: `{tick, hash}` lines (`hash_record.json`). The core writes one at tick 0, at every multiple of `hash_interval`, and at the last tick of every committed step. Reads (`look`, `hash`, `layout`, `help`) write nothing. Replay splits steps at exactly these ticks and must reproduce every hash.
- `bundles/`, `reviews/`: evidence bundles and judge output (later milestones).

## Evidence bundles

`gruesight bundle <run> <from>-<to> [--frames-every N | --frames-at-events] [--audio] [--video] [--game DIR]` writes `<run>/bundles/<from>-<to>/` (an existing bundle is replaced, only once the new one is complete) and prints that path. A judge reads one folder:

- `manifest.json` (`bundle_manifest.json`): `{run, game, game_version, git, seed, start, mode, tick_rate, from, to, from_s, to_s, created, files, sampled_ticks, notes}`. Each file is `{path, kind: "trace" | "perception" | "layout" | "checks" | "frame" | "audio" | "video", tick? (frames), ticks? [from, to] (audio, video), bytes, description}`, with `path` relative to the bundle. The manifest does not list itself. `notes` says what is missing or odd (no `checks.json` yet, a clamped range, a video without sound).
- `trace.jsonl`: the header line plus every trace event with `from <= tick <= to`, in file order.
- `perception.jsonl`, `layout.jsonl`: one `Perception` / `LayoutResponse` per sampled tick, from one replay (`layout.jsonl` only if the adapter has the capability). Sampled ticks are the frame ticks if frames were requested, else `from`, `to` and every standard-event tick in range.
- `checks.json`: the run's findings with a tick in range (each check's name, description, status, severity), only checks that have some. Absent, with a note, until `gruesight check` has run.
- `frames/<tick>.png`: `--frames-every N` renders ticks `from..=to` step N. `--frames-at-events` renders `from`, `to` and every standard-event tick. They come from the `[renderer] frames` plugin.
- `audio.wav` (`--audio`): the `[renderer] audio` plugin's audio for the range.
- `video.mp4` (`--video`): frames every N ticks (default 2, so 30 fps at 60 Hz) joined by `ffmpeg` (a plugin: it must be on PATH), with the audio if `[renderer] audio` exists.

`to` past the end of the run is clamped (with a note); `from` past it is an error.

## Judges

A judge is a plugin: `gruesight judge` runs `cmd... <input-dir> <review-out-path>` with cwd = `<input-dir>` and env `GRUESIGHT_JUDGE_MODEL` (the configured model, may be unset) and `GRUESIGHT_REVIEW_INDEX` (1..k). The plugin writes ONE JSON object (a `Review`) to the out path and exits 0; the core validates it (`schema/review.json`).

`<input-dir>` holds `instructions.md` (the complete prompt: rubric, evidence rules, output contract), `rubric.toml`, `projection.md`, `review.schema.json`, `context.json` (`{aspect, rubric_version, run, range: [a, b], judge: {name, model}, caps_in_range: [...]}`) and `bundle/` (`manifest.json`, `trace.jsonl`, `perception.jsonl`, `layout.jsonl`, and when present `checks.json`, `frames/*.png`, `audio.wav`, `video.mp4`).

Review fields: `aspect`, `rubric_version`, `judge {name, model}`, `run`, `range`, `defects`, `strengths`, `score`, `verdict`, `summary`. Rules:

- List `defects` before `score` (the model reasons before it scores).
- Each defect needs a verbatim `quote` or an `evidence_ref` (a path inside the input folder), plus `severity` (`minor | major | critical`); `tick` is optional.
- `score` is an integer 1-5 against the rubric anchors, or `"not_assessable"` when the evidence cannot decide.
- The core caps the score at 3 when a rubric's `caps` checks fail in range, and records the original in `capped: {judge_score, checks}`. Judges do not set `capped`.

Rubric TOML (`rubrics/<aspect>.toml` in the core; a game overrides it with `<game>/rubrics/<aspect>.toml`): `aspect`, `version`, `title`, `question`, `projection` (which projection to feed the judge), `caps` (check names whose failure in range caps the score at 3), `not_assessable` (when to answer `"not_assessable"`), `look_for` (list of things to check), and an `[anchors]` table with `"1"`, `"3"` and `"5"` descriptions.

Judges are declared in `gruesight.toml`; `cmd` is argv (no shell), `model` becomes `GRUESIGHT_JUDGE_MODEL`:

```toml
[judges.claude]
cmd = ["python3", "/path/to/gruesight/judges/cli_judge.py", "claude"]
model = "claude-opus-5-5"
[judges.codex]
cmd = ["python3", ".../judges/cli_judge.py", "codex"]
[judges.openrouter]
cmd = ["python3", ".../judges/openrouter.py"]
model = "qwen/qwen3-235b-a22b"   # any OpenRouter model id; key from OPENROUTER_API_KEY
```

Bundled plugins (Python 3 stdlib only, in `judges/`): `cli_judge.py <claude|codex> [extra cli args]` runs the CLI with the prompt on stdin (claude may `Read` bundle files and frames; codex runs read-only), `openrouter.py` posts the prompt as text. Both take the first balanced JSON object with an `aspect` key from the reply, fill missing `aspect`/`rubric_version`/`run`/`range`/`judge` from `context.json`, write the keys in schema order, and on failure save the raw reply to `<out>.model.txt` and exit 1. `python3 judges/common.py --self-test` checks the helpers.

## Fork

`gruesight fork <run> --at <tick> [--out DIR] [--game DIR]` cuts a run at a tick into a new run dir (default: next to the parent, `<parent>-fork<tick>`; `--out` must not exist) and prints `run <dir>`. Tick 0 is allowed (just the opening); a tick past the parent's last tick is an error and leaves nothing behind.

- The header is the parent's with `parent: {run, tick}` added (`run` is the parent's directory name; a fork of a fork names only its immediate parent). `created`, `core`, and `build` (including a dirty run's `snapshot/`, which is copied) are copied unchanged. `agent` is not copied: it is set from the forking process's `CLAUDE_CODE_SESSION_ID`, the same way `new` does, or absent when unset, so a fork made by an orchestrator names the orchestrator (the header's "creator"), never the parent's creator.
- `inputs.jsonl` holds the parent's inputs up to the tick. An input line that straddles the tick is cut to end there: steps are split-invariant, so the shorter step reaches the same state. The straddling `act` event's `frames` is cut the same way (and its `until`, which names a stop beyond the tick, is dropped).
- `trace.jsonl` holds game events at ticks up to and including the tick, `act` events that start before it, and `decision` / `goal` events at ticks before it (a decision at the tick itself is dropped: its interval is not in the fork). `run_end` is never copied: the fork is left open, like a run after `new`, so `act` and `autoplay` can continue it.
- `hashes.jsonl` holds the parent's hashes up to the tick; the fork's own replay adds one at the tick when the parent had none.
- Not copied: `wall.jsonl`, `agent.jsonl`, `bundles/`, `reviews/`, `checks.json`. `autoplay/config.json` is copied with only the segments that start before the tick (so a forked autoplay run still exports); the plugin input/output files are not, the kept plugin scripts are.
- The fork is replayed (hashes and events verified) before the command returns; a fork that does not replay is deleted and reported.

## Autoplay

### Planner review requests and delegation measurements

A planner may add `review_after_ticks` (a positive integer) to its reply. The harness requests a review at the first decision boundary at or after that tick offset, recording trigger `requested`. An earlier game-triggered review replaces the outstanding request. A new segment clears it. Without this field the usual event and periodic triggers apply. A planner may also return `controller_instructions`, a nonnegative integer counting the low-level instructions in its goal according to the experiment's declared rubric. Both fields are copied to the goal event. The segment in `autoplay/config.json` identifies the planner name, model, trigger settings and policy model.

`gruesight score RUN [--goal 'kind[key=value]'] [--progress kind] [--budget-ticks N] [--game GAME]` returns one JSON object with schema `gruesight.score/1`. Without `--goal` the run is scored by its own `[store] goal`, `lose` and `tick_budget`. It verifies the ordinary replay and final hash before scoring. Fork scores start after the parent tick. The budget counts game ticks from that checkpoint, inclusive at the deadline. A standard kind must map to an event the game declares. The result includes the first goal tick, ticks to goal, mapped fail events, intermediate milestones, decisions, invalid or failed decisions, average decision latency, planner calls, reported controller instructions and milestones between planner calls. Decisions at T govern input after T. A missing instruction annotation yields a null total. The goal status is `reached`, `lost` (the run's own losing event came first, or on the same tick), `budget_exhausted`, `closed_without_goal` or `in_progress`. All valid scores exit zero, including misses. An adapter failure or replay divergence exits nonzero. Planner annotations and latency are recorded telemetry. Only game outcomes and state hashes are replay-verified.

`gruesight autoplay <game-dir|run-dir> --policy NAME [--planner NAME] [--keep-invalid-raw] [--interval 0.25s] [--reaction 0.2s] (defaults: `[autoplay]` in gruesight.toml, else these) [--window 8] [--summarize-at 6000] [--planner-on scene,objective,stuck] [--planner-every 5s] [--planner-min-gap 3s] [--max-time 60s] [--action-space buttons|combos] [--exclude-buttons a,b] [--allow-menu-buttons] [--combo 2] [--game DIR]` (plus `--seed --start --mode --strict --allow-dirty` for a new run). A game dir (has `gruesight.toml`) creates a run like `new`; a run dir resumes it (refused when closed). Durations are `0.25s`, `250ms`, `5s` or bare seconds. Plugins are declared like judges, `cmd` argv plus optional `model` (passed as `GRUESIGHT_MODEL`); an unknown name fails before any run is created:

```toml
[policies.fast]
cmd = ["python3", ".../policy.py"]
model = "llama3.2"
[planners.smart]
cmd = ["python3", ".../planner.py"]
```

**Action space.** `--action-space buttons` (default) mirrors the game controller; `--action-space combos` is the closed enum below, unchanged. Runs whose `autoplay/config.json` segments lack `action_space` are combos.
- *Allowed buttons* = `hello.buttons` minus `--exclude-buttons a,b` (unknown names are an error) minus, unless `--allow-menu-buttons`, the menu buttons `start`, `select`, `pause`, `menu` (a policy that opens a pause menu can get stuck in it; `confirm` and `interact` are never masked, dialogue needs them). The final list is recorded as `buttons` in the config segment, next to `action_space` (`"buttons"` | `"combos"`; combos segments list the whole of `hello.buttons`).
- Each decision is one yes/no per allowed button: "hold this button for the next interval?". All-no is the no-op. There is no `keep`: answering the same again keeps holding, releasing is answering no once. Each decision is one `step` of the held set (split at the reaction point like any action), and `inputs.jsonl` records the held buttons per step, so consecutive identical held sets are one continuous hold (an adapter sees no release and press between them).
- Applied set: the policy's raw answers are `hold`; the applied set is `held` (and `buttons`) after two harness rules: opposite directions cancel (left+right both dropped, up+down both dropped, because games resolve them differently), and, for an invalid or failed answer, only the d-pad buttons (`up`/`down`/`left`/`right` in the allowed list) of the last hold carry on, everything else (jump, attack) is released.
- No analog axes. If an adapter ever declares axes, ask for them with the System One `score` question type.
- Policy input: `{tick, t_s, goal, summary, deltas, observation, buttons: [allowed], held: [held during the previous interval]}`; no `actions` and no `last_action`. Output: `{"hold": {<button>: bool, ...}, "probabilities"?: {<button>: p_hold}, "confidence"?: number}`. Every allowed button is required and unknown keys are not allowed; a missing or unknown key, or a non-boolean, makes the decision invalid (counted like any invalid answer). `probabilities` is valid when its keys are exactly the allowed buttons and each value is in [0, 1]; otherwise it is dropped with one stderr warning and the action kept. With a valid vector the core records `confidence` = MIN over buttons of p(chosen answer of the raw `hold`), where p(chosen) is `p_hold` if held and `1 - p_hold` if not (our documented choice: it flags the least certain button and, unlike the product, does not shrink with the number of buttons; the product or entropy can be derived from the stored vector). A policy's own `confidence` is used only without a valid vector (same range rule as combos).
- `decision` event in buttons mode: `{action (the applied held set joined "+", "none" if empty), hold, held, buttons (= held), probabilities?, confidence?, ...}`.

**Action enum (combos).** `none`, `keep` (repeat the last applied action; initially `none`), each button of `hello.buttons`, and every combination of 2..=`--combo` buttons joined with `+` in `hello.buttons` order. Anything else a policy returns is invalid and treated as `keep`.

**Loop** (game time only). `interval` = round(interval x tick_rate) frames (>= 1); `reaction` = round(reaction x tick_rate), clamped below `interval`. Until `--max-time` game seconds have passed (so ceil(max_time / interval) decisions), at the decision tick T: (1) if a planner is set and a trigger fires, call it with the current perception; (2) call the policy with the observation as of T - reaction (the first decision has only T); (3) validate and apply the action: step `interval - reaction` frames, perceive (the stale observation for the next decision), step `reaction` frames. These are ordinary `step`s (inputs.jsonl, hashes, `act` events), so replay is unchanged; split-invariance makes the stale observation exact. A run that closes (adapter error) ends the loop with that error.

**Planner triggers**, first match wins: `start`; `scene` (a standard scene event since the last call); `objective` (a standard objective event or a changed `ui.objective`); `stuck` (the player, kind `lead`/`player`, stays in one `[checks] stuck_bucket_px` bucket with no standard event or open dialogue for `[checks] stuck_s` game seconds); `summarize` (the deltas added since the last call exceed `--summarize-at` estimated tokens, chars/4; always on); `every` (`--planner-every` since the last call, 0 = never). **Gap:** after any planner call, `summarize` and `every` are suppressed until `--planner-min-gap` game seconds (default 3s) have passed, so a verbose adapter cannot trigger a call every couple of seconds; `scene`, `objective` and `stuck` bypass the gap and fire immediately.

**Deltas** (core-generated, one per interval, the last `--window` kept): `{tick, lines?: {added, removed}, entities?: {appeared, disappeared, moved}, ui?: [..], events?: [..]}`. Lines are perception `lines` text, else `text` split on newlines; `moved` is a screen move over 8 px ("Guard moved left 32px"); `ui` lists objective, dialogue and prompt changes; `events` are game events in the interval as short `kind data` strings. Under `--strict` everything is strict-filtered.

**Plugin contract.** Per call the core writes `<run>/autoplay/<policy|planner>-input.json` (overwritten each call, so the last one stays for debugging) and runs `cmd... <input.json> <output.json>` with cwd = the run dir; output must be written to the second path (the core deletes any stale one first).
- Policy input (combos): `{tick, t_s, goal, summary, deltas, observation: {tick, text, ui}, actions: [..], last_action}` (built by one function in the core, which `export-imitation` reuses). Output: `{"action": "<enum>", "confidence"?: number, "probabilities"?: {action: number}}`; nothing else is read. `confidence` is the policy's own confidence in the action, a number in 0..=1 (bounds included). A value outside that range or not a number is treated as absent with a warning on stderr; it never makes the action invalid. `probabilities` is the policy's distribution over allowed actions: an object of finite numbers in 0..=1 whose keys are all allowed actions and that sums to 1 +/- 0.05 (it need not list every action). Anything else is dropped with one stderr warning for that decision and never makes the action invalid. When a valid vector comes with a valid action, the recorded `confidence` is always `probabilities[action]` (0 if unlisted), overriding the policy's own `confidence`; an invalid action records no vector.
- Planner input: `{tick, t_s, trigger, goal, summary, observation: {tick, text, ui} (current), deltas, recent_decisions: [{tick, action}] (last 20, the applied action), hints}` (`hints` empty under `--strict`). Output: `{"goal": string, "summary"?: string}`; `summary` replaces the previous one when present.
- A failed (non-zero exit, no output, bad JSON) or invalid (policy: not in the enum) call is recorded and never stops the loop: the policy's action becomes `keep`, the planner's goal stays. 20 consecutive failures of one plugin abort with an error (the run stays open and detaches).

**Trace.** Core kinds `decision` and `goal` (reserved: an adapter declaring either is rejected; replay ignores core kinds). `decision` at tick T: `{action, buttons, latency_ms, policy, confidence?, probabilities?, invalid?, invalid_len?, invalid_raw?, error?}` (`action` is what the policy chose, `buttons` what was held). An invalid policy reply (not JSON, or an `action` outside the enum) is recorded as `invalid: true` and `invalid_len`, the length in characters of the trimmed raw reply; the reply text itself (`invalid_raw`, truncated to 500 characters) is stored only with `--keep-invalid-raw`, because a reasoning model's reply can contain its thinking. Runs recorded before this have `invalid_raw` and no `invalid`; both are read as invalid. `goal` at tick T, written before that tick's decision: `{text, summary?, trigger, latency_ms, planner, error?}` (`text` is the goal in force; on error the previous one). The gameplay projection adds "Decisions per challenge" (decisions between each `attempt` and its `success`/`fail`, plus decisions outside any; a `fail` for a challenge with no `attempt` seen opens an inferred bracket, marked "(inferred)", that runs to its `success` or the end of the run; `export-imitation` uses the same brackets) and logs goal changes; the timeline lists both kinds. At the end the command prints decisions, invalid and error counts, planner calls by trigger, game time covered, wall time and mean latencies, then detaches like `act`.

### Imitation export

`gruesight export-imitation <run>... --out DIR [--mode M] [--game DIR] [--include-invalid]` writes `DIR/examples.jsonl` and `DIR/manifest.json`. Each line is an `ImitationExample` (`schema/imitation_example.json`). Autoplay runs (any `decision` event) give one example per decision; other runs one per `act`. Strict runs export strict-filtered observations. Experimental: the shape may still change.

**Autoplay examples are the policy's input.** Buttons mode: instead of `actions` and `last_action`, an example carries `allowed_buttons` (the input's `buttons`) and `held_before` (the input's `held`: the previous decision's applied set, empty for an invocation's first); the answer is `held` (a list, in `hello.buttons` order; same as `buttons`), `action` is it joined with "+" or `none` (the format act examples use), and `probabilities` are `p_hold` per button with `confidence` the MIN described in Autoplay. Combos examples are unchanged. `export-imitation` does not store observations; it replays the run and rebuilds each policy input with the same function `autoplay` builds it with. So these fields equal the policy input the policy was given at that decision (`autoplay/policy-input.json` is the last one): `tick`, `t_s`, `goal`, `summary`, `deltas`, `actions`, `last_action`, and `observation`'s `tick`, `text` and `ui`. Per field:
- `goal`, `summary`: from the latest `goal` event of the same autoplay invocation at or before the tick; `""` when there is none (never null, as the policy saw `""`).
- `deltas`: the window of observation deltas (`--window` of that invocation), rebuilt from replayed observations and the game events (in the adapter's order) between them. `last_action`: the previous decision's applied action in the same invocation, `none` for the first.
- `observation`: the perception at the decision tick minus the reaction (the first decision of an invocation: at the tick itself). It also carries `lines`, the perception's lines with their `source` and `rule` (strict-filtered on strict runs; absent when the adapter reports no `lines`), so training can drop authored text. `text` is the join of `lines` and the policy saw `text` only.
- `action` is what the policy emitted: an entry of `actions`, `keep` included (the enum is not changed); `buttons` is what was applied (`keep` resolved to the last applied action). A policy answer that was invalid, or a policy error, is recorded as `keep`; those decisions are skipped unless `--include-invalid`, which exports them with `invalid: true`.
- `confidence` is the policy's, from the `decision` event, when it gave a valid one. `probabilities` is copied from the `decision` event when present (a stored vector gives entropy or a top-two margin without re-running); then `confidence == probabilities[action]`.
- `outcome` is the game event kinds in the next interval (short horizon, kept as is).
- `challenge` (every example; null outside any bracket): the enclosing challenge bracket, the same one the gameplay projection counts in "Decisions per challenge" (one shared implementation): `{name, start_tick, inferred, result, end_tick?, retries}`. A bracket runs from a standard `attempt` to its `success` or `fail`, or, with `inferred: true`, from a `fail` with no `attempt` seen for that challenge to its `success` or the end of the run. An example is inside when `start_tick <= tick < end_tick` (an act's `tick` is the tick before its step; an `attempt` or `fail` that the act itself produces is not yet known). `result` is `success` (closed by `success`), `fail` (closed by a `fail`), `superseded` (a new `attempt` replaced it with no `success`/`fail` in between; an inferred bracket closed by another challenge's `fail` is also `superseded`), or `unresolved` (open at the end of the run, `end_tick` absent). `retries` counts later brackets of the same challenge in the run, so a `fail` with `retries: 2` was retried twice (those later brackets carry their own results). Needs the adapter to map `attempt`/`success`/`fail`; without them `challenge` is always null.
- `provenance` (every example): `{policy?, model?, build_commit?, core?, mode, strict, seed, start, parent?}`. `policy` is the `decision` event's policy name and `model` the policy's `model` setting recorded in the autoplay config segment (both autoplay only; `model` is absent for segments written before it was recorded or plugins without one). `build_commit` is `header.build.commit` (absent on unpinned runs), `core` the header's `{version, sha?}` (absent on runs recorded before it existed). `mode` is the perception mode of `observation` (the export's `--mode`, else the run's), `strict` whether the observation is strict-filtered, `seed` and `start` the run's, and `parent` the header's `{run, tick}` on forked runs.
- The per-invocation parameters (reaction, interval, strict, actions, window) come from `<run>/autoplay/config.json`: `{segments: [{from_tick, interval_ticks, reaction_ticks, action_space?, buttons?, combo, strict, actions, window?, policy?, model?}]}` (`action_space` absent = combos), one segment per invocation, written by `autoplay`. Segments written before `window` existed export with window 8 (the CLI default), which is wrong for a run made with another `--window`.

**Act examples** (runs without decisions): one per `act`, the perception at its tick, `goal`/`summary` null, `frames` set, `action` the buttons joined `+` (`none` if empty), `buttons`, `outcome` the kinds within its frames.

Each run is replayed once. `--mode` overrides the observation mode, in which case an autoplay example's observation is not what the policy saw.

## Fact channels (experimental)

Additive within v1; old adapters and old runs are unchanged.

- **`told: ` prefix.** An adapter tags text that says how the world responds (speeds, jump heights, rules) with the exact, case-sensitive prefix `told: ` on a `hello.hints` string or on a perception line's `rule` (`simulated: ` is reserved for oracle text). The core shows such text only with the told channel on (assisted without `--strict` by default; `--facts told|experience|none` overrides) in `new`/`session` hints, perception text and lines, the autoplay policy and planner input (`hints`) and `export-imitation`. `Header.hints` keeps the strings as sent. `lint` warns on near misses and on untagged hints with a number next to a unit or physics word.
- **Experimental event kinds** `takeoff`, `apex`, `land` (declared without a `standard` mapping): integer tenths of a tile (centre anchor, y down; integer arithmetic only) with integer `flight` ids (events with non-integer `flight` or missing `takeoff` `x`/`y` are skipped). Payloads: `takeoff` `{flight: int, x: int, y: int, cause: "jump"|"fall"|"other"}`; `apex` `{flight: int, x: int, y: int, at_tick: uint}`; `land` `{flight: int, x: int, y: int, hp_lost?: int}` (`hp_lost` defaults to `0` when omitted). Stamping rules: `takeoff` on the first unsupported tick (or tick 0 with `cause: "other"` if spawning airborne); `apex` by position (never `vy` sign), stamped at the detection tick (`at_tick + 1`, the first strictly worse tick, or the flight's end tick if it lands/re-jumps at apex); `land` on the first supported tick; per-tick total order `land, takeoff, apex` (ties by `flight`); detector state (`prev_supported`, `airborne`, `flight`, `best_pos`, `best_tick`) is reset in `reset` and included in `state_hash` and `state_dump`. They are never printed as `event` lines and are excluded from the stuck trigger, checks (`b.std` activity, sample ticks), gameplay and timeline projections, deltas and `outcome`. A replay whose recorded header does not declare one of them ignores it and counts it as added.
- **EXPERIENCE lines** (`experience-text/0`): derived lines appended to the observation's `lines` (rule `experience-text/0`) with `text` recomputed, from the run's own events, `inputs.jsonl`, the `decision` events and the segments' `interval_ticks`, at the observation tick. The same builder serves live play and `export-imitation`.
- **Config segment** (`autoplay/config.json`) gains `facts`, `experience_renderer`, `notes` (`planner|both`), `notes_snapshot: {n, sha256}`, `auto_advance`, `policy_cmd` and `planner.cmd`: the plugin's command, with each script file in it (`.py`, `.js`, `.mjs`, `.ts`, `.sh`, `.rb`) named by the copy kept in `autoplay/plugins/<first 12 of its sha256>-<name>`. A plugin builds its model's prompt itself, so that copy and the replayed state give back every question asked. Files a script imports are not copied; keys belong in the environment, not in `cmd`. `decision`/`goal` events gain `notes: {n, sha256}` when the plugin was shown NOTES. An `act` made by the harness (`--auto-advance`) has `data.source: "harness"`.
- **Plugin inputs**: the policy input gains `primer: {src: "profile", text}` (the profile has one) and `notes` (a NOTES block, with `--notes=both`); the planner input's `observation` carries the EXPERIENCE lines and it gains `notes`; the planner may answer `{"goal", "summary"?, "note"?}`.
- **Notebook**: `<runs_dir>/notebook.jsonl`, entries `{id, fact, evidence: [{run, tick, event_ids}], by, created, build, writer: {mode, strict, facts}, replaces?, retracted?, claim?: {key, tenths}}` (`retracted` and `claim` only in notes made before 2026-12-30); see [docs/reference.md](docs/reference.md#notebook), "Notebook".
- `ImitationExample` gains `primer` and `provenance.facts`; autoplay examples whose NOTES snapshot is missing are left out.

## Plugins

Everything outside the core runs as a subprocess and talks through files: ffmpeg, autoplay policies and planners, and judges such as an Inspect AI task, Codex CLI, OpenRouter or Claude. A plugin reads a bundle directory and writes JSON matching a published schema.

### Shared plugin files (`--plugins`)

`autoplay` and `judge` (the commands that resolve `[policies.*]`, `[planners.*]` and `[judges.*]`) accept `--plugins <file.toml>`, defaulting to env `GRUESIGHT_PLUGINS` (an empty value counts as unset). The file holds only those three tables, in the same format as `gruesight.toml` (any other key is an error), so one file can carry player configs shared by many games. Its entries are merged with the game's; a name defined in both is an error naming it (`[policies.kev] is defined in both ...`). Plugins always run with cwd = the run dir, so a relative `cmd` in `gruesight.toml` is relative to the run dir (use absolute paths there). In a plugins file, each `cmd` element that is relative and names an existing file under the plugin file's directory (such as `ollama_policy.py` or `../judges/cli_judge.py`) is made absolute against that directory, so the file works from any cwd. Other elements (`python3`, `claude`, flags) are left alone. `gruesight` ships `plugins/players.toml` for use as `--plugins plugins/players.toml`.

## MCP player server (experimental)

`gruesight mcp --run RUN [--game G] [--notebook NB] [--notes-mode both|planner] [--experience-since-fork] [--strict] [--facts F]` serves one run's player tools over stdio MCP (`src/mcp.rs`; the tools live in `src/player.rs`, shared with the built-in tool loop; the step contract is `src/connector.rs`). The flags are the connector's own (launchers may also bind the run, game and notebook through `GRUESIGHT_*` environment variables); the player never passes a run or game.

- Tools: `step {action}`, `look {}` and `help {}` always (the reflect role has none of them); `list_notes {}` only with `--notebook` (which needs `--game`), and with it, when the role may write, `save_note {text}` and `replace_note {id, text}`. The reflect role has the same three. No tool has an optional argument, so a provider's strict mode changes nothing about them. A player writes only the text: gruesight adds the run, the tick, the last events, the level and room and the source. The shell has the same three under the same names: `gruesight save-note TEXT`, `gruesight replace-note ID TEXT` and `gruesight list-notes`, each with `--run RUN` (default `GRUESIGHT_RUN`). Runs made before 2026-12-30 record the older names: `note` for `save_note`, `notes` for `list_notes`. `step` sends one action (the grammar: `press <button> [times]`, `hold <button>... <ticks>`, `wait`, `wait-until`; several joined by `;`); `look` and `help` change nothing, so they are safe to repeat; a read or a lone `quit` sent as a `step` is a usage error. Input schemas are objects with `additionalProperties: false`. Descriptions use `<button>`; the real button names are in `help` (design section 11).
- `step`, `look` and `help` talk to the run's daemon directly (`src/daemon/`'s socket protocol), never through a `gruesight act` subprocess. The connector keeps four things in memory: `head`, `pending` (the last receipt and the id of the request that carried it), `unseen`, and the last 64 cancelled request ids. The daemon knows nothing of them. Every `step` sends `prior_seq = head`; the daemon looks the step up at `prior_seq + 1` first, so sending the same request again is always safe.
- When the player has seen a result (design D7(c)): a reply that carries a receipt makes it pending, `unseen` if a `notifications/cancelled` names that request (before the reply went out, or later: rmcp dispatches a cancel for an answered request to `on_cancelled` too). A new connector on a run with steps starts with the last receipt pending and unseen. While `unseen`: a `step` with the same normalised action returns the pending receipt and sends nothing; a different `step` is `error[unseen_result]` with the receipt below it, nothing runs; `look` returns the receipt's text and then the current view. Each of those replies is the new pending one.
- A receipt shown again for the same action (after a restart, a resume or a cancellation) is the EARLIER result, not a second execution; the text does not say "did not run again" (a known, accepted limit: the plan chose not to add that line). A connector on a forked run, which has played nothing, starts with no pending receipt whatever the store's `last` says.
- Ordering: `on_cancelled` only sets a flag (no `.await`, no I/O) and the runtime is current-thread, so a cancellation delivered just before a call is handled before the call reads the flag; each call also yields once first. `cancel_then_next_call_is_ordered` writes both in one stdio write.
- Socket errors: if a request gets no reply (broken socket, or no answer within the connector's wait), the connector starts a daemon if none answers (`daemon start`, which waits for a holder) and sends the SAME request once more; only then is the answer `error[daemon_unreachable]` (nothing was lost; send the step again). A reply of `head_moved` or `stale_sequence` (another session stepped) makes the store's last receipt pending and unseen, and the answer is `error[run_changed]`. `run_closed` from the daemon is `error[run_failed]` when its `end_reason` is `adapter_failed` and `error[run_closed]` otherwise, either with the last receipt's text below.
- Timeouts nest, computed in one function (`connector::timeouts`): the run's `step_deadline_secs` + `rebuild_secs` < the connector's wait for a daemon reply (those two plus 60 s) < the client's tool timeout (the wait plus 60 s). `gruesight mcp-timeouts RUN [--json]` prints the client value in milliseconds (or all four numbers as JSON) for a launcher to export as `MCP_TOOL_TIMEOUT`; defaults 300 s and 600 s give 960 s and 1,020,000 ms.
- Errors are tool results with `isError: true`, never protocol errors (only an unknown tool name is one). Usage errors keep the three-line form under `GRUESIGHT_ROLE`: `error[<code>]: <message>` / `nothing ran; tick T` / `fix: <one sentence>`. The connector's own errors are `error[<code>]: <sentence>` and, for `unseen_result`, `run_closed`, `run_failed`, the receipt's text on the following lines; codes `step_busy` (another call is still running), `unseen_result`, `run_closed`, `run_failed`, `run_changed`, `daemon_unreachable`.
- Codes (stable; connectors never parse text): `usage`, `unknown_command`, `unknown_button`, `unknown_kind`, `batch`, `step_busy`, `unseen_result`, `run_closed`, `run_failed`, `run_changed`, `daemon_unreachable`, `failed`, `note_empty`, `note_too_long`, `notes_off`, `no_such_note`.
- The envelope (machine-only, `_meta["gruesight/envelope"]`; a client may show it to the model) is built by the connector: `{"tool","ok","ran","of","tick_before","tick_after","closed","error":{"code"}|null}`, plus `seq` and `end_reason` on a receipt. `goal_reached` and `lost` are always given. For the rest `end_reason` is null under `budget_shown = hidden` (the player is not told a budget closed the run; `closed` stays true) and for `turn_cap` under every setting; the harness reads the reason from the store. A refused note takes its error code from the binary (`save-note --envelope FILE`).
- Player text is typed. `ToolOut.text`, the daemon's `usage` replies and the protocol error for an unknown tool take a `PlayerText`, which only `src/player_text.rs` can build (from a table entry, or by wrapping the game's own words through a named door), so a bare `String` does not compile. The daemon's replies to a connector say what a player can do: a read word sent as a `step` is told to call the `look` or `help` tool, `quit` sent as a `step` is "not an input" (a player cannot end the run); the operator wording for the same refusals on the `look` op is a separate entry. Argument errors (`bad arguments for step: unknown field ...`, `missing field`, `has the wrong type`) are table entries; serde's own wording goes to the operator's stderr only. The doors (`game`, `cli_output`, `from_daemon`, `served_help`, `from_error`, `from_error_text`) have their call sites listed in a test, so a new one is reviewed; a detail that comes from outside the harness (an error message that may name a path) is never put in a player's text: the player reads the table's sentence and the operator reads the detail on stderr (or in `daemon.log`), and a sentence about a path has two entries, the operator's with the path and the player's with no path slot.
- Notes: the NOTES block, `save_note`'s echo and `list_notes` show each note's status tag (`[checked: ok]`, `[contradicted: saw X]`, `[unchecked]`, `[old build]`) only when the run's `claims_told` is true (default false: a plan setting). Only notes made before 2026-12-30 can carry a claim (a value to check against the run); new ones never do, so their tag is `[unchecked]` or `[old build]`. The operator's `gruesight list-notes` (no role) always shows the tags. `--source` is refused under a player role (the source is the harness's stamp); `GRUESIGHT_NOTE_SOURCE` is read by the connector once at start-up and pinned on its internal option; the CLI under a player role never reads it. The limit: on the shell transport a player controls its own environment (it can set `GRUESIGHT_TRANSPORT`, unset `GRUESIGHT_ROLE`), so the note source is protected there against accident only; experiments use the MCP transport, where the connector pins it. `note_limit` is at most 4000 characters (a `[store]` refusal and a schema CHECK); the bytes of a note's line besides its text are measured against the text as written (escaped); a database error reading the run's limit refuses the note.
- Under the role nothing shows a path: the closed-run error, the unknown-note error and the list's header (`N of M notes`) omit it, and `help` names no run directory (the note tools on mcp, `gruesight save-note "<text>"` on bash). An adapter failure shows a fixed message; the full chain goes to `<run>/cycle/adapter-error.txt`.
- One action may run at most 600 s of game time in all, its inputs together (`press`, `hold`, `wait`, `wait-until --max`; a paced press counts the wait before every page, `max * (wait-max + 2 * release + press)`); a larger one is a usage error (`at most N ticks (600 s) in one action, all its inputs together; ...`), with or without a role. The step deadline covers the whole call, so this is its longest legitimate step.
- Retry rule (also in the server `instructions`): "You play one game run with `step`. The run is fixed for this session. If a result does not arrive, send the same step again: it will not run twice." The connector makes it true (a resent step is looked up, never applied twice; a result the player may have missed is shown again before anything new runs).
- Roles and binding: `GRUESIGHT_ROLE=reflect` serves only the three note tools (needs a notebook); `player` serves `step`, `look` and `help` (plus the notebook tools). Every flag has a `GRUESIGHT_*` env twin (`GRUESIGHT_RUN`, `GRUESIGHT_GAME`, ...); flags win over env.
- Lifecycle: Claude Code 2.1.330 uses the stateless MCP lifecycle (`server/discover`, no `initialized`); the server supports it, writing `surface.json` before the first tool call.
- stdio only: same machine, one server per player session (isolation), no ports or auth. Streamable HTTP could be added later, additively, for remote clients only.
- `surface.json`: once the client has initialized, the server writes `<run>/cycle/surface.json` (`surface-<n>.json` if that exists; `cycle/` is created). Fields `tools` (as served, sorted by name), `tool_names_seen` (null: the launcher fills it from the client's init metadata), `instructions` (with the budget sentence when the run's `budget_shown` is `start`), `help` (the output of the `help` tool; it does not advance or record anything), `player_text` (every other string a player can read: errors, fix lines, tips, the death lines, the `closed` word and the budget line; one table in `src/player_text.rs`), `settings` (`budget_shown`, `claims_told`, `note_limit`, `step_budget` of the run row), `transport`, `role`, `client` (`{name, version, model, flags}`; model and flags come from `--client-model` / `--client-flags=...`, recorded only), `template_id`, `system`, `user` (from `--prompt-json FILE`, the output of `gruesight prompt --json`), `isolation` (null: the launcher records it). Each field is `{sha256, value}` and is compared per field across sessions, never as one hash. It holds no paths. `surface::build` (src/surface.rs) is the same record for a later built-in loop.

## Prompts (`gruesight prompt`)

`gruesight prompt --transport bash|mcp|api --acts N [--budget-shown hidden|start|every_step | --run RUN] [--continuing] [--template relay-0|player-1|player-2] [--notebook-read] [--notebook-write] [--json | --part system|user]`. Templates are compiled in (`src/prompts/`). `relay-0` is today's relay prompt byte for byte (`tests/prompt.rs` runs relay.sh's own printf lines and compares; its system prompt is empty, the agent file supplies it; any notebook flag adds its notebook line). `player-1` is the Bash wording (`gruesight act`; it refuses the tool transports) and `player-2` the step/look/help wording (mcp and api; the default for them; `gruesight play` renders it through the same code). The `player-2` user prompt names a step count only when the run shows its budget (`--budget-shown`, or the run's own setting with `--run`; default `hidden`): hidden says "Play as far as you can."; `gruesight play` also appends the start-of-run sentence (the MCP instructions' `You have N steps; the run ends after the last one.`, from the same function) to the system prompt when `budget_shown = start`. A template id names one text. `player-1` has the slots `{call}` (Bash vs tool), `{continuing}`, `{notebook}` (keyed on `--notebook-read`; `--notebook-write` adds `note`; write without read is an error). `--preset P` is not built yet, so the two flags stand for the memory read/write settings. `--json` prints `{template_id, system, user, system_sha256, user_sha256}`.

Notes are off unless the run's settings turn them on (`memory.write`, for example `--preset learn-free`): otherwise `save-note` and `replace-note` are refused with `notes_off`. A run without memory settings takes a note only into a notebook named with `--notebook`, as the MCP server does for such a run.

`gruesight save-note` and `replace-note` take `--source ID` (or the environment variable `GRUESIGHT_NOTE_SOURCE`; the flag wins): a harness-set source for the entry, 1 to 64 letters, digits, `-` or `_`; without either, the source is derived from the run's `memory.write` as before. The note tools go through the same path, so an MCP server started with the variable stamps it. A note longer than the run's `note_limit` (Unicode scalar values, default 500, set by `[store] note_limit`) is refused with `note_too_long` by the core, for the CLI and the tool alike.

## gruesight play (experimental)

`gruesight play --run R --provider openrouter|nvidia|openai-chat|gemini|local|openai-responses|anthropic [--model ID] [--base-url URL] [--api-key-env VAR]` is a built-in tool loop: it sends the conversation and the same tools as `gruesight mcp` (bare names, `step` and so on) to an LLM, runs each tool call through the shared player layer, and sends back only the result text (the envelope goes to the log). It takes the same binding flags as `mcp` (`--game`, `--notebook`, ...) and sets `GRUESIGHT_TRANSPORT=api`.

- Caps: `--max-turns 40` requests, `--max-acts 10` successful `step` calls, `--max-tool-errors 5` consecutive errors, `--max-tokens` (0 = none; input + output tokens per invocation, stopping with `tokens_unknown` if a response omits token counts), `--max-cost-usd` (0 = none; provider-reported JSON body `usage.cost` only — refused upfront on `gemini`, `anthropic`, `openai-responses` and `nvidia`, and stopping with `cost_unknown` if an `openai-chat` or paid `openrouter` response omits it, unless `--allow-unknown-cost` is given, which needs `openai-chat` and `--max-tokens`). The loop also ends when the model replies without a tool call after acting (`model_done`); before its first act it is nudged twice.
- Tool calls are never retried. HTTP 429/5xx/transport errors are tried up to 10 times, only before any reply is read. The wait starts at 2 seconds and doubles up to 2 minutes, or is what the provider asks for if that is longer (at most 2 minutes), plus up to a quarter at random. Invalid JSON arguments come back to the model as an `error[usage]` result.
- The model calls go through [Rig](https://github.com/0xPlaygrounds/rig) (`rig-core`), which speaks each provider's wire format; Gemini and Anthropic use their own, `openrouter`, `nvidia`, `openai-chat` and `local` use OpenAI's Chat Completions. The prompts and the tool schemas are sent as they are, without OpenAI's strict mode. The limits, the order of the calls and the record are this loop's.
- OpenRouter: only `:free` models that list `tools` are accepted (default: largest context); anything else needs `--allow-paid` and `--max-cost-usd > 0`, and `openrouter.ai` URLs require `--provider openrouter`. Default key env vars are `OPENROUTER_API_KEY` / `NVIDIA_API_KEY` / `OPENAI_API_KEY` / `GEMINI_API_KEY` / `ANTHROPIC_API_KEY` (override any provider with uppercase `--api-key-env VAR`, required when `--base-url` is set on `openai-chat` or `nvidia`; exit 2 if unset); `local` needs none unless `--api-key-env` is passed.
- Prompts: the `player-2` system template and `Play about {acts} steps; the session ends after the last one.` (rendered by `prompt::render`, the same as `gruesight prompt --template player-2 --transport api`); override with `--system FILE` / `--prompt TEXT`.
- Records under `<run>/play/`: `config.json` (one segment per invocation: caps, model requested/reported, tools, prompt hashes, totals, stop reason), `log.jsonl` (one line per request: usage, cost, latency, retries, tool calls with envelopes, and `reasoning`: what the provider returned as readable text, or null), `transcript.jsonl` (full messages).
- After the run: `--resume SESSION --record DIR --prompt TEXT` sends one more message in the player's session (`session_id` in `play/config.json`), read back from the transcripts, with the tools of the role it is given (`--role reflect`: the notes). `--ask --record DIR --prompt TEXT` sends only the prompt, with no tools, and prints the answer. Both write the same three files into `DIR` (`<run>/cycle/note` or `<run>/cycle/probe`) and leave `play/` as it is. `--resume` is for OpenAI Chat providers (`openrouter`, `nvidia`, `openai-chat`, `local`): the other wire formats want back what the provider signed, which is not kept.

## Changes from the draft (v0)

1. `reset.seed` is a `u32`. `reset.start` is required: the core sends `starts[0]` unless told otherwise, and `starts` must be non-empty.
2. Tick semantics are explicit: reset is tick 0, an event's tick is in `(prev, tick]` and non-decreasing, and `step` must return `prev + frames`.
3. New requirements: steps must be split-invariant, and `perceive`/`state_hash`/`layout` must be pure.
4. Error `code` is an enum: `bad_request | unknown_op | unsupported | internal`. A response's `id` may be `null` only for an unparseable request.
5. `event_kinds[].fields` is an object `{field: description}`. Declaring a reserved kind in `hello` is an error. Emitting an undeclared kind is a protocol error and ends the run.
6. Encoding rules: integers stay integers, and absent means the same as `null`. An empty list or object may be `[]` or `{}`. `Event.data` may be omitted (it defaults to `{}`).
7. `Entity.facing` is `"left" | "right" | "up" | "down"` or absent. `Entity.state`, `ui.card` and the `admissible` items are opaque JSON.
8. The run's perception mode (`blind`/`assisted`) must be listed in `hello.capabilities`.
9. The adapter must flush stdout after every line, write logs only to stderr, and answer `quit` with `{}`, then exit 0.
10. `gruesight.toml` keys are defined: `adapter` and `renderer` are argv arrays (no shell), plus `workdir`, `runs_dir`, `hash_interval` and `[settings]`.
11. The trace header gains `mode` and `hash_interval`. `t_ms` in trace events is an integer computed by the core. The `act` and `run_end` data shapes are defined.
12. Run files are written only after the adapter acknowledges a step. Hashes are also written at tick 0 and at every detach.

### Additions in M2 (all optional, so v0 adapters keep working)

13. `hello.continuous_starts` and `hello.settings` (defaults) are official.
14. `event_kinds[].standard` maps a game kind onto the standard event vocabulary, whose data fields are checked.
15. Event order within a tick is not significant.
16. The trace header gains `event_kinds`.

### Additions in M3 (all optional)

17. `state_dump` op and capability: the canonical text behind `state_hash`, used to explain replay mismatches.
18. `reset` may return tick-0 `events`.
19. `hello.hints`, recorded in the trace header as `hints`.
20. `gruesight lint <game>` checks an adapter without making a run: it spawns two fresh processes, runs `hello`, `reset` (first start, seed 0) and a scripted session (10 idle frames, each button held 5 frames, 30 idle frames; the second process sends every step as two halves), and calls `perceive` (each declared mode), `layout`, `state_hash` and `state_dump`. Every payload is checked against the protocol types, reporting each field problem with its path, and the protocol rules (tick arithmetic, event tick ranges, declared kinds, standard data, pure observation); then the two processes' hashes are compared tick by tick. It prints a checklist and exits 1 on any failure.

    **Move checks.** When the game folder holds `move-checks.json` (`{"checks": [{"name", "start"?, "seed"?, "steps": [<act line>], "tick", "hash"}]}`), plain `lint` also replays each check through its own `new` and `act`, in a scratch runs folder, and fails unless the run ends on exactly `tick` and `hash`. A file with no checks fails. No file, no check.

    `gruesight lint <game> --stress [--ticks N (3000)] [--seed S]` instead runs three fresh processes on the same seeded random input (random button subsets including none, 1..=8 frames per step): P1 steps plainly, P2 splits every step into random sub-steps, P3 calls `perceive` (and `layout`) before every step. `state_hash` is compared at every P1 step boundary; the first divergence is reported with the tick, which processes disagree (only P3: impure observation; only P2: not split-invariant; all three: nondeterminism across processes, such as pointer-keyed ids), the last inputs and, with `state_dump`, the differing top-level keys. The scripted session is too short to reach most of this; run `--stress` before trusting an adapter for long runs.

### Additions in M4 (all optional)

21. Provenance: `Perception.lines`, `Entity.source`/`sources`, `Ui.sources`, `Event.sources` (see "Provenance"); `--strict` and `Header.strict`; the `provenance` and `provenance_share` checks.


## The daemon's socket

`gruesight daemon start RUN` keeps the run's engine, its run lock and its commits in one process, behind a Unix socket named `pt-<first 16 hex of sha256(realpath(workspace) + run id)>.sock` in `<workspace>/sockets` (or, when that path would pass 100 bytes, in `/tmp/gruesight-sockets-<uid>`), a private directory (`gruesight daemon socket RUN` prints it). A starting daemon takes the run lock WITHOUT waiting; if it is held the daemon exits with status 75 ("already served"), and `daemon start` then waits for the holder's socket. One JSON line each way, tagged by `op`; requests are served one at a time.

| Request | Reply |
|---|---|
| `{"op":"step","prior_seq":n,"action":"hold right 5","view":{...}}` | `{"ok":"receipt",seq,action,tick_before,tick_after,text,closed,end_reason}`, or `{"ok":"head_moved","head":n,"at_next":<receipt>}`, `{"err":"run_closed","end_reason":...,"last":<receipt or null>}`, `{"err":"stale_sequence","head":n}`, `{"err":"usage","text":...}` |
| `{"op":"look","read":"look\|look json\|hash\|layout\|help","view":{...}}` | `{"ok":"view","text","head","closed","end_reason"}` (a read is never a step) |
| `{"op":"head"}` | `{"head","closed","end_reason","last":<receipt or null>}` |
| `{"op":"close","reason":"turn_cap\|closed_by_harness\|quit"}` | `{"closed":true,"already":bool}`; the daemon then exits |
| `{"op":"ping"}`, `{"op":"stop"}` | `{"ok":"pong","tick","head","closed","pid","lock_opens"}`, `{"ok":"stopped"}` |

`step` checks in a fixed order: the lookup at `prior_seq + 1` (the same normalised action text is a saved receipt, another is `head_moved`), then closed, then the head, then the action's grammar, and only then does anything run. A resend after a lost reply is therefore always safe. The word `closed` is never in a receipt's text: a client renders it from the receipt's `closed` flag. Extra fields on replies (`message`, `stats`, `tick`, `during_call`, `exit`, `code`) are additive. A daemon started on a closed run answers lookups and `head` with no engine. `[store] step_deadline_secs` (default 300) is the wall time one call may keep the adapter busy: past it the daemon kills the adapter's process group, commits nothing of the call, closes the run `adapter_failed` and exits. `[store] rebuild_secs` (default 600) is the budget for rebuilding the engine at start; `daemon start --ready-secs N` overrides it for the starter's wait and the daemon's own timer alike. The step deadline must exceed the wall time the slowest adapter needs for the longest legitimate step (one action, 600 s of game time in all); a plan for a slow game raises `step_deadline_secs`. One daemon holds one adapter, in its own process group.

**Order of a `step` request.** (1) Look up the step at `prior_seq + 1`: a saved receipt (same normalised action) is the answer even on a closed run and the engine is not touched; another action there is `head_moved`. (2) The run is closed: `run_closed`. (3) The head is not `prior_seq`: `stale_sequence`. (4) The action must parse as a step (a typo, a read or a lone `quit` is `usage`, nothing runs). (5) The call runs, is committed with `commit_call`, and only then is the receipt sent. A failure after the engine stepped (an adapter death, the deadline, a commit that did not land) closes the run `adapter_failed` when the store accepts the close, and the daemon exits; if the store refuses the close the reply is `failed`, never `run_closed`.

## `gruesight run-counts` exit status

`gruesight run-counts RUN --json` prints a closed run's counts as one JSON object and exits 0. It exits **3** when the run is still open (nothing is printed on stdout; the message on stderr says the run is still open), and 1 for any other failure (no such run, no workspace, an unreadable store). A caller that wants to close an open run acts on 3 only; the relay does, and treats every other failure as an error of its own.

## Stability

Versioning. The protocol string is `gruesight/1`; legacy `playtrace/1` and `playtrace/0` are accepted as identical aliases for historical runs. Optional additions (a new optional field, capability, event kind or standard kind) do not bump the version. Anything that makes a valid v1 adapter invalid bumps to `gruesight/2`. Run files carry no per-record version; the header's `core` stamp says which core wrote them. State dumps are opaque by design and unversioned.

v1 clarifications (bug-fix behaviour changes, accepted 2026-11-28; no version bump):
- An action whose inputs together would run longer than 600 s of game time (`press`, `hold`, `wait`, `wait-until --max`) is a usage error, with or without a role. Before, huge counts hung the process.
- When a command of a batch fails midway, nothing of the call is committed or shown: the reply is the error alone (it says whether anything ran), because a step's text is shown only after its commit.

| Component | Tier | Meaning |
|---|---|---|
| Adapter protocol (`hello`, `reset`, `step`, `perceive`, `state_hash`, `state_dump`, `layout`, `quit`; tick rules, split-invariance, pure observation) | **Stable core** | Changes are additive and optional, or the protocol version bumps. |
| Run dir: `inputs.jsonl`, `trace.jsonl` (header + events), `hashes.jsonl`, `wall.jsonl` | **Stable core** | The data contract; everything else is derived from these by replay. |
| `new`, `act`, `session`, `replay`; modes blind / assisted; `--strict` | **Stable core** | Never deleted. |
| Build pinning (`pin.rs`, snapshot cache, `prepare`, recorded argv) | **Stable core** | |
| `lint`, `schema` | **Stable core** | |
| Standard event vocabulary, provenance labels (`game` / `derived` / `authored`) | **Stable core** | Additive only. |
| Checks and `check` | **Stable core** (framework and check names); thresholds stay config | |
| Projections `screenplay`, `gameplay`, `timeline` | **Stable core** | |
| Renderer contract (`[renderer] frames` / `audio` argv, output paths) | **Stable core** (the contract only) | |
| Lua SDK, C SDK | **SDK** | Versioned with the core, copied into each game (`adapter fetch`), free to grow; not part of the protocol. |
| Adapters | **Per game**, outside the core (`adapters/<game>/`) | The only per-game cost. |
| Skill `write-gruesight-adapter` | **SDK** | Documents the protocol, so it versions with it. |
| Judges (`judges/*.py`), rubrics, policies and planners (`plugins/*.py`), game renderers, ffmpeg, OTel Collector | **Plugin** | Subprocess, files in / file out. |
| `autoplay` loop, `decision` / `goal` kinds, plugin input shape | **Experimental** | In the core binary; contract may change without a version bump. |
| `export-imitation` | **Experimental** | |
| `bundle`, `judge`, `review-report`, `storyboard`, `staging` | **Experimental** | Mock-tested only; no calibration. |
| `agent-ingest`, `agent-timeline`, `export-perfetto` | **Experimental** | Claude Code specific. |
| `daemon` | Run-store contract | The step protocol in "The daemon's socket" is what the MCP connector and the relay use. It has run on the mock game and one real checkpoint only, so the promotion rule below is not met. |
| `check --counterfactual` | **Experimental** | |
| `project music-cues` | **Cut** | Prints "(not built)"; the CLI entry goes until it exists. |
| MCP server | **Experimental** | `gruesight mcp`, section "MCP player server". Played by real Claude, Codex and free models through the relay, on SDLPoP only, so the promotion rule below is not met. |

"Stable" means changes are additive and optional, or the protocol version bumps. "Experimental" means it ships in the binary and is tested against mocks, but its contract may change without a bump. **Promotion rule:** a component moves up a tier once it has been used on at least two real games with its contract unchanged across both.
