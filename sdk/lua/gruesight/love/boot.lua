-- SPDX-License-Identifier: Apache-2.0
-- Boot, RNG and the fixed-dt step loop for a headless LÖVE game: the part of every LÖVE adapter that is not about the game.
--
--   local boot = require("gruesight.love.boot")
--   boot.load("/path/to/game", { width = 800, height = 600, pairs = true })   -- stub + det pairs + main.lua + love.load
--   boot.keys({ left = "a", right = "d", jump = "space" })                    -- logical button -> key
--   -- ops.reset:
--   boot.seed(req.seed)                         -- math.random and love.math, from the protocol seed
--   -- ops.step:
--   local ticks, frame = boot.step(req.frames, req.buttons)                   -- dt defaults to 1 / tick_rate
--   -- ops.perceive:
--   local frame = Capture.draw(love.draw, { freeze_rng = true })
--
-- boot.load(game_root, opts)
--   package.path gets game_root/?.lua and game_root/?/init.lua; print / io.write go to stderr (redirect_print = false
--   to keep them); Stub.install{ root = game_root, width, height, tick_rate, identity } unless opts.stub == false;
--   opts.pairs = true installs gruesight.det's sorted pairs BEFORE the game loads (so its modules see it);
--   opts.before_main(love) runs after the stub exists and before main.lua (hook mouse functions, wrap things the
--   game captures at load time); main.lua (opts.main) is run with dofile; then love.load(args, args) is called with
--   a fixed argument vector (opts.args, default {}). Returns the `love` table.
--
-- boot.step(frames, held, dt, opts) runs `frames` ticks: for each, tick = tick + 1, Stub.set_tick(tick), the held
-- buttons go through gruesight.input (edges become love.keypressed / keyreleased via boot.keys), then
-- love.update(dt). opts.draw = "every" calls love.draw after every update (games whose update reads state their
-- draw writes, e.g. camera globals), "last" calls it after the final tick only; opts.capture = true wraps the last
-- draw with gruesight.love.capture and returns the frame as the second result. It stops early when the game quits
-- (Stub.quit). The capture is the last tick's draw (it is not drawn twice); opts.freeze_rng passes through to it. Returns the number of ticks run. boot.tick is the running tick count; set boot.tick = 0 in ops.reset.
-- opts.before_tick(tick) / opts.after_tick(tick) are called around each update (observe events there).
local Stub = require("gruesight.love.stub")
local input = require("gruesight.input")

local boot = { tick = 0, keymap = {}, seed_value = nil }

local function with_slash(path) return path:sub(-1) == "/" and path or path .. "/" end

function boot.load(game_root, opts)
  opts = opts or {}
  local root = (game_root:gsub("/+$", ""))
  if root == "" then root = "." end
  local prefix = with_slash(root)
  package.path = prefix .. "?.lua;" .. prefix .. "?/init.lua;" .. package.path
  if opts.redirect_print ~= false then require("gruesight.stdio").redirect_print() end
  if opts.pairs then boot.uninstall_pairs = require("gruesight.det").install_pairs() end
  if opts.stub ~= false then
    local so = type(opts.stub) == "table" and opts.stub or {}
    Stub.install{ root = so.root or root, width = so.width or opts.width, height = so.height or opts.height,
      tick_rate = so.tick_rate or opts.tick_rate, identity = so.identity or opts.identity }
  end
  boot.tick = 0
  Stub.set_tick(0)
  if opts.before_main then opts.before_main(love) end
  dofile(prefix .. (opts.main or "main.lua"))
  if love.load then
    local args = opts.args or {}
    love.load(args, args)
  end
  return love
end

-- logical button -> key name (or function(is_down, button) for non-key inputs); used by boot.step
function boot.keys(map) boot.keymap = map or {} end

-- Seed everything the game can draw random numbers from, deterministically, from the protocol's seed:
--   math.random            math.randomseed(seed), then two draws discarded (LuaJIT's first outputs are weak)
--   love.math.random       the stub's generator (love.math.setRandomSeed), same function object as before
--   newRandomGenerator()   without an argument, generators get seed + 1, seed + 2, ... in creation order
--   getRandomSeed()        returns the seed (low, high 32-bit halves), as LÖVE does
-- love.math.setRandomSeed(s) and (low, high) keep working and update what getRandomSeed returns.
function boot.seed(seed)
  seed = math.floor(tonumber(seed) or 0)
  boot.seed_value = seed
  math.randomseed(seed)
  math.random(); math.random()
  local lm = love and love.math
  if not lm then return end
  local made = 0
  local function remember(low, high)
    local s = math.floor(tonumber(low) or 0) + math.floor(tonumber(high) or 0) * 4294967296
    boot.seed_value = s
    return s
  end
  if not boot.love_math_patched then
    boot.love_math_patched = true
    local set, new = lm.setRandomSeed, lm.newRandomGenerator
    lm.setRandomSeed = function(low, high) set(remember(low, high)) end
    lm.getRandomSeed = function()
      local s = boot.seed_value or 0
      return s % 4294967296, math.floor(s / 4294967296)
    end
    lm.newRandomGenerator = function(low, high)
      if low == nil then
        made = made + 1
        return new((boot.seed_value or 0) + made)
      end
      return new(math.floor(tonumber(low) or 0) + math.floor(tonumber(high) or 0) * 4294967296)
    end
    boot.reset_generators = function() made = 0 end
  end
  boot.reset_generators()
  lm.setRandomSeed(seed)
end

function boot.step(frames, held, dt, opts)
  opts = opts or {}
  dt = dt or Stub.dt
  local ran = 0
  local frame
  for i = 1, frames do
    boot.tick = boot.tick + 1
    Stub.set_tick(boot.tick)
    input.set(held)
    input.dispatch(boot.keymap)
    if opts.before_tick then opts.before_tick(boot.tick) end
    if love.update then love.update(dt) end
    local last = i == frames
    if last and opts.capture then
      frame = require("gruesight.love.capture").draw(nil, { freeze_rng = opts.freeze_rng })
    elseif love.draw and (opts.draw == "every" or (last and opts.draw == "last")) then
      love.draw()
    end
    if opts.after_tick then opts.after_tick(boot.tick) end
    ran = ran + 1
    if Stub.quit then break end
  end
  return ran, frame
end

return boot
