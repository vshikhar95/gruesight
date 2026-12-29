-- playtrace adapter for Mari0 AE (protocol: PROTOCOL.md in the playtrace repo). Runs the game's own Lua under
-- plain luajit with playtrace.love.stub. cwd = the game root.   luajit tools/playtrace/adapter.lua
local here = debug.getinfo(1, "S").source:match("^@(.*/)") or "./"
local SDK = here .. "sdk/" -- SDK copied in by `playtrace adapter fetch`, so pinned snapshots carry it
package.path = "./?.lua;./?/init.lua;" .. here .. "?.lua;" .. SDK .. "?.lua;" .. SDK .. "?/init.lua"
-- the game prints while loading and run() only redirects print once the loop starts
print = function(...) io.stderr:write(select("#", ...) > 0 and tostring((...)) or "", "\n") end

local playtrace = require("playtrace")
local Stub = require("playtrace.love.stub")
local Capture = require("playtrace.love.capture")
local Shims = require("shims")

local TICK_RATE, SCALE, TILE = 60, 2, 16 -- config default scale 2; world units are 1x pixels (1 tile = 16)
local SCREEN = { w = 25 * TILE * SCALE, h = 14 * TILE * SCALE }
local KEY = { left = "a", right = "d", up = "w", down = "s", run = "lshift", jump = "space", use = "e", reload = "r" }
local BUTTONS = { "left", "right", "up", "down", "run", "jump", "use", "reload", "portal1", "portal2" }

---------------------------------------------------------------------------------------------------
-- Determinism. LuaJIT orders string keys per process; the game iterates string-keyed tables with pairs() in
-- physics and update loops (objects, enemy lists...). Make pairs() sorted for any table with a string key.
do
  local next, sort, type = next, table.sort, type
  local rank = { number = 1, string = 2 }
  local function lt(a, b)
    local ra, rb = rank[type(a)] or 3, rank[type(b)] or 3
    if ra ~= rb then return ra < rb end
    if ra == 3 then return false end
    return a < b
  end
  function pairs(t)
    local keys, n, mixed = {}, 0, false
    for k in next, t do
      n = n + 1; keys[n] = k
      if type(k) == "string" then mixed = true end
    end
    if not mixed then return next, t, nil end
    sort(keys, lt)
    local i = 0
    return function()
      while true do
        i = i + 1
        local k = keys[i]
        if k == nil then return nil end
        local v = t[k]
        if v ~= nil then return k, v end
      end
    end
  end
end

---------------------------------------------------------------------------------------------------
Stub.install{ root = ".", width = SCREEN.w, height = SCREEN.h, tick_rate = TICK_RATE }
Shims.install()
dofile("main.lua")
love.load({})
assert(width * 16 * scale == SCREEN.w, "screen size changed: " .. width .. "x" .. scale)

-- Text: the game draws glyph by glyph (love.graphics.draw(fontimage, glyphquad, ...)); turn each glyph into a
-- one-character print so Capture sees it (grouped back into words in `screen_text`).
do
  local glyph = {}
  for c, q in pairs(fontquads) do glyph[q] = c end
  local draw = love.graphics.draw
  love.graphics.draw = function(img, q, x, y, r, sx, sy, ...)
    if img == fontimage and glyph[q] then return love.graphics.print(glyph[q], x, y, 0, sx, sy) end
    if img == fontbackimage then return end
    return draw(img, q, x, y, r, sx, sy, ...)
  end
end

---------------------------------------------------------------------------------------------------
-- State shared by the hooks below.
local S = { tick = 0, events = {}, held = {}, snd = {}, ids = setmetatable({}, { __mode = "k" }), nid = 0, played = 0 }

local function emit(kind, data) S.events[#S.events + 1] = { tick = S.tick, kind = kind, data = data or {} } end
local function level_name() return tostring(marioworld) .. "-" .. tostring(mariolevel) end
local function player() return objects and objects.player and objects.player[1] end

-- game states a run can sit in; anything else (the menu after "game over") makes the adapter restart the level
local KEEP = { game = true, levelscreen = true, sublevelscreen = true, gameover = true, mappackfinished = true, dclevelscreen = true }
local ENEMY, ITEM, HAZARD = {}, {}, {}
for _, n in ipairs({ "mushroom", "oneup", "threeup", "poisonmush", "flower", "star", "leaf" }) do ITEM[n] = true end
for _, n in ipairs({ "bulletbill", "cannonball", "brofireball", "hammer", "boomerang", "upfire", "longfire", "wrench", "spikeball" }) do HAZARD[n] = true end
local PROP = { platform = true, spring = true, vine = true, powblock = true, seesawplatform = true }

-- Game hooks: scene / attempt / retry / success / portal and block events come from the game's own functions.
local function hook(tbl, name, f)
  local orig = tbl[name]
  tbl[name] = function(...) return f(orig, ...) end
end
hook(_G, "startlevel", function(orig, level, reason, ...)
  orig(level, reason, ...)
  S.prev, S.fresh, S.wasdead, S.size = nil, true, false, nil -- new level: new objects
  S.orig = {}
  for x = 1, mapwidth do for y = 1, mapheight do S.orig[x * 100 + y] = map[x][y][1] end end
  local sub = type(level) == "number" and level ~= 0
  emit("scene", { place = "WORLD " .. level_name() .. (sub and (" SUBLEVEL " .. level) or "") })
  if type(level) ~= "number" then
    S.challenge = level_name()
    if S.died then emit("retry", { challenge = S.challenge, reason = S.died }); S.died = nil
    else emit("attempt", { challenge = S.challenge }) end
  end
end)
hook(_G, "levelscreen_load", function(orig, reason, ...)
  if reason == "next" and S.challenge then emit("success", { challenge = S.challenge }) end
  return orig(reason, ...)
end)
hook(_G, "hitblock", function(orig, x, y, ...)
  emit("block_hit", { x = x, y = y, tile = map[x] and map[x][y] and map[x][y][1] })
  return orig(x, y, ...)
end)
hook(_G, "shootportal", function(orig, pl, i, x, y, dir, ...)
  emit("portal_shot", { portal = i, angle = math.floor(math.deg(dir) + 0.5) })
  return orig(pl, i, x, y, dir, ...)
end)
hook(mario, "die", function(orig, self, how, ...) S.diehow = how; return orig(self, how, ...) end)
-- flight detector inputs (consumed within the tick they fire): a stomp bounce restarts a flight in the air, a spring launch
-- is a takeoff whose cause the flags cannot tell from a fall
hook(mario, "stompbounce", function(orig, self, ...) S.bounce = true; return orig(self, ...) end)
hook(mario, "stompenemy", function(orig, self, ...) S.bounce = true; return orig(self, ...) end) -- most stomps (goomba, koopa) go here
hook(mario, "leavespring", function(orig, self, ...) S.launch = true; return orig(self, ...) end)
hook(mario, "leavespringgreen", function(orig, self, ...) S.launch = true; return orig(self, ...) end)

---------------------------------------------------------------------------------------------------
-- Actors: everything that moves and matters (enemies, items, hazards, platforms) as { kind, name, o }.
local LISTS -- built on first use: the game defines `enemies` (its list of enemy classes) in game_load
local function build_lists()
  for _, n in ipairs(enemies) do ENEMY[n] = true end
  LISTS = {}
  for n in pairs(ENEMY) do LISTS[#LISTS + 1] = n end
  for _, set in ipairs({ ITEM, HAZARD, PROP }) do for n in pairs(set) do LISTS[#LISTS + 1] = n end end
  LISTS[#LISTS + 1] = "enemy"
  table.sort(LISTS)
end

local function kind_of(list)
  if ENEMY[list] or HAZARD[list] or list == "enemy" then return "enemy" end
  return ITEM[list] and "item" or "prop"
end

local function actors()
  if not LISTS then build_lists() end
  local out = {}
  for _, list in ipairs(LISTS) do
    for _, o in pairs(objects[list] or {}) do
      if type(o) == "table" and o.x and o.width and not o.dead then
        local id = S.ids[o]
        if not id then S.nid = S.nid + 1; id = list .. "#" .. S.nid; S.ids[o] = id end
        out[#out + 1] = { id = id, kind = kind_of(list), name = list == "enemy" and tostring(o.t or o.name or "enemy") or list, o = o }
      end
    end
  end
  return out
end

local function visible(o) return o.x + o.width > xscroll and o.x < xscroll + width and o.y + o.height > yscroll and o.y < yscroll + 14 end

local function side_of(o)
  if o.x > xscroll + width - 1 then return "right edge" elseif o.x + o.width < xscroll + 1 then return "left edge" end
  if o.y + o.height < yscroll + 1 then return "top edge" elseif o.y > yscroll + 14 - 1 then return "bottom edge" end
  return "spawn point" -- spawned in view (enemy groups, pipes), not from an edge
end

local MUSIC = { overworld = true, underground = true, castle = true, underwater = true, starmusic = true, princessmusic = true }
local SIZE = { "small", "big", "fire" }

-- Diff the world against the previous tick and emit events.
local function observe()
  -- actors enter when they come into view and exit when they leave it or die
  local cur, alive, p = {}, {}, player()
  for _, a in ipairs(actors()) do
    if a.kind == "enemy" then
      alive[a.id] = a.o
      if visible(a.o) then cur[a.id] = { name = a.name, o = a.o } end
    end
  end
  local prev, fresh = S.prev, S.fresh
  if prev then
    for id, a in pairs(prev) do
      if not cur[id] then
        local o = alive[id]
        emit("actor_exit", { actor = id, id = id,
          to = o and ("the " .. side_of(o)) or a.o.y > yscroll + 13 and "the pit" or "the graveyard" })
      end
    end
  end
  for id, a in pairs(cur) do
    if not (prev and prev[id]) and (prev or fresh) then
      emit("actor_enter", { actor = id, id = id, from = fresh and "level start" or side_of(a.o) })
    end
  end
  S.prev, S.fresh = cur, false

  if p and gamestate == "game" then
    if p.dead and not S.wasdead then
      local how = S.diehow
      S.died = (how == "pit" or how == "time") and how or "enemy"
      emit("fail", { challenge = S.challenge, reason = S.died })
    end
    S.wasdead = p.dead
    if S.size and p.size > S.size then emit("powerup", { size = SIZE[p.size] or ("form " .. p.size) }) end
    S.size = p.size
  end
  if S.coins ~= mariocoincount then
    if S.coins then emit("coin", { coins = mariocoincount }) end
    S.coins = mariocoincount
  end
  for i = S.played + 1, #Stub.played do
    local path = Stub.played[i].path
    local name = path:match("([^/]+)%.%a+$") or path
    S.snd[#S.snd + 1] = { id = name, kind = MUSIC[name] and "music" or "sfx", source = path, tick = S.tick }
    if MUSIC[name] then emit("music_cue", { track = name, action = "start" }) else emit("sfx", { name = name }) end
  end
  S.played = #Stub.played
  if #S.snd > 40 then -- keep the latest music track and the effects still audible
    local keep, music = {}, nil
    for _, x in ipairs(S.snd) do if x.kind == "music" then music = x elseif S.tick - x.tick <= 30 then keep[#keep + 1] = x end end
    S.snd = keep
    if music then table.insert(S.snd, 1, music) end
  end
end

---------------------------------------------------------------------------------------------------
-- Experimental flight events (facts-channels-0 11.3): takeoff / apex / land, detected every game tick from Mario's
-- state. F is the detector state (in state_table, so it is hashed and dumped). Positions: centre of Mario, integer
-- tenths of a tile for events, raw tiles (y down) inside F so apex ties are decided unrounded.
local F
local function flight_reset() F = { id = 0, first = true, sup = true, air = false } end
flight_reset()

local function tenths(v) return v >= 0 and math.floor(v * 10 + 0.5) or -math.floor(-v * 10 + 0.5) end
local ORDER = { land = 1, takeoff = 2, apex = 3 }

local function detect()
  local p = player()
  local out = {}
  local function ev(kind, flight, x, y, extra)
    local d = { flight = flight, x = tenths(x), y = tenths(y) }
    for k, v in pairs(extra or {}) do d[k] = v end
    out[#out + 1] = { kind = kind, data = d }
  end
  local function apex_now() -- emit the pending apex (the flight ended or got strictly worse)
    if F.air and not F.apexed and F.by < F.ty then
      F.apexed = true
      ev("apex", F.id, F.bx, F.by, { at_tick = F.bt })
    end
  end
  -- not a flight: no player, level change, death, pipe/vine/flag animations, swimming, climbing a fence
  local excluded = not p or gamestate ~= "game" or p.dead or p.animation or p.vine or p.water or p.fence
  if excluded then
    F.first, F.air = true, false
  else
    local x, y = p.x + p.width / 2, p.y + p.height / 2
    local sup = not (p.falling or p.jumping) or p.spring or p.springgreen or false
    local held = S.held.jump
    local function takeoff(cause)
      F.id, F.air, F.apexed = F.id + 1, true, false
      F.tx, F.ty, F.bx, F.by, F.bt = F.px or x, F.py or y, F.px or x, F.py or y, S.tick
      ev("takeoff", F.id, F.tx, F.ty, { cause = cause })
    end
    if F.first then -- tick 0 / first tick after a level start or exclusion: no transition
      F.first, F.px, F.py = false, nil, nil
      if not sup then F.px, F.py = x, y; takeoff("other"); F.px, F.py = nil, nil end
    elseif F.air and sup then
      apex_now()
      ev("land", F.id, x, y, nil)
      F.air = false
    elseif F.air and S.bounce and p.speedy < 0 then -- stomp bounce: a new flight from the air
      apex_now()
      F.px, F.py = x, y
      takeoff(held and "jump" or "other")
      F.px, F.py = nil, nil
    elseif not F.air and F.sup and not sup then
      local cause = (S.launch and (held and "jump" or "other")) or (p.jumping and "jump") or (p.falling and "fall") or "other"
      takeoff(cause)
    end
    if F.air and not F.apexed then
      if y <= F.by then F.bx, F.by, F.bt = x, y, S.tick
      elseif F.by < F.ty then apex_now() end
    end
    F.sup, F.px, F.py = sup, x, y
  end
  S.bounce, S.launch = nil, nil
  table.sort(out, function(a, b)
    if a.kind ~= b.kind then return ORDER[a.kind] < ORDER[b.kind] end
    return a.data.flight < b.data.flight
  end)
  for _, e in ipairs(out) do emit(e.kind, e.data) end
end

---------------------------------------------------------------------------------------------------
-- Start a level as the menu would (newgame -> game_load -> level screen -> startlevel), skipping the screens.
local function start(name)
  local w, l = name:match("^(%d+)-(%w+)$")
  S.start = name
  game_load(tonumber(w), true)
  mariolevel = tonumber(l) or l
  levelscreentimer = blacktime + 1
  love.update(Stub.dt) -- levelscreen_update -> startlevel
  love.update(Stub.dt) -- consumed by startlevel's skipupdate
  love.draw()
  S.coins, S.diehow = mariocoincount, nil
  F.first, F.air = true, false -- a new level: no flight carries over (ids keep counting)
end


local ops = {}

local STARTS = {}
for w = 1, 8 do for l = 1, 4 do STARTS[#STARTS + 1] = w .. "-" .. l end end

function ops.hello()
  return {
    protocol = "playtrace/0", game = "mari0-ae", game_version = tostring(VERSIONSTRING), tick_rate = TICK_RATE,
    screen = SCREEN, buttons = BUTTONS, capabilities = { "blind", "assisted", "state_dump", "layout" },
    starts = STARTS, continuous_starts = { "1-1" },
    event_kinds = {
      { kind = "scene", standard = "scene", description = "a level or sublevel started", fields = { place = "WORLD w-l [SUBLEVEL n]" } },
      { kind = "attempt", standard = "attempt", description = "a level attempt began", fields = { challenge = "w-l" } },
      { kind = "fail", standard = "fail", description = "Mario died", fields = { challenge = "w-l", reason = "pit | enemy | time" } },
      { kind = "retry", standard = "retry", description = "Mario respawned after dying (or a game over restart)", fields = { challenge = "w-l", reason = "pit | enemy | time | game over" } },
      { kind = "success", standard = "success", description = "the level was cleared (flagpole or castle)", fields = { challenge = "w-l" } },
      { kind = "actor_enter", standard = "actor_enter", description = "an enemy or hazard appeared", fields = { actor = "name", id = "stable id", from = "edge or 'level start'" } },
      { kind = "actor_exit", standard = "actor_exit", description = "an enemy or hazard left or died", fields = { actor = "name", id = "stable id", to = "edge, the pit or the graveyard" } },
      { kind = "music_cue", standard = "music_cue", description = "a music track started", fields = { track = "name", action = "start" } },
      { kind = "sfx", standard = "sfx", description = "a sound effect played", fields = { name = "sound name" } },
      { kind = "coin", description = "the coin counter changed", fields = { coins = "total" } },
      { kind = "powerup", description = "Mario grew or got a flower", fields = { size = "big | fire" } },
      { kind = "block_hit", description = "a block was hit from below", fields = { x = "tile x", y = "tile y", tile = "tile id" } },
      { kind = "takeoff", description = "Mario left the ground (experimental flight event)", fields = { flight = "flight id, 1.. per reset", x = "tenths of a tile, centre of Mario", y = "tenths of a tile, y down; the last grounded position (the current one for a stomp bounce)",
        cause = "jump | fall | other. A walk-off is fall; a jump is jump; a stomp bounce or spring launch starts a NEW flight (the old one closes without a land) and is jump if the jump button is held at that tick, else other" } },
      { kind = "apex", description = "highest point of a flight (experimental flight event); absent if the flight never rose above its takeoff", fields = { flight = "flight id", x = "tenths of a tile", y = "tenths of a tile, the true apex (minimum y)", at_tick = "the tick the apex was reached; the event is stamped one tick later (or at the land tick)" } },
      { kind = "land", description = "Mario is supported again (experimental flight event). Pipes, vines, flag, death, swimming and level changes are not flights: an open flight is dropped with no land", fields = { flight = "flight id", x = "tenths of a tile", y = "tenths of a tile" } },
      { kind = "portal_shot", description = "a portal was shot", fields = { portal = "1 (blue) or 2 (orange)", angle = "degrees, 0 = up, -90 = right, 90 = left" } },
    },
    hints = {
      "Time is frozen between commands; `step N buttons...` advances N frames (60 per second). Dying 3 times restarts the level with 3 lives.",
      "Controls: left/right walk, run = hold to run (faster), jump = hold for a higher jump (release it before the next jump), up/down, use, reload.",
      "told: Walking ~6.4 tiles/s, running ~9 tiles/s. A short jump tap (4 frames) rises ~2.4 tiles; holding jump 30 frames rises ~5 tiles and covers ~6 tiles sideways while running.",
      "told: Stomp enemies by landing on them. Pits kill. Hit ? and brick blocks from below. Time runs out at 0 (the clock shows 400 at the start and counts ~2.5 per second).",
      "told: Portal gun: portal1 (blue) and portal2 (orange) shoot a portal in the aim direction. Aim = the way Mario faces; hold up for 45 degrees up, down for 45 degrees down, up+down for straight up. Portals only stick to flat portalable tiles (not all ground/bricks).",
      "The grid in the observation is one character per tile, @ is Mario; read the 'Nearby' and 'Pits' lines for distances in tiles.",
    },
  }
end

function ops.reset(req)
  math.randomseed(req.seed); math.random(); math.random()
  love.math.setRandomSeed(req.seed)
  menu_load() -- the title screen the intro would reach
  S.played = #Stub.played
  S.events, S.tick = {}, 0
  Stub.set_tick(0)
  flight_reset()
  start(req.start)
  observe()
  detect()
  local events = S.events
  S.events = {}
  return { tick = 0, events = playtrace.json.array(events) }
end

---------------------------------------------------------------------------------------------------
-- Input. Keyboard edges become love.keypressed/keyreleased; portal buttons become mouse clicks aimed at a point
-- 8 tiles from Mario along the aim direction. S.held persists across steps (split-invariance).
local function aim(want)
  local p = player()
  if not p or gamestate ~= "game" then return end
  local a = math.rad((want.up and want.down) and 90 or want.up and 45 or want.down and -45 or 0)
  local dx, dy = (p.animationdirection == "left" and -1 or 1) * math.cos(a) * 8, -math.sin(a) * 8
  local px, py = p.x + p.portalsourcex - xscroll, p.y + p.portalsourcey - yscroll - .5
  Shims.mouse.x, Shims.mouse.y = (px + dx) * TILE * scale, (py + dy) * TILE * scale
  p:updateangle()
end

local function press_edges(want)
  aim(want)
  for _, b in ipairs(BUTTONS) do
    local now, was = want[b] or false, S.held[b] or false
    if now ~= was then
      S.held[b] = now
      local n = b == "portal1" and 1 or b == "portal2" and 2
      if n then
        Shims.mouse.down[n] = now
        local mx, my = Shims.mouse.x, Shims.mouse.y
        if now then love.mousepressed(mx, my, n) else love.mousereleased(mx, my, n) end
      else
        Stub.held[KEY[b]] = now
        if now then love.keypressed(KEY[b], KEY[b], false) else love.keyreleased(KEY[b], KEY[b]) end
      end
    end
  end
end

function ops.step(req)
  local want = {}
  for _, b in ipairs(req.buttons or {}) do want[b] = true end
  S.events = {}
  for _ = 1, req.frames do
    S.tick = S.tick + 1
    Stub.set_tick(S.tick)
    press_edges(want)
    love.update(Stub.dt)
    love.draw() -- the game's camera globals (xscroll...) are set by its draw, which its update reads: draw every frame
    if not KEEP[gamestate] then -- game over screen finished: the menu is next, so start the same level again
      S.died = "game over"
      menu_load()
      start(S.start)
    end
    observe()
    detect()
  end
  return { tick = S.tick, events = playtrace.json.array(S.events) }
end

---------------------------------------------------------------------------------------------------
-- Observation. Text on screen, then (in a level) a tile grid around the camera and a list of what is near.
local function screen_text(frame)
  local rows, row = {}, nil
  for _, t in ipairs(Capture.reading_order(frame.texts, 2)) do
    local adv = t.h -- glyphs are 8 px wide * the same scale as their height
    if row and math.abs(t.y - row.y) <= 2 then
      local gap = t.x - row.end_x
      if gap > adv * 0.5 then row.s = row.s .. string.rep(" ", math.min(math.floor(gap / adv + 0.5), 4)) end
      row.s, row.end_x = row.s .. t.text, t.x + (#t.text == 1 and adv or t.w)
    else
      row = { y = t.y, s = t.text, end_x = t.x + (#t.text == 1 and adv or t.w) }
      rows[#rows + 1] = row
    end
  end
  local out = {}
  for i, r in ipairs(rows) do out[i] = r.s end
  return table.concat(out, "\n")
end

local function tile_char(x, y)
  local c = map[x] and map[x][y]
  local id = c and c[1]
  local q = id and tilequads[id]
  if not q then return "." end
  if q.coin then return "o" end
  if q.collision then
    if q.invisible then return "." end
    if id >= 112 and id <= 118 then return "u" end
    return q.breakable and "B" or q.coinblock and "?" or "#"
  end
  return q.platform and "=" or q.water and "~" or "."
end

local function column_has_floor(x)
  for y = 1, mapheight do
    local q = tilequads[map[x][y][1]]
    if q and q.collision and not q.invisible then return true end
  end
end

local function rel(dx) return dx == 0 and "here" or (math.abs(dx) .. (dx > 0 and " right" or " left")) end

local function view(p)
  local x0, y0 = math.floor(xscroll) + 1, math.floor(yscroll) + 1
  local cx, cy = math.floor(p.x + p.width / 2) + 1, math.floor(p.y + p.height / 2) + 1
  local grid, pits = {}, {}
  for r = 0, 13 do
    grid[r + 1] = {}
    for c = 0, width - 1 do
      local x, y = x0 + c, y0 + r
      grid[r + 1][c + 1] = (x >= 1 and x <= mapwidth and y >= 1 and y <= mapheight) and tile_char(x, y) or " "
    end
  end
  for c = 0, width - 1 do
    local x = x0 + c
    if x >= 1 and x <= mapwidth and not column_has_floor(x) then
      pits[#pits + 1] = x
      for r = 12, 14 do grid[r][c + 1] = ":" end
    end
  end
  local lines, seen = {}, {}
  for _, a in ipairs(actors()) do
    local o = a.o
    local x, y = math.floor(o.x + o.width / 2) + 1, math.floor(o.y + o.height / 2) + 1
    local ch = a.kind == "prop" and "=" or a.name:sub(1, 1)
    if y >= y0 and y <= y0 + 13 and x >= x0 and x < x0 + width then grid[y - y0 + 1][x - x0 + 1] = ch end
    if a.kind ~= "prop" and x >= x0 - 2 and x < x0 + width + 2 then
      seen[ch] = a.name
      local dy = y - cy
      local mv = o.speedx and (o.speedx > 0.1 and "moving right" or o.speedx < -0.1 and "moving left") or "still"
      lines[#lines + 1] = { d = math.abs(x - cx), s = string.format("%s %s, %s, %s", a.name, rel(x - cx), dy == 0 and "same height" or (math.abs(dy) .. (dy < 0 and " up" or " down")), mv) }
    end
  end
  table.sort(lines, function(a, b) if a.d ~= b.d then return a.d < b.d end return a.s < b.s end)
  if gamestate == "game" and cx >= x0 and cx < x0 + width and cy >= y0 and cy <= y0 + 13 then grid[cy - y0 + 1][cx - x0 + 1] = "@" end
  local out = { "View: 25 columns x 14 rows, 1 character per tile, @ is Mario (column " .. (cx - x0 + 1) .. ", row " .. (cy - y0 + 1) .. ")." }
  for _, row in ipairs(grid) do out[#out + 1] = table.concat(row) end
  local legend = { "# solid (ground, stone, pipe)", "B brick", "? question block", "u used block", "o coin", "= platform", ": pit (no floor)", "~ water" }
  for ch, name in pairs(seen) do legend[#legend + 1] = ch .. " " .. name end
  out[#out + 1] = "Legend: " .. table.concat(legend, ", ")
  local en = {}
  for _, l in ipairs(lines) do en[#en + 1] = l.s end
  out[#out + 1] = "Nearby: " .. (#en > 0 and table.concat(en, "; ") or "nothing")
  if #pits > 0 then
    local spans, s, e = {}, pits[1], pits[1]
    for i = 2, #pits + 1 do
      if pits[i] == e + 1 then e = pits[i] else spans[#spans + 1] = rel(s - cx) .. ", " .. (e - s + 1) .. " wide"; s, e = pits[i], pits[i] end
    end
    out[#out + 1] = "Pits: " .. table.concat(spans, "; ")
  end
  if flagx then out[#out + 1] = "Flagpole: " .. rel(math.floor(flagx) + 1 - cx) end
  return table.concat(out, "\n")
end

local function describe(p)
  local air = (p.falling or p.jumping) and "airborne" or "on the ground"
  if p.dead then return "Mario is dead." end
  return string.format("Mario: %s%s, %s, facing %s%s.", p.dead and "dead, " or "", SIZE[p.size] or ("form " .. p.size), air,
    p.animationdirection, p.ducking and ", ducking" or "")
end

local function entities(p)
  local out = {}
  local function add(id, kind, name, o, facing)
    local sx, sy = (o.x - xscroll) * TILE * scale, (o.y - yscroll) * TILE * scale
    local w, h = o.width * TILE * scale, o.height * TILE * scale
    local on = sx < SCREEN.w and sx + w > 0 and sy < SCREEN.h and sy + h > 0
    out[#out + 1] = { id = id, kind = kind, name = name, drawn = on, scale = scale, facing = facing,
      world = { x = o.x * TILE, y = o.y * TILE, w = o.width * TILE, h = o.height * TILE },
      screen = on and { x = sx, y = sy, w = w, h = h } or playtrace.json.null }
  end
  if p and not p.dead then add("mario", "player", "Mario", p, p.animationdirection) end -- the death animation flies off the map
  for _, a in ipairs(actors()) do add(a.id, a.kind, a.id, a.o, a.o.animationdirection) end
  return out
end

-- love.draw consumes random numbers (it would shift the simulation), so draw with a throwaway RNG
local function draw_frame()
  local random, lrandom = math.random, love.math.random
  local function fixed(m, n) return n and m or m and 1 or 0.5 end
  math.random, love.math.random = fixed, fixed
  local ok, frame = pcall(Capture.draw)
  math.random, love.math.random = random, lrandom
  return assert(ok and frame or nil, frame)
end

function ops.perceive(req)
  local p = player()
  local frame = draw_frame()
  local text = { screen_text(frame) }
  local in_level = gamestate == "game" and p
  if in_level then text[#text + 1] = describe(p); text[#text + 1] = view(p) end
  if req.mode == "assisted" then
    text[#text + 1] = string.format("[assisted] tick %d, state %s, world %s, lives %s, time %.2f, score %s, coins %s", S.tick, gamestate,
      level_name(), tostring(mariolives and mariolives[1]), mariotime or 0, tostring(marioscore), tostring(mariocoincount))
    if p then
      text[#text + 1] = string.format("[assisted] mario tile x=%.3f y=%.3f speed=(%.2f, %.2f) size=%s controls=%s animation=%s invincible=%s portals=%s",
        p.x, p.y, p.speedx, p.speedy, p.size, tostring(p.controlsenabled), tostring(p.animation), tostring(p.invincible), tostring(p.portals))
    end
  end
  -- stub sources never finish: the latest music track plays on, an effect counts as audible for half a second
  local sounds, music = {}, nil
  for _, s in ipairs(S.snd) do
    if s.kind == "music" then music = s end
    if s.kind == "sfx" and S.tick - s.tick <= 30 then sounds[#sounds + 1] = s end
  end
  if music then sounds[#sounds + 1] = music end
  for i, s in ipairs(sounds) do sounds[i] = { id = s.id, kind = s.kind, source = s.source, position_s = (S.tick - s.tick) / TICK_RATE, gain = 1 } end
  return { tick = S.tick, t_ms = S.tick * 1000 / TICK_RATE, mode = req.mode, text = table.concat(text, "\n"), sounds = playtrace.json.array(sounds),
    entities = in_level and playtrace.json.array(entities(p)) or nil }
end

-- Sprites only: the visible entities (no tile scenery, no HUD labels).
function ops.layout()
  local items = {}
  for i, e in ipairs(gamestate == "game" and player() and entities(player()) or {}) do
    if e.drawn then
      items[#items + 1] = { id = "sprite:" .. e.id, kind = "sprite", entity = e.id, box = e.screen, scale = scale, z = i, alpha = 1 }
    end
  end
  return { tick = S.tick, camera = { x = xscroll * TILE, y = yscroll * TILE, zoom = scale, w = SCREEN.w, h = SCREEN.h }, items = playtrace.json.array(items) }
end

---------------------------------------------------------------------------------------------------
-- state_hash / state_dump come from this whitelist (no object references, no cycles).
function ops.state_table()
  local p = player()
  local st = { gamestate = gamestate, world = marioworld, level = mariolevel, sublevel = mariosublevel, score = marioscore,
    coins = mariocoincount, lives = mariolives and mariolives[1], time = mariotime, xscroll = xscroll, yscroll = yscroll,
    finished = levelfinished, held = S.held, challenge = S.challenge, died = S.died, flight = F }
  if p then
    st.mario = { x = p.x, y = p.y, sx = p.speedx, sy = p.speedy, size = p.size, dead = p.dead, falling = p.falling, jumping = p.jumping,
      ducking = p.ducking, invincible = p.invincible, animation = tostring(p.animation), dir = p.animationdirection,
      controls = p.controlsenabled, angle = p.pointingangle }
    local pt = p.portal
    if pt then st.portals = { x1 = pt.x1, y1 = pt.y1, f1 = pt.facing1, x2 = pt.x2, y2 = pt.y2, f2 = pt.facing2 } end
  end
  if objects then
    st.actors = {}
    for _, a in ipairs(actors()) do st.actors[a.id] = { x = a.o.x, y = a.o.y, sx = a.o.speedx, sy = a.o.speedy, name = a.name } end
  end
  if S.orig and map then
    st.tiles = {}
    for x = 1, mapwidth do for y = 1, mapheight do
      local id = map[x][y][1]
      if id ~= S.orig[x * 100 + y] then st.tiles[x .. "," .. y] = id end
    end end
  end
  return st
end

playtrace.run(ops)
