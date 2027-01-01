-- A toy gruesight adapter on the Lua SDK: hold UP / DOWN to count, CONFIRM to reset the counter.
--   luajit sdk/lua/examples/counter.lua        (the core runs this from gruesight.toml)
local here = debug.getinfo(1, "S").source:match("^@(.*/)") or "./"
local sdk = here .. "../"
package.path = sdk .. "?.lua;" .. sdk .. "?/init.lua;" .. package.path
local gruesight = require("gruesight")

local TICK_RATE = 60
local BUTTONS = { "up", "down", "confirm" }
local game -- nil until reset: { tick, count, prev = { [button] = true } held on the last tick }

local ops = {}

function ops.hello()
  return {
    protocol = "gruesight/1", game = "counter", game_version = "1", tick_rate = TICK_RATE,
    screen = { w = 160, h = 90 }, buttons = BUTTONS, capabilities = { "blind", "assisted", "state_dump" }, starts = { "zero", "ten" },
    event_kinds = { { kind = "count", description = "the counter changed", fields = { value = "new value" } } },
  }
end

function ops.reset(req)
  game = { tick = 0, count = req.start == "ten" and 10 or 0, prev = {} }
  return { tick = 0 }
end

function ops.step(req)
  if not game then gruesight.fail("bad_request", "reset first") end
  local held, events = {}, {}
  for _, b in ipairs(req.buttons or {}) do held[b] = true end
  for _ = 1, req.frames do
    game.tick = game.tick + 1
    local before = game.count
    -- a press is "held now, not held last tick"; `prev` survives between steps, so splitting a step changes nothing
    if held.up and not game.prev.up then game.count = game.count + 1 end
    if held.down and not game.prev.down then game.count = game.count - 1 end
    if held.confirm and not game.prev.confirm then game.count = 0 end
    game.prev = held
    if game.count ~= before then events[#events + 1] = { tick = game.tick, kind = "count", data = { value = game.count } } end
  end
  return { tick = game.tick, events = gruesight.json.array(events) }
end

function ops.perceive(req)
  if not game then gruesight.fail("bad_request", "reset first") end
  -- every line says where it comes from; gruesight.perception renders `text` from `lines`
  local lines = { gruesight.game("The counter shows " .. game.count .. ".") }
  if req.mode == "assisted" then lines[#lines + 1] = gruesight.game("(tick " .. game.tick .. ")") end
  return gruesight.perception({ tick = game.tick, t_ms = game.tick * 1000 / TICK_RATE, mode = req.mode, lines = lines })
end

-- state_hash and state_dump are derived from this table by gruesight.run
function ops.state_table() return game or {} end

gruesight.run(ops)
