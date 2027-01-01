-- A complete LÖVE adapter on the SDK (about 70 lines): boot, input edges, sorted pairs and glyph-text capture come
-- from the SDK; only the game-specific parts are written here. The core runs it from gruesight.toml:
--   adapter = ["luajit", "sdk/lua/examples/love_minimal/adapter.lua"]
local here = debug.getinfo(1, "S").source:match("^@(.*/)") or "./"
local sdk = here .. "../../"
package.path = sdk .. "?.lua;" .. sdk .. "?/init.lua;" .. package.path
local gruesight = require("gruesight")
local boot = require("gruesight.love.boot")
local Capture = require("gruesight.love.capture")

local TICK_RATE = 60
boot.load(here, { width = 160, height = 90, tick_rate = TICK_RATE, pairs = true })   -- stub, sorted pairs, main.lua, love.load
boot.keys({ left = "a", right = "d", jump = "space" })

local events = {}
local function drain_pickups(tick)
  for _, name in ipairs(pickups) do events[#events + 1] = { tick = tick, kind = "pickup", data = { name = name } } end
  for i = #pickups, 1, -1 do pickups[i] = nil end
end

local ops = {}

function ops.hello()
  return {
    protocol = "gruesight/1", game = "love-minimal", game_version = "1", tick_rate = TICK_RATE,
    screen = { w = 160, h = 90 }, buttons = { "left", "right", "jump" }, capabilities = { "blind", "assisted", "state_dump" },
    starts = { "default" },
    event_kinds = { { kind = "pickup", description = "the player touched a thing", fields = { name = "which one" } } },
  }
end

function ops.reset(req)
  boot.seed(req.seed)
  boot.tick = 0
  require("gruesight.input").reset()
  love.load()                                       -- the game's own initial state, now with the seeded RNG
  return { tick = 0 }
end

function ops.step(req)
  events = {}
  boot.step(req.frames, req.buttons, nil, { after_tick = drain_pickups })
  return { tick = boot.tick, events = gruesight.json.array(events) }
end

function ops.perceive(req)
  local frame = Capture.draw(nil, { freeze_rng = true })
  local lines = {}
  for _, w in ipairs(Capture.words(frame, glyph)) do lines[#lines + 1] = gruesight.game(w.text) end
  if req.mode == "assisted" then lines[#lines + 1] = gruesight.game("(player x " .. game_state().player.x .. ")") end
  return gruesight.perception({ tick = boot.tick, t_ms = boot.tick * 1000 / TICK_RATE, mode = req.mode, lines = lines })
end

function ops.state_table() return game_state() end

gruesight.run(ops)
