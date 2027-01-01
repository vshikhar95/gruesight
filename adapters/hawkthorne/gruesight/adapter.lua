-- SPDX-License-Identifier: Apache-2.0 AND LicenseRef-MIT-no-advertising AND BSD-3-Clause
-- gruesight adapter for Journey to the Center of Hawkthorne (protocol: PROTOCOL.md in the gruesight repo).
-- Runs the game's own src/ code under plain luajit with gruesight/love_stub.lua; cwd must be src/.
--   luajit ../gruesight/adapter.lua
local here = debug.getinfo(1, "S").source:match("^@(.*/)") or "./"
package.path = "./?.lua;./?/init.lua;" .. here .. "?.lua;" .. package.path

local json = require("json")
local Canonical = require("canonical")
local Stub = require("love_stub")

local DT, TILE, SCALE = 1 / 60, 24, 2 -- the game draws at 0.5 scale: 1 world unit = 2 screen px
local SCREEN = { w = 1056, h = 672 }
local BUTTONS = { "left", "right", "up", "down", "jump", "attack", "interact", "select", "start" }
local KEY = { left = "left", right = "right", up = "up", down = "down", jump = "space", attack = "a",
  interact = "d", select = "s", start = "escape" }
local STARTS = { "studyroom", "title" }
local SETTINGS = { character = "abed", costume = "base" }

local EVENT_KINDS = {
  { kind = "level_enter", standard = "scene", description = "a level (map) became the current gamestate",
    fields = { place = "map title and level name", level = "level id", door = "door the player arrived at?" } },
  { kind = "screen", description = "a non-level gamestate (menu, splash, overworld) became current", fields = { name = "state name" } },
  { kind = "actor_enter", standard = "actor_enter", description = "an NPC or enemy is in the level on arrival, or spawned",
    fields = { actor = "name", id = "entity id", from = "where it first appears relative to the screen (above, left edge, right edge), if off screen" } },
  { kind = "actor_exit", standard = "actor_exit", description = "an NPC or enemy was removed or died", fields = { actor = "name", id = "entity id", to = "why" } },
  { kind = "dialogue_line", standard = "dialogue_line", description = "a dialog page became visible", fields = { line = "full page text", page = "int", pages = "int" } },
  { kind = "dialogue_end", description = "the dialog box closed", fields = {} },
  { kind = "prompt", description = "a yes/no style prompt opened (not a choice yet)", fields = { message = "question", options = "[string]" } },
  { kind = "choice", standard = "choice", description = "a prompt option was committed", fields = { options = "[string]", picked = "string", message = "question" } },
  { kind = "hurt", description = "the player lost health", fields = { health = "int", damage = "int" } },
  { kind = "heal", description = "the player gained health", fields = { health = "int" } },
  { kind = "death", standard = "fail", description = "the player died", fields = { reason = "string", challenge = "level id" } },
  { kind = "respawn", standard = "retry", description = "the player is alive again after a death", fields = { reason = "string", challenge = "level id" } },
  { kind = "money", description = "the player's coins changed", fields = { money = "int", delta = "int" } },
  { kind = "enemy_dead", description = "an enemy died", fields = { enemy = "name", id = "entity id" } },
  { kind = "music", standard = "music_cue", description = "the music track changed", fields = { track = "string", action = "start|stop" } },
  { kind = "sfx", description = "a sound effect was played", fields = { name = "string" } },
}

---------------------------------------------------------------------------------------------------
local S = { tick = 0, held = {}, events = {}, prev = nil, sfx = {}, musicTick = 0 }
local SFX_TICKS = 30 -- an sfx counts as audible for half a second after it fires (stub sources have no length)

local stateName -- defined below; emit needs it

local function emit(kind, data)
  local st = S.GS and S.GS.currentState()
  S.events[#S.events + 1] = { tick = S.tick, kind = kind, span = st and ((st.isLevel and "level:" or "screen:") .. stateName(st)) or nil, data = data or {} }
end

local function level() local st = S.GS.currentState(); return st and st.isLevel and st or nil end

function stateName(st)
  if not st then return "?" end
  if type(st.name) == "string" then return st.name end
  local found
  for k, v in pairs(package.loaded) do if v == st and (not found or k < found) then found = k end end
  return found or "?"
end

local function boxOf(n)
  local p = n.position or n
  local x = p.x or (n.node and n.node.x) or 0
  local y = p.y or (n.node and n.node.y) or 0
  local w = n.width or n.bb_width or (n.node and n.node.width) or TILE
  local h = n.height or n.bb_height or (n.node and n.node.height) or TILE
  -- map properties are strings ("54"); the wire wants numbers
  return { x = tonumber(x) or 0, y = tonumber(y) or 0, w = tonumber(w) or TILE, h = tonumber(h) or TILE }
end

local function nodeType(n) return (n.node and n.node.type ~= "" and n.node.type) or n.nodeType or n.type end
local function isEnemy(n) return n.attackingWorld ~= nil and n.hp ~= nil end
local function isNpc(n) return nodeType(n) == "npc" end
local function nameOf(n)
  if isEnemy(n) then return type(n.type) == "string" and n.type or "enemy" end
  local nm = n.name ~= "" and n.name or (n.node and n.node.name ~= "" and n.node.name) or nil
  return type(nm) == "string" and nm or nodeType(n) or "thing"
end

-- Stable ids: type + map position at the time the node was first seen (nodes move, the map slot doesn't).
local ids = setmetatable({}, { __mode = "k" })
local function idOf(n)
  if not ids[n] then
    local b, nm = boxOf(n), nameOf(n)
    ids[n] = (isEnemy(n) and "enemy:" or (nodeType(n) or "node") .. ":") .. nm .. "@" .. math.floor(b.x) .. "," .. math.floor(b.y)
  end
  return ids[n]
end

local function kindOf(n)
  if isEnemy(n) then return "enemy" elseif isNpc(n) then return "character" end
  local t = nodeType(n)
  if t == "door" or t == "spawn" or t == "material" or t == "info" or t == "savepoint" then return "prop" end
  return "scenery"
end

local function placeOf(st)
  local title = st.map and st.map.properties and st.map.properties.title
  local nm = st.name:gsub("[-_]", " ")
  return (title and title ~= "" and (title .. " - ") or "") .. nm
end

local function track(path) return path and path:match("([^/]+)%.ogg$") or path end

-- A small observation used only for diffing between ticks (never for perceive).
local function observe()
  local st = S.GS.currentState()
  local o = { state = stateName(st), isLevel = st and st.isLevel, music = S.sound.musicPlaying, actors = {} }
  local lv = level()
  if lv and lv.player then
    local p = lv.player
    o.health, o.money, o.dead = p.health, p.money, p.dead
    for _, n in ipairs(lv.nodes) do
      if (isEnemy(n) or isNpc(n)) and not n.dead then o.actors[idOf(n)] = { name = nameOf(n), box = boxOf(n) } end
    end
  end
  local d = S.Dialog.currentDialog
  if d and d.messages then o.dialog, o.line = d, d.line end
  return o
end

local function sortedPairs(t)
  local keys = {}
  for k in pairs(t) do keys[#keys + 1] = k end
  table.sort(keys)
  local i = 0
  return function() i = i + 1; if keys[i] ~= nil then return keys[i], t[keys[i]] end end
end

local function diff()
  local o, p = observe(), S.prev
  S.prev = o
  if not p then return end
  if o.state ~= p.state then
    local lv = level()
    if lv and lv.name ~= S.lastLevel then
      S.lastLevel = lv.name
      emit("level_enter", { place = placeOf(lv), level = lv.name })
      for id, a in sortedPairs(o.actors) do emit("actor_enter", { actor = a.name, id = id }) end
    elseif not lv then emit("screen", { name = o.state }) end
  elseif o.isLevel then
    for id, a in sortedPairs(o.actors) do
      if not p.actors[id] then
        local b, c = a.box, S.camera
        local from = b.y + b.h < c.y and "above" or b.x + b.w < c.x and "left edge" or b.x > c.x + SCREEN.w / SCALE and "right edge" or nil
        emit("actor_enter", { actor = a.name, id = id, from = from })
      end
    end
    for id, a in sortedPairs(p.actors) do
      local nm = a.name
      if not o.actors[id] then
        if id:match("^enemy:") then emit("enemy_dead", { enemy = nm, id = id }) end
        emit("actor_exit", { actor = nm, id = id, to = id:match("^enemy:") and "defeated" or "gone" })
      end
    end
  end
  if o.health and p.health and o.state == p.state then
    if o.health < p.health then emit("hurt", { health = o.health, damage = p.health - o.health })
    elseif o.health > p.health then emit("heal", { health = o.health }) end
    if o.money ~= p.money then emit("money", { money = o.money, delta = o.money - p.money }) end
  end
  if o.dead and not p.dead then emit("death", { reason = "health reached 0", challenge = o.state }) end
  if p.dead and o.dead == false then emit("respawn", { reason = "respawned after death", challenge = o.state }) end
  if o.music ~= p.music then
    S.musicTick = S.tick
    if p.music then emit("music", { track = track(p.music), action = "stop" }) end
    if o.music then emit("music", { track = track(o.music), action = "start" }) end
  end
  if o.dialog and (o.dialog ~= p.dialog or o.line ~= p.line) then
    emit("dialogue_line", { line = tostring(o.dialog.messages[o.line] or ""), page = o.line, pages = #o.dialog.messages })
  elseif p.dialog and not o.dialog then emit("dialogue_end", {}) end
end

local function hooks()
  local sound, Prompt = S.sound, require("prompt")
  local playSfx = sound.playSfx
  sound.playSfx = function(name, ...)
    if not sound.disabled then
      local nm = tostring(name):match("([^/]+)%.ogg$") or tostring(name)
      emit("sfx", { name = nm })
      S.sfx[#S.sfx + 1] = { name = nm, tick = S.tick }
    end
    return playSfx(name, ...)
  end
  local new = Prompt.new
  Prompt.new = function(message, callback, options, drawable)
    local opts = {}
    for i, o in ipairs(options or { "Yes", "No" }) do opts[i] = tostring(o) end
    emit("prompt", { message = tostring(message), options = opts })
    return new(message, function(picked, ...)
      emit("choice", { options = opts, picked = tostring(picked), message = tostring(message) })
      if callback then return callback(picked, ...) end
    end, options, drawable)
  end
end

-- Determinism: HardonCollider keys its collision sets by shape objects, and LuaJIT orders such keys by
-- address, which ASLR changes per process, so collision callbacks fired in a different order each run
-- (seen as a 5 px x difference after landing next to a table). Walk them in shape-creation order instead:
-- one of the orders the real game can produce, now the same every run. Same logic as HC:update otherwise.
local function deterministicCollider()
  local HC = require("vendor/hardoncollider").HardonCollider
  -- Re-implemented from src/vendor/hardoncollider/init.lua (HC:update).
  -- Copyright (c) 2011 Matthias Richter. MIT-style licence with a no-advertising clause.
  function HC:update(dt)
    local ids = self._shape_ids
    local function sorted(set)
      local list = {}
      for k in pairs(set) do list[#list + 1] = k end
      table.sort(list, function(a, b) return (ids[a] or math.huge) < (ids[b] or math.huge) end)
      return list
    end
    local tested, colliding = {}, {}
    local function may_skip_test(shape, other)
      return (shape == other) or (tested[other] and tested[other][shape]) or self._ghost_shapes[other] or self:share_group(shape, other)
    end
    for shape in self:activeShapes() do
      tested[shape] = {}
      for _, other in ipairs(sorted(self._hash:inRange(shape:bbox()))) do
        if not may_skip_test(shape, other) then
          local collide, sx, sy = shape:collidesWith(other)
          if collide then
            if not colliding[shape] then colliding[shape] = {} end
            colliding[shape][other] = { sx, sy }
          end
          tested[shape][other] = true
        end
      end
    end
    for _, a in ipairs(sorted(colliding)) do
      for _, b in ipairs(sorted(colliding[a])) do
        local info = colliding[a][b]
        if self._colliding_last_frame[a] then self._colliding_last_frame[a][b] = nil end
        self.on_collide(dt, a, b, info[1], info[2])
      end
    end
    local last = self._colliding_last_frame
    for _, a in ipairs(sorted(last)) do
      for _, b in ipairs(sorted(last[a])) do self.on_stop(dt, a, b, last[a][b][1], last[a][b][2]) end
    end
    self._colliding_last_frame = colliding
  end
end

-- Same problem, second place: hump's Timer and the tween library keep callbacks in tables keyed by handle
-- objects, so timers due on the same tick (two ceiling hippies dropping) fired in address order and added
-- their nodes in a different order per process (Haiku run 2, hash mismatch at tick 5088). Run them in
-- creation order; the bodies are the libraries' own update logic.
local function deterministicTimers()
  local seq, n = setmetatable({}, { __mode = "k" }), 0
  local function stamp(h) if type(h) == "table" and seq[h] == nil then n = n + 1; seq[h] = n end; return h end
  local function sorted(t)
    local l = {}
    for k in pairs(t) do l[#l + 1] = k end
    table.sort(l, function(a, b) return (seq[a] or math.huge) < (seq[b] or math.huge) end)
    return l
  end
  local Timer = getmetatable(require("vendor/timer").new())
  local do_for = Timer.do_for
  function Timer:do_for(...) return stamp(do_for(self, ...)) end
  -- Re-implemented from src/vendor/timer.lua (Timer:update).
  -- Copyright (c) 2010-2013 Matthias Richter. MIT-style licence with a no-advertising clause.
  function Timer:update(dt)
    local to_remove = {}
    for _, handle in ipairs(sorted(self.functions)) do
      local delay = self.functions[handle]
      if delay ~= nil then
        delay = delay - dt
        if delay <= 0 then to_remove[#to_remove + 1] = handle end
        self.functions[handle] = delay
        handle.func(dt, delay)
      end
    end
    for _, handle in ipairs(to_remove) do
      self.functions[handle] = nil
      handle.after(handle.after)
    end
  end

  local tween = require("vendor/tween")
  local orig = tween.update
  local function upvalue(name)
    for i = 1, 100 do
      local k, v = debug.getupvalue(orig, i)
      if k == nil then break elseif k == name then return v end
    end
    error("tween.update has no upvalue " .. name)
  end
  local updateTween, hasExpiredTween, finishTween = upvalue("updateTween"), upvalue("hasExpiredTween"), upvalue("finishTween")
  local start = tween.start
  tween.start = function(...) return stamp(start(...)) end
  -- Re-implemented from src/vendor/tween.lua v1.0.1 (2012-02) (tween.update).
  -- Copyright (c) 2011 Enrique García Cota. BSD-3-Clause (LICENSE.txt of kikito/tween.lua).
  tween.update = function(dt)
    local tweens = upvalue("tweens") -- re-read: stopAll() replaces the table
    dt = math.max(tonumber(dt) or 0, 0)
    local expired = {}
    for _, t in ipairs(sorted(tweens)) do
      if tweens[t] then
        updateTween(t, dt)
        if hasExpiredTween(t) then expired[#expired + 1] = t end
      end
    end
    for i = 1, #expired do finishTween(expired[i]) end
  end
end

local function reset(req)
  local start = req.start or STARTS[1]
  local known = false
  for _, s in ipairs(STARTS) do known = known or s == start end
  if not known then return nil, "unknown start '" .. tostring(start) .. "'" end
  local settings = { character = SETTINGS.character, costume = SETTINGS.costume }
  for k, v in pairs(req.settings or {}) do
    if settings[k] == nil then return nil, "unknown setting '" .. tostring(k) .. "'" end
    if type(v) ~= "string" then return nil, "setting '" .. k .. "' must be a string" end
    settings[k] = v
  end
  math.randomseed(req.seed or 0)
  dofile("main.lua")
  S.GS, S.sound, S.Dialog, S.camera = require("vendor/gamestate"), require("vendor/TEsound"), require("dialog"), require("camera")
  hooks()
  deterministicCollider()
  deterministicTimers()
  local args = { "-c", settings.character, "-o", settings.costume }
  if start ~= "title" then args[#args + 1] = "-l"; args[#args + 1] = start end
  love.load(args)
  -- Events can't sit at tick 0, so tick 1 announces the start: its scene, actors and music.
  S.tick, S.held, S.events, S.prev, S.sfx, S.musicTick, S.lastLevel = 0, {}, {}, { state = "(start)", actors = {} }, {}, 0, nil
  return { tick = 0 }
end

local function step(buttons, frames)
  local want = {}
  for _, b in ipairs(buttons) do want[b] = true end
  S.events = {}
  for _ = 1, frames do
    S.tick = S.tick + 1
    Stub.time = S.tick * DT
    for _, b in ipairs(BUTTONS) do -- releases, then presses, in a fixed order
      if S.held[b] and not want[b] then S.held[b] = nil; Stub.held[KEY[b]] = nil; love.keyreleased(KEY[b], KEY[b]) end
    end
    for _, b in ipairs(BUTTONS) do
      if want[b] and not S.held[b] then S.held[b] = true; Stub.held[KEY[b]] = true; love.keypressed(KEY[b], KEY[b], false) end
    end
    love.update(DT)
    -- Draw every tick, as love.run does: the game keeps state in draw (costumeselect loads its characters
    -- lazily in draw, and crashed on the first JUMP when draw never ran). All graphics calls are stub no-ops.
    love.draw()
    diff()
    while S.sfx[1] and S.sfx[1].tick <= S.tick - SFX_TICKS do table.remove(S.sfx, 1) end
  end
  local ev = S.events
  S.events = {}
  return ev
end

---------------------------------------------------------------------------------------------------
-- Observation (pure).

-- Only plain values reach the wire (node fields can hold functions or tables).
local function plain(v) local t = type(v); return (t == "string" or t == "number" or t == "boolean") and v or nil end

local function screenBox(b)
  local c = S.camera
  return { x = (b.x - c.x) * SCALE, y = (b.y - c.y) * SCALE, w = b.w * SCALE, h = b.h * SCALE }
end
local function onScreen(s) return s.x + s.w > 0 and s.x < SCREEN.w and s.y + s.h > 0 and s.y < SCREEN.h end

local function entities()
  local out, lv = {}, level()
  if not lv or not lv.player then return out end
  local p = lv.player
  local pb = { x = p.position.x, y = p.position.y, w = p.character.bbox and p.character.bbox.width or p.bbox_width, h = p.height or 48 }
  local ps = screenBox(pb)
  out[1] = { id = "player", kind = "character", name = p.character.name, world = pb, screen = ps, drawn = not p.dead, scale = 1,
    facing = p.character.direction, state = { health = p.health, max_health = p.max_health, money = p.money, state = p.character.state,
      velocity = p.velocity and { x = p.velocity.x, y = p.velocity.y } or nil, jumping = p.jumping, crouching = p.crouching, dead = p.dead } }
  for _, n in ipairs(lv.nodes) do
    local b = boxOf(n)
    local s = screenBox(b)
    local vis = onScreen(s) and not n.dead and n.state ~= "hidden"
    if vis or isEnemy(n) or isNpc(n) then
      local facing = (n.direction == "left" or n.direction == "right") and n.direction or nil
      out[#out + 1] = { id = idOf(n), kind = kindOf(n), name = nameOf(n), world = b, screen = vis and s or nil, drawn = vis, scale = 1,
        facing = facing, state = { type = plain(nodeType(n)), hp = plain(n.hp), state = plain(n.state), dead = plain(n.dead),
          level = plain(n.level), to = plain(n.to), button = plain(n.button), message = plain(n.message) } }
    end
  end
  return out
end

local function where(dx, dy)
  local tiles = math.floor(math.abs(dx) / TILE + 0.5)
  local h = tiles == 0 and "right here" or (tiles .. (tiles == 1 and " tile " or " tiles ") .. (dx < 0 and "to your left" or "to your right"))
  if dy < -TILE * 1.5 then h = h .. ", above you" elseif dy > TILE * 1.5 then h = h .. ", below you"
  elseif dy < -12 then h = h .. ", on a step a little above you" elseif dy > 12 then h = h .. ", a little below you" end
  return h
end

local function touching(a, b) return a.x < b.x + b.w and b.x < a.x + a.w and a.y < b.y + b.h and b.y < a.y + a.h end

-- What the screen says: run the game's own love.draw with the stub recording text and cursor images.
-- Drawing is assumed not to change the simulation (checked: hashes match with and without perceive calls).
local function screenText()
  Stub.capture = {}
  local ok = pcall(love.draw)
  local items = Stub.capture
  Stub.capture = nil
  if not ok then return {} end
  local texts, arrows = {}, {}
  for _, it in ipairs(items) do
    if it.text then
      local t = type(it.text) == "table" and "" or tostring(it.text)
      if type(it.text) == "table" then for _, part in ipairs(it.text) do if type(part) == "string" then t = t .. part end end end
      t = t:gsub("%s+", " "):match("^%s*(.-)%s*$")
      if t ~= "" then texts[#texts + 1] = { t = t, x = it.x, y = it.y } end
    elseif it.image:match("arrow") then arrows[#arrows + 1] = it end
  end
  for _, a in ipairs(arrows) do -- a menu arrow marks the text line nearest to it
    local best, bd
    for _, tx in ipairs(texts) do
      local d = math.abs(tx.y - a.y) + math.abs(tx.x - a.x) * 0.1
      if not bd or d < bd then best, bd = tx, d end
    end
    if best then best.selected = true end
  end
  return texts
end

local function perceive(mode)
  local st = S.GS.currentState()
  local lv, lines, ui, admissible = level(), {}, { prompts = {} }, {}
  local ents = entities()
  if lv and lv.player then
    local p = lv.player
    lines[#lines + 1] = "Location: " .. placeOf(lv)
    lines[#lines + 1] = string.format("Health %d/%d   Coins %d   Character: %s", p.health, p.max_health, p.money, p.character.name)
    local ps = ents[1].screen
    local third = ps.x < SCREEN.w / 3 and "left" or ps.x > SCREEN.w * 2 / 3 and "right" or "middle"
    lines[#lines + 1] = string.format("You are %s, on the %s of the screen, facing %s%s.", p.dead and "dead" or
      (p.jumping and "in the air" or (p.crouching and "crouching" or "standing")), third, p.character.direction,
      lv.state ~= "active" and " (the screen is fading in)" or "")
    local seen, pw = {}, ents[1].world -- distances: centre to centre in x, feet to feet in y
    for i = 2, #ents do
      local e = ents[i]
      if e.drawn and e.kind ~= "scenery" then
        local what = e.kind == "enemy" and ("enemy " .. e.name) or (e.state.type == "door" and "a door" or e.name)
        local near = touching(ents[1].world, e.world)
        local hint = near and e.state.type == "door" and e.state.level and " (press up to go through)" or ""
        seen[#seen + 1] = "- " .. what .. ": " .. (near and ("you are touching it" .. hint) or where(e.world.x + e.world.w / 2 - (pw.x + pw.w / 2), e.world.y + e.world.h - (pw.y + pw.h)))
        if near and e.state.type == "door" then
          ui.prompts[#ui.prompts + 1] = "door here (press " .. string.lower(e.state.button or "UP") .. ")"
          admissible[#admissible + 1] = { buttons = { string.lower(e.state.button or "UP") }, why = "use door to " .. tostring(e.state.level or "?") }
        elseif near and e.state.message then admissible[#admissible + 1] = { buttons = { "interact" }, why = "inspect " .. e.name } end
      end
    end
    if lv.floorspace then lines[#lines + 1] = "This room has depth: up walks toward the back wall, down toward the front." end
    lines[#lines + 1] = #seen > 0 and "On screen:\n" .. table.concat(seen, "\n") or "Nothing else of note on screen."
  else
    lines[#lines + 1] = "Screen: " .. stateName(st)
    local texts = screenText()
    if #texts > 0 then
      table.sort(texts, function(a, b) if a.y ~= b.y then return a.y < b.y end return a.x < b.x end)
      local tl = {}
      for i, tx in ipairs(texts) do tl[i] = (tx.selected and "> " or "  ") .. tx.t end
      lines[#lines + 1] = "Text on screen (> marks the cursor):\n" .. table.concat(tl, "\n")
      lines[#lines + 1] = "(the game names keys: escape = start, space = jump, a = attack, d = interact, s = select, arrows = up/down/left/right)"
    end
    local m = st and st.menu
    if type(m) == "table" and type(m.options) == "table" and (st.menu_shown ~= false) then
      local sel = type(m.selected) == "function" and m:selected() or nil
      local opts = {}
      ui.choices = {}
      for i, o in ipairs(m.options) do
        opts[i] = i == sel and ("[" .. tostring(o) .. "]") or tostring(o)
        ui.choices[i] = { label = tostring(o) }
      end
      if #texts == 0 then lines[#lines + 1] = "Menu: " .. table.concat(opts, "  ") end
    end
  end
  local d = S.Dialog.currentDialog
  if d and d.messages then
    local full = tostring(d.messages[d.line] or "")
    ui.dialogue = { line = full, page = d.line, pages = #d.messages }
    lines[#lines + 1] = string.format('Dialog (%d/%d): "%s"  [press jump to continue]', d.line, #d.messages, full)
  end
  local pr = require("prompt").currentPrompt
  if pr then
    ui.choices = {}
    local opts = {}
    for i, o in ipairs(pr.options) do
      ui.choices[i] = { label = tostring(o) }
      opts[i] = (i == pr.selected and "[" .. tostring(o) .. "]" or tostring(o))
    end
    lines[#lines + 1] = "Choice: " .. table.concat(opts, "  ") .. "  (left/right to move, jump to confirm)"
  end
  if mode == "assisted" then
    lines[#lines + 1] = "-- assisted --"
    lines[#lines + 1] = "gamestate " .. stateName(st) .. (lv and (" level.state=" .. tostring(lv.state)) or "")
    for i, e in ipairs(ents) do
      local s = e.state
      lines[#lines + 1] = string.format("%s %s (%s) at x=%.0f y=%.0f w=%.0f h=%.0f%s%s%s", e.drawn and "*" or " ", e.id, e.kind,
        e.world.x, e.world.y, e.world.w, e.world.h, s.hp and (" hp=" .. s.hp) or "", s.state and (" state=" .. s.state) or "",
        s.level and (" -> " .. s.level .. "/" .. tostring(s.to)) or "")
      if i == 1 and s.velocity then lines[#lines] = lines[#lines] .. string.format(" vel=(%.1f,%.1f)", s.velocity.x, s.velocity.y) end
    end
    if lv then
      local ws = {}
      for name, door in pairs(lv.doors) do ws[#ws + 1] = name .. "@" .. door.x end
      table.sort(ws)
      lines[#lines + 1] = "doors: " .. table.concat(ws, ", ")
    end
  else admissible = nil end
  local sounds = {}
  if S.sound.musicPlaying then
    sounds[1] = { id = "music:" .. track(S.sound.musicPlaying), kind = "music", source = S.sound.musicPlaying,
      position_s = (S.tick - S.musicTick) / 60, gain = 1 }
  end
  for _, f in ipairs(S.sfx) do
    sounds[#sounds + 1] = { id = "sfx:" .. f.name .. "@" .. f.tick, kind = "sfx", source = "audio/sfx/" .. f.name .. ".ogg",
      position_s = (S.tick - f.tick) / 60, gain = 1 }
  end
  return { tick = S.tick, t_ms = S.tick * 1000 / 60, mode = mode, text = table.concat(lines, "\n"), ui = ui, entities = ents,
    sounds = sounds, admissible = admissible }
end

local function stateDump()
  local st, lv = S.GS.currentState(), level()
  local function scalars(t, depth)
    if type(t) ~= "table" then return t end
    local o = {}
    for k, v in pairs(t) do
      local tv = type(v)
      if type(k) == "string" and k ~= "dt" and (tv == "number" or tv == "string" or tv == "boolean") then o[k] = v
      elseif (k == "position" or k == "velocity" or k == "bbox") and tv == "table" then o[k] = { x = v.x, y = v.y, width = v.width, height = v.height } end
    end
    return o
  end
  local dump = { tick = S.tick, state = st and st.name, held = S.held, camera = { x = S.camera.x, y = S.camera.y }, music = S.sound.musicPlaying }
  if lv then
    dump.level = { name = lv.name, state = lv.state, over = lv.over, respawn = lv.respawn }
    if lv.player then dump.player = scalars(lv.player); dump.character = scalars(lv.player.character) end
    dump.nodes = {}
    for i, n in ipairs(lv.nodes) do dump.nodes[i] = scalars(n) end
  end
  local d = S.Dialog.currentDialog
  if d and d.messages then dump.dialog = { line = d.line, cursor = d.cursor, text = d.messages[d.line] } end
  local pr = require("prompt").currentPrompt
  if pr then dump.prompt = { selected = pr.selected } end
  -- skip and max_depth keep the hashes this adapter's recorded runs were made with.
  return Canonical.dump(dump, { skip = { world = true, sim = true }, max_depth = 24 })
end
local function stateHash() return Canonical.hash(stateDump()) end

local function layout()
  local items = {}
  for _, e in ipairs(entities()) do
    if e.drawn and e.screen and e.kind ~= "scenery" then
      items[#items + 1] = { id = "sprite:" .. e.id, kind = "sprite", entity = e.id, box = e.screen, scale = 1, z = e.id == "player" and 2 or 1, alpha = 1 }
    end
  end
  local d = S.Dialog.currentDialog
  if d and d.messages then
    items[#items + 1] = { id = "dialog", kind = "panel", box = { x = 48, y = SCREEN.h - 220, w = SCREEN.w - 96, h = 180 }, scale = 1, z = 10,
      alpha = 1, text = tostring(d.messages[d.line] or "") }
  end
  return { tick = S.tick, camera = { x = S.camera.x, y = S.camera.y, zoom = 1 / 0.5, w = SCREEN.w, h = SCREEN.h }, items = items }
end

---------------------------------------------------------------------------------------------------
local function err(code, message) return { error = { code = code, message = message } } end
local function gitVersion()
  local h = io.popen("git describe --always --dirty 2>/dev/null")
  local v = h and h:read("*l")
  if h then h:close() end
  return v and #v > 0 and v or "unknown"
end

local ops = {}
function ops.hello()
  return { ok = { protocol = "gruesight/1", game = "hawkthorne-journey", game_version = gitVersion(), tick_rate = 60, screen = SCREEN,
    buttons = BUTTONS, event_kinds = EVENT_KINDS, capabilities = { "blind", "assisted", "layout" }, starts = STARTS,
    continuous_starts = { "title" }, settings = SETTINGS } }
end
function ops.reset(req)
  if S.GS then return err("bad_request", "reset was already sent; one reset per process") end
  local r, msg = reset(req)
  if not r then return err("bad_request", msg) end
  return { ok = r }
end
local function needsGame() if not S.GS then return err("bad_request", "send reset first") end end
function ops.step(req)
  local bad = needsGame(); if bad then return bad end
  local frames = req.frames or 1
  if type(frames) ~= "number" or frames < 1 or frames % 1 ~= 0 then return err("bad_request", "frames must be an integer >= 1") end
  local valid = {}
  for _, b in ipairs(BUTTONS) do valid[b] = true end
  for _, b in ipairs(req.buttons or {}) do if not valid[b] then return err("bad_request", "unknown button '" .. tostring(b) .. "'") end end
  local ev = step(req.buttons or {}, frames)
  return { ok = { tick = S.tick, events = ev } }
end
function ops.perceive(req)
  local bad = needsGame(); if bad then return bad end
  local mode = req.mode or "blind"
  if mode ~= "blind" and mode ~= "assisted" then return err("bad_request", "mode must be blind or assisted") end
  return { ok = perceive(mode) }
end
function ops.state_hash() local bad = needsGame(); if bad then return bad end; return { ok = { tick = S.tick, hash = stateHash() } } end
-- Debugging aid (not a protocol op): the canonical text behind state_hash.
function ops.state_dump() local bad = needsGame(); if bad then return bad end; return { ok = { tick = S.tick, dump = stateDump() } } end
function ops.layout() local bad = needsGame(); if bad then return bad end; return { ok = layout() } end
function ops.quit() return { ok = {}, quit = true } end

-- The game prints to stdout (print); protocol lines must be the only stdout output.
local stdout = io.stdout
print = function(...) local t = {}; for i = 1, select("#", ...) do t[i] = tostring((select(i, ...))) end; io.stderr:write(table.concat(t, "\t"), "\n") end

for line in io.lines() do
  if line:match("%S") then
    local okParse, req = pcall(json.decode, line)
    local res
    if not okParse or type(req) ~= "table" then res = err("bad_request", "request is not a JSON object")
    else
      local fn = ops[req.op]
      if not fn then res = err("unknown_op", "unknown op " .. tostring(req.op))
      else
        local ok, r = xpcall(fn, debug.traceback, req)
        if ok then res = r else io.stderr:write(tostring(r), "\n"); res = err("internal", tostring(r):match("^[^\n]*")) end
      end
    end
    local quit = res.quit
    res.quit = nil
    local okEnc, text = pcall(json.encode, { id = req.id, ok = res.ok, error = res.error })
    if not okEnc then io.stderr:write(tostring(text), "\n"); text = json.encode({ id = req.id, error = { code = "internal", message = "encode: " .. tostring(text) } }) end
    if not okParse or type(req) ~= "table" then text = '{"id":null,"error":' .. json.encode(res.error) .. "}" end
    if res.ok and next(res.ok) == nil then text = '{"id":' .. json.encode(req.id) .. ',"ok":{}}' end
    stdout:write(text, "\n")
    stdout:flush()
    if quit then os.exit(0) end
  end
end
