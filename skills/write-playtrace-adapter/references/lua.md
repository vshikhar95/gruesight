# Lua / LÖVE route

Part of [the adapter skill](../SKILL.md); section numbers refer to it.

```lua
local playtrace = require("playtrace")                 -- json, canonical, run, fail, game/derived/authored/line/perception
local boot  = require("playtrace.love.boot")           -- load, keys, seed, step; boot.tick
local input = require("playtrace.input")               -- Input:set/down/pressed/released/dispatch; module-level reset()
local Capture = require("playtrace.love.capture")      -- draw, reading_order, words
local I = require("playtrace.instrument")              -- wrap, watch, trace
boot.load(game_root, { width = W, height = H, tick_rate = 60, pairs = true })  -- stub, redirected print, sorted pairs, main.lua, love.load
boot.keys({ left = "a", jump = "space" })              -- button -> key, or function(is_down, button)
```

- `ops.reset`: `boot.seed(req.seed)`; `boot.tick = 0`; `input.reset()`; start the game (skip menus); diff once for tick-0 events. Order matters.
- `ops.step`: `boot.step(req.frames, req.buttons, nil, { after_tick = observe, draw = "every" })` (draw each tick when update reads state that draw writes). It runs fixed `dt = 1 / tick_rate`, sends releases then presses, and keeps held state across calls so splitting a step changes nothing.
- `ops.perceive`: `Capture.draw(nil, { freeze_rng = true })` records texts, draws and rects without advancing the RNG; `Capture.words(frame, glyphs)` rebuilds bitmap-font text.
- Hash: give `ops.state_table()` a whitelist table and the SDK derives `state_hash` and `state_dump`. List `"state_dump"` in `capabilities`.
- `boot.load` redirects `print` to stderr; the game prints while loading, so do not call anything that prints earlier.
- Hooks that replace functions must be installed **before** the game's modules load (a game that did `local die = Player.die` never sees the wrap), or wrap where the copy is made. `det.install_pairs` has the same constraint.
- Start from `sdk/lua/examples/love_minimal/adapter.lua` (about 65 lines) and `examples/counter.lua`.

## Finding events (`playtrace.instrument`)

```lua
local I = require("playtrace.instrument")
local unwrap = I.wrap(Player, "die", function(args, results) emit("death", { reason = ... }) end)
local unwatch = I.watch(state, "hp", function(new, old) ... end)     -- bring-up only; breaks pairs() on that table
```

Recipe to find what runs when the player dies: drive to a normal tick and `local a = I.trace.around(tick_fn, { filter = "src/" })`; reset; drive to the tick where the thing happens and `local b = I.trace.around(tick_fn, { filter = "src/" })`; `for _, f in ipairs(I.trace.diff(a, b)) do print(f) end`. Functions in `b` and not `a` are candidates (`Player.die`, `Gamestate.switch`). `wrap` one, confirm by replaying. Tracing is slow (hooks disable the JIT); use it only while exploring. Install wraps before the game's modules load. `watch` is for tables the game never iterates; for a field you can read every tick, compare in `step` instead.

Emitting: the wrapper runs inside the game's update, so push to a buffer stamped with the adapter's current tick, drain it in `ops.step`, wrap lists in `json.array`.

```lua
local buf, tick = {}, 0
local function emit(kind, data) buf[#buf+1] = { tick = tick, kind = kind, data = data } end
-- step: for f = 1, frames do tick = tick + 1; update(dt) end; local ev = buf; buf = {}; return { tick = tick, events = json.array(ev) }
```
