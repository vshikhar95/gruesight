# playtrace Lua SDK

Everything a Lua game adapter needs and shouldn't hand-roll: JSON that follows the protocol's encoding rules, a canonical state hash, the stdio loop, and a headless LÖVE kit. LuaJIT 2.1 (plain Lua 5.1 should work too; the hash falls back to pure Lua). No C modules. Self-tests: `luajit sdk/lua/test.lua`.

| module | what |
|---|---|
| `playtrace` | `run`, `fail`, `json`, `canonical` in one table |
| `playtrace.json` | `encode`, `decode`, `array`, `object`, `null` |
| `playtrace.canonical` | `dump`, `lines`, `hash`, `hash_of` |
| `playtrace.run` | the stdio loop |
| `playtrace.love.stub` | headless `love` table |
| `playtrace.love.capture` | screen text and draw calls from `love.draw`; `words` rebuilds bitmap-font text |
| `playtrace.love.boot` | `load` (stub, sorted pairs, main.lua, love.load), `seed`, `step` |
| `playtrace.input` | button edges: `set`, `down`, `pressed`, `released`, `dispatch` to love.keypressed |
| `playtrace.det` | `install_pairs`: deterministic `pairs` |
| `playtrace.png` | PNG decoder (`ImageData` pixels for the stub) |
| `playtrace.stdio` | `redirect_print` (also `playtrace.redirect_print()`) |

## A minimal adapter

`examples/counter.lua` is a complete one (about 60 lines). Its shape:

```lua
local sdk = "path/to/playtrace/sdk/lua/"           -- or derive it from debug.getinfo(1, "S").source
package.path = sdk .. "?.lua;" .. sdk .. "?/init.lua;" .. package.path
local playtrace = require("playtrace")

local ops = {}
function ops.hello() return { protocol = "playtrace/1", game = "mygame", ... } end
function ops.reset(req) ... return { tick = 0 } end          -- req.seed, req.start, req.settings
function ops.step(req)  ... return { tick = t, events = playtrace.json.array(events) } end
function ops.perceive(req) ... return { tick = t, t_ms = ..., mode = req.mode, text = "..." } end
function ops.state_table() return { ... } end                -- state_hash and state_dump derived from this
playtrace.run(ops)
```

Point `playtrace.toml` at it: `adapter = ["luajit", "tools/playtrace/adapter.lua"]`.

What `run` does for you:

- reads a line, decodes it, calls `ops[op](req)`, writes `{"id":..,"ok":payload}`, flushes after every line;
- a handler returns the `ok` payload (`nil` means `{}`);
- `playtrace.fail("bad_request", "message")` (or `error({code=..., message=...})`) becomes an error response; any other Lua error becomes `internal`, with the traceback on stderr;
- an unknown op gives `unknown_op`; an unparseable line (or one without `id`/`op`) gives `{"id":null,"error":{"code":"bad_request",...}}`;
- `quit` answers `{}` and `run` returns, so let the script end (exit status 0); an `ops.quit` is called first for cleanup;
- `print` and `io.write` are redirected to stderr (turn off with `opts.redirect_print = false`), so game logging cannot corrupt the protocol;
- if you give `ops.state_table()` and no `state_hash` / `state_dump`, both are derived from `canonical.lines` of that table (one `path=value` line per leaf, which is what the core diffs). The reported tick is the `tick` of the last `reset`/`step` response. List `"state_dump"` in `hello.capabilities` to let the core use it. For other dump options pass `opts.canonical = { skip = { world = true } }`.

Encoding rules the SDK enforces (see PROTOCOL.md): integral numbers are written as integers (`30`, not `30.0`); an empty table is `{}`, so wrap list fields that may be empty in `json.array(t)`; keys are sorted, so output is deterministic; `json.null` is `null`. Decoding drops `null` fields from objects (absent equals null) and marks decoded arrays, so decode then encode keeps `[]` versus `{}`.

Making the adapter replay-safe is on you: read PROTOCOL.md, "Common causes of replay divergence". The usual recipe is integer ticks, `math.randomseed(req.seed)` in `reset`, sorted iteration, and a hash built from a whitelisted table (leave out cycle roots such as `world` or `parent`, or skip them with `opts.canonical.skip`).

## The LÖVE kit

For a LÖVE game whose update loop can run without a window: run it under `luajit` with a fake `love`.

```lua
local Stub = require("playtrace.love.stub")
local Capture = require("playtrace.love.capture")
Stub.install{ root = "src", width = 1056, height = 672, tick_rate = 60 }  -- defines global `love`
dofile("main.lua"); love.load({})                    -- the game's own entry points
-- per tick:
Stub.set_tick(tick)                                  -- love.timer.getTime() = tick / tick_rate
Stub.held[KEY[button]] = true                        -- love.keyboard.isDown reads this
love.keypressed(key, key, false)                     -- call these yourself on the press/release edges
love.update(Stub.dt)                                 -- always 1 / tick_rate
-- perceive:
local frame = Capture.draw()                         -- runs love.draw, returns texts / draws / rects
```

`stub`:

- **graphics**: images, quads, fonts, canvases, sprite batches and shaders are plain objects. Image sizes come from the PNG header of the real file (`Stub.png_size(path)`, 1x1 if missing). Fonts approximate width as half the size per character and implement `getWrap`. Draw calls are no-ops.
- **filesystem**: reads real files under `root`; `write`/`append`/`remove` go to the in-memory `Stub.saves`; `getDirectoryItems` is sorted.
- **timer**: derived from an integer tick (`Stub.set_tick`), never accumulated.
- **audio**: sources are no-op objects, but `play()` appends `{path, tick}` to `Stub.played`. Sources never finish by themselves, so code that waits for a sound to end needs handling in the adapter.
- **math**: `love.math.random` and `newRandomGenerator` are deterministic; seed with `love.math.setRandomSeed`. Plain `math.random` is the game's business: seed it in `reset`.
- everything else is a no-op via metatables, and unknown `new*` functions return a no-op object. Set `PLAYTRACE_STUB_DEBUG=1` to see which functions are hit. `Stub.quit` becomes true on `love.event.quit`.

`capture`: `Capture.draw(fn)` (default `love.draw`) wraps `love.graphics.print/printf/draw/rectangle` and tracks `push/pop/translate/scale/rotate/shear/origin`, then returns `{items, texts, draws, rects}` in paint order, with positions in screen pixels. A text is `{text, x, y, w, h, size, color, limit?, align?}`; a draw is `{image?, x, y, w, h}` (image is the file path); a rect is `{mode, x, y, w, h, color}`. `Capture.reading_order(texts)` sorts texts top to bottom, then left to right. A menu then becomes blind-readable with no per-screen code: join the texts, and treat the text next to a cursor image as the selection. Limits: a game that cached `love.graphics.print` in a local before the capture is not seen; canvases, stencils and shaders are ignored; text colour is the colour at the time of the call.

## LÖVE adapter kit: boot, input, det, png, glyph text

Self-tests: `luajit sdk/lua/test_love2.lua`. A complete adapter that uses all of it is `examples/love_minimal/adapter.lua` (about 65 lines) with a fake game next to it; the core drives it in `tests/sdk.rs` through `session`, `replay` and `lint`.

**`playtrace.love.boot`** is the boot sequence and the tick loop.

```lua
local boot = require("playtrace.love.boot")
boot.load("/path/to/game", { width = 800, height = 600, pairs = true })  -- package.path, print to stderr, sorted pairs, stub, main.lua, love.load({})
boot.keys({ left = "a", jump = "space" })        -- logical button -> key (or function(is_down, button) for mouse clicks)
-- ops.reset:  boot.seed(req.seed); boot.tick = 0; require("playtrace.input").reset()
-- ops.step:   local ticks = boot.step(req.frames, req.buttons)          -- dt = 1 / tick_rate; returns ticks run
--             boot.step(n, buttons, nil, { draw = "every", after_tick = observe })   -- draw each tick, hook per tick
-- ops.perceive: local frame = Capture.draw(nil, { freeze_rng = true })
```

`opts.before_main(love)` runs between the stub and `main.lua` (replace functions the game captures at load, such as `love.mouse.getX`). `boot.seed(seed)` seeds `math.random` and the stub's `love.math` generator, makes unseeded `newRandomGenerator()` calls deterministic (seed + 1, + 2, ...), and makes `love.math.getRandomSeed` return the seed. `boot.step` stops early on `love.event.quit`; `opts.draw = "every" | "last"` and `opts.capture = true` (returns the frame second) cover games whose update reads state their draw writes.

**`playtrace.input`** tracks held buttons per tick. `input.set({ "left", "jump" })` each tick, then `input.down(b)`, `input.pressed(b)` (held now, not last tick), `input.released(b)`; `input.dispatch({ left = "a" })` updates the stub's `held[key]` and calls `love.keypressed(key, key, false)` / `love.keyreleased(key, key)` on the edges (releases first, sorted by button, so the order is deterministic). The state persists between calls, so splitting a step changes nothing. `input.new()` gives an independent instance; `input.reset()` forgets the state.

**`playtrace.det`**: `local uninstall = det.install_pairs()` replaces the global `pairs` with one that visits keys in a fixed order (numbers ascending, strings ascending, `false`, `true`, then other objects by an id assigned on first sight, never by address). Install it before the game's modules load; a module that did `local pairs = pairs` first keeps the builtin. Cost: O(n log n) per `pairs` call (arrays skip the sort), nothing cached. Caveat: several never-seen tables used as keys of one table get ids in raw `next` order on the first call, which can differ between processes; key such tables by number or string. `det.sorted(t)` is the same iterator, explicitly. `boot.load{ pairs = true }` does the install.

**`playtrace.png`**: `png.load(path)` / `png.decode(bytes)` give `{ width, height, getPixel(x, y) -> r, g, b, a in 0..1, getBytes(x, y), rgba }` (0-based). 8-bit, non-interlaced, colour types 0, 2, 3 (PLTE and tRNS), 4 and 6, filters 0-4. Inflate uses libz through LuaJIT's ffi when it loads and falls back to pure Lua (`{ pure = true }` forces it). The stub uses it: `love.image.newImageData(path)` and `love.graphics.newImage(path):getData()` return an `ImageData` with `getPixel`/`setPixel`/`mapPixel`/`clone`/`getFFIPointer`, registered on `debug.getregistry().ImageData`, decoded on first pixel access.

**Stub top-ups** (all additive): `love.math.colorFromBytes/colorToBytes/gammaToLinear/linearToGamma`; `love.graphics.get/setBackgroundColor` (remembered, like `get/setColor`); `obj:type()` and `obj:typeOf("Image")` for Image, Canvas, Quad, Font, SpriteBatch, Source, ImageData, RandomGenerator; `Stub.mouse = { x, y, down }` read by `love.mouse.getX/getY/getPosition/isDown`; `newFont("x.fnt", "x.png")` (BMFont form) no longer breaks font arithmetic; `love._version_major` (11); registry classes `Text` and `SpriteBatch` next to `ImageData`; `package.preload` entries for `love.system`, `socket`, `socket.http` and a `utf8` module (LuaJIT has none). Stub sprite batches remember what was added (`batch.sprites`). Still the game's business: games that test `type(x) == "table"` to mean "a list of images or quads" misfire on stub objects (they are tables, LÖVE's are userdata); patch the test where the game is loaded, as Mari0's adapter does at `require` time.

**Glyph text.** `Capture.draw` now keeps `drawable` and `quad` on draw items, expands a stub SpriteBatch into one draw per sprite, and tolerates drawables with no `getDimensions`. `Capture.words(frame, glyphs, opts)` rebuilds words from bitmap-font text drawn quad by quad:

```lua
local glyph = {}                                       -- Quad object -> character (or "x,y,w,h" viewport string, or a function(quad, item))
for ch, quad in pairs(fontquads) do glyph[quad] = ch end
for _, w in ipairs(Capture.words(Capture.draw(), glyph)) do print(w.text, w.x, w.y, w.w, w.h) end   -- reading order
```

Glyphs are grouped by baseline (`opts.tol`, default 2 px), then split into words where the gap to the next glyph exceeds half a glyph width (`opts.gap`) or a glyph maps to a blank. `opts.image` restricts to one font image. `Capture.draw(fn, { freeze_rng = true })` swaps `math.random` and `love.math.random` for constants during the draw, for games whose draw consumes random numbers.

### A LÖVE adapter in about 380 lines

Mari0's adapter was 628 lines, about 246 of them generic. With the modules above the generic part is a handful of calls, and what is left is the game:

| part | who | size |
|---|---|---|
| JSON, stdio loop, `state_hash` / `state_dump` from `ops.state_table`, print redirect | SDK (`playtrace.run`) | 0 |
| path, stub, sorted `pairs`, `main.lua`, `love.load` | SDK (`boot.load`) | 1 call |
| seeding, fixed-dt loop, button edges to `love.keypressed`, held keys | SDK (`boot.seed`, `boot.step`, `input`) | 3 calls |
| PNG pixels, colour helpers, mouse, types, preloads, BMFont | SDK (`png`, stub) | 0 |
| bitmap-font text to words | SDK (`Capture.words`) plus your glyph table (about 3 lines) | 5 |
| `hello`: buttons, starts, event kinds, hints | game | ~60 |
| start / reset: which function begins a level, skipping menus | game | ~30 |
| event hooks (`instrument.wrap` on the game's `die`, `startlevel`...) and the per-tick diff that emits events | game | ~120 |
| blind view: the grid, nearby things, status lines, `playtrace.game` / `derived` provenance | game | ~100 |
| `state_table` whitelist, `entities` for layout | game | ~50 |
| source patches for stub-vs-userdata tests, game-specific quirks (draw writes the camera) | game | ~20 |

The order in `ops.reset` matters: `boot.seed(req.seed)`, `boot.tick = 0`, `input.reset()`, then start the game, then diff once for tick-0 events.

## Instrumenting existing games

`playtrace.instrument` (self-tests: `luajit sdk/lua/test_instrument.lua`) lets an adapter observe a game without editing its source. All hook errors are logged to stderr and never reach the game.

```lua
local I = require("playtrace.instrument")
local unwrap = I.wrap(Player, "die", function(args, results) emit("death", { fall = args[1].falling }) end)
```

- **`wrap(tbl, name, on_call)`** replaces `tbl[name]`, calls the original with all arguments, then `on_call(args, results)` (both tables carry `n`, so nils survive). The original's results are returned unchanged. Returns `unwrap()`. Wrapping the same field twice stacks; unwrapping out of order leaves a harmless pass-through. For methods on a shared class or metatable, wrap the class table. A function the game copied into a local or upvalue before the wrap (`local die = Player.die`) never sees the wrapper, so install wraps before loading the game's modules, or wrap where the copy is made.
- **`watch(tbl, field, on_change)`** calls `on_change(new, old)` whenever `tbl[field]` is assigned a different value. It moves the field into a hidden shadow table and installs a copy of tbl's metatable with `__index`/`__newindex` chained to the old ones. Returns `unwatch()`, which puts the raw field back. Caveats: `rawget`/`rawset` bypass it; `pairs`/`next` no longer see the field (LuaJIT in 5.1 mode has no `__pairs`), which can change what the game iterates and so its determinism; `getmetatable(tbl)` returns a different table; in-place changes to a nested table are not seen; every access to a missing key costs a function call. Use it for bring-up, or on tables the game never iterates. For a field you can read every tick, comparing in `step` is simpler and safer.
- **`trace`** finds the functions to wrap. `trace.start(opts)` / `trace.stop()` record calls with a `debug.sethook` call hook as `"name@short_src:linedefined"`. `opts.filter` is a Lua pattern on the source path (`"src/"`), `opts.max` caps entries (default 100000; `list.truncated` is set when hit), `opts.c = true` includes C functions. `trace.around(fn, opts)` traces exactly one call of `fn` (the hook is removed even on error, and any previous hook is restored) and returns `{ calls, counts }`. `trace.diff(a, b)` lists what `b` called and `a` did not. Under LuaJIT, hooks flush compiled traces and keep the JIT off while set, so tracing is slow; use it only while exploring.

Bring-up recipe: drive the game to a normal tick and trace one tick (`local a = trace.around(tick_fn, { filter = "src/" })`), reset, drive to the tick where the thing happens (the player dies) and trace that one, then `for _, f in ipairs(trace.diff(a, b)) do print(f) end`. Functions that only ran in the second tick are the candidates (`Player.die`, `Gamestate.switch`). Pick one, `wrap` it, and confirm it by replaying.

Emitting events: an event needs `tick` (the tick it happened on, `prev < tick <= step's final tick`) and a `kind` declared in `hello.event_kinds`. The wrapper runs inside the game's update, so push to a buffer stamped with the adapter's current tick, and have `ops.step` drain it into `events` (wrap list fields in `json.array`). Because `step` is split-invariant, stamp the tick of the frame being simulated, not the tick when the step command started.

```lua
local buf, tick = {}, 0
local function emit(kind, data) buf[#buf + 1] = { tick = tick, kind = kind, data = data } end
-- ops.step: for f = 1, req.frames do tick = tick + 1; love.update(dt) end; local ev = buf; buf = {}; return { tick = tick, events = json.array(ev) }
```

### Native and .NET (future SDKs, no code yet)

Nothing is built for these; the pointers are for when a non-Lua game comes up.

- **macOS native**: `DYLD_INSERT_LIBRARIES` with a dylib that declares `__interpose` entries replaces library calls such as SDL or OpenGL. `SDL_PollEvent` is the place to inject input, `SDL_RenderPresent` marks frame boundaries. System Integrity Protection strips the variable for protected system binaries and hardened-runtime apps without the right entitlement, so it works for games you build or re-sign, not for everything.
- **Frida** (frida-gum `Interceptor`): attaches to or spawns a process and hooks native functions by address or export name, scripted from JavaScript or Python. Runs on macOS, Linux and Windows, no rebuild needed.
- **Linux**: `LD_PRELOAD` with a shared object that defines the same symbol (`SDL_PollEvent`), calling the real one through `dlsym(RTLD_NEXT, ...)`.
- **.NET, Unity, MonoGame**: Harmony runtime patches with prefix and postfix methods on any method, including private ones. For Unity, BepInEx loads the patch plugin into the game at startup.

## Provenance

Say where each perceived line comes from, so a reader (and `--strict`) can tell the game's words from yours. `playtrace.game(text)` is read from the running game, `playtrace.derived(text, rule)` is computed from game state by a rule you state (`"distance = |x_you - x_it|"`), `playtrace.authored(text)` is your own judgement (place names the game lacks, hints), and `playtrace.line(source, text, rule)` is the general form. `playtrace.perception{tick=..., t_ms=..., mode=..., lines={...}}` fills `text` with the lines joined by `"\n"`. Entities take `source` / `sources = {name = "authored"}`, ui takes `sources`, events take `sources = {place = "authored"}`. Never restate game data, only read or derive it: the `provenance` check flags a game-sourced position that drifts from the drawn sprite. See PROTOCOL.md, "Provenance"; `examples/counter.lua` uses the helpers; self-tests: `luajit sdk/lua/test_provenance.lua`.

## Porting existing adapters

The hawkthorne adapter is not ported yet; it is part of the SDK's source material. What it hand-rolls and what replaces it:

### hawkthorne (`playtrace/`)

| hand-rolled | SDK |
|---|---|
| `json.lua`, `canonical.lua` | `playtrace.json`, `playtrace.canonical` (`serialize` is `dump`, `hash` is the same FNV-1a); delete both copies. |
| the bottom `for line in io.lines()` loop (xpcall, encode fallback, null id, `ok = {}`) and the `print` redirect to stderr | `playtrace.run(ops)` (it redirects `print`). |
| `love_stub.lua` | `playtrace.love.stub`: `require("love_stub")` becomes `Stub.install{ root = ".", width = 1056, height = 672 }`. `Stub.time = tick * DT` becomes `Stub.set_tick(tick)`, and `Stub.dt` replaces `DT`. `Stub.held`, `Stub.saves` and `Stub.quit` keep their names. |
| the `tmx_to_lua.py` hook in the stub's `filesystem` (`mapSource`) | the one game-specific piece. Keep it: after `Stub.install`, wrap `love.filesystem.read/getInfo/load` to serve `maps/<name>.lua` from the converter. |
| `Stub.capture = {}`, then `love.draw()`, then `Stub.capture = nil`, with `{ text, x, y }` items | `local frame = Capture.draw()`. `frame.texts` now carries `limit`, `align`, `w`, `h`, `size` and transformed x/y; `frame.draws[i].image` is the same file path, so the "arrow" cursor test becomes `d.image and d.image:find("arrow")`. `Capture.reading_order` replaces the adapter's sort. |
| sfx log via a `TEsound.playSfx` wrapper | `Stub.played` records every `source:play()` with its tick; keep the TEsound wrapper if you want sfx names. |
| the `pairs()` order fixes (HardonCollider, hump Timer, tween) | `playtrace.det.install_pairs()` makes every `pairs` in the game sorted, installed before the game loads; see PROTOCOL.md, "Common causes of replay divergence" for what else can diverge. |
| `Canonical.serialize(dump)` and `stateHash` | `ops.state_table` (plus `skip` for the cycle roots), or `canonical.hash(canonical.dump(...))` to keep old hashes. |
