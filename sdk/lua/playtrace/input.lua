-- SPDX-License-Identifier: Apache-2.0
-- Button edges. The protocol gives you the set of buttons held for each step; games want "pressed this tick" and
-- "released this tick", and LÖVE games want love.keypressed / love.keyreleased calls on those edges.
--
--   local input = require("playtrace.input")
--   input.set({ "left", "jump" })            -- once per tick, with the buttons held during that tick
--   input.down("jump"), input.pressed("jump"), input.released("jump")
--   input.dispatch({ left = "a", jump = "space" })   -- sync Stub.held and fire love.keypressed / keyreleased on edges
--
-- `input` itself is one shared instance (what an adapter normally wants); `input.new()` makes an independent one.
-- Edges are relative to the previous set(), and the instance remembers that state between calls, so splitting a
-- step into two (step 10 == step 5 + step 5) changes nothing. reset() forgets it (call it from ops.reset).
local Input = {}
Input.__index = Input

function Input.new() return setmetatable({ now = {}, last = {} }, Input) end

local function to_set(list)
  local s = {}
  for k, v in pairs(list or {}) do
    if type(k) == "number" then s[v] = true elseif v then s[k] = true end -- a list of names, or { name = true }
  end
  return s
end

-- Record this tick's held buttons (a list of names, or a { name = true } set). Returns self.
function Input:set(held)
  self.last, self.now = self.now, to_set(held)
  return self
end

function Input:down(b) return self.now[b] == true end
function Input:pressed(b) return self.now[b] == true and not self.last[b] end
function Input:released(b) return self.last[b] == true and not self.now[b] end

-- Sorted names of the buttons held now / pressed this tick / released this tick.
local function names(self, pred)
  local out = {}
  for _, set in ipairs({ self.now, self.last }) do
    for b in pairs(set) do if pred(self, b) then out[#out + 1] = b end end
  end
  table.sort(out)
  for i = #out, 2, -1 do if out[i] == out[i - 1] then table.remove(out, i) end end
  return out
end
function Input:held() return names(self, Input.down) end
function Input:pressed_list() return names(self, Input.pressed) end
function Input:released_list() return names(self, Input.released) end

function Input:reset()
  self.now, self.last = {}, {}
  return self
end

-- Map logical buttons to LÖVE keys and deliver the edges. `keymap` is { button = key } where key is a key name
-- (the stub's `held[key]` is kept in step, and love.keypressed(key, key, false) / love.keyreleased(key, key) are
-- called on edges) or a function(is_down, button) for things that are not keys (mouse clicks). Releases are
-- delivered before presses, each in sorted button order, so the sequence is deterministic. Call it right after set().
-- opts.held: the table love.keyboard.isDown reads (default: the stub's `held`, when the stub is loaded).
function Input:dispatch(keymap, opts)
  opts = opts or {}
  local held = opts.held
  if not held then
    local stub = package.loaded["playtrace.love.stub"]
    held = stub and stub.held
  end
  local buttons = {}
  for b in pairs(keymap) do buttons[#buttons + 1] = b end
  table.sort(buttons)
  if held then
    for _, b in ipairs(buttons) do
      local key = keymap[b]
      if type(key) == "string" then held[key] = self:down(b) end
    end
  end
  local function fire(b, is_down)
    local key = keymap[b]
    if type(key) == "function" then
      key(is_down, b)
    elseif is_down then
      if love and love.keypressed then love.keypressed(key, key, false) end
    else
      if love and love.keyreleased then love.keyreleased(key, key) end
    end
  end
  for _, b in ipairs(buttons) do if self:released(b) then fire(b, false) end end
  for _, b in ipairs(buttons) do if self:pressed(b) then fire(b, true) end end
end

-- The shared instance, callable as input.set(...), input.down(...), ...
local shared = Input.new()
local M = { new = Input.new, instance = shared }
for _, name in ipairs({ "set", "down", "pressed", "released", "held", "pressed_list", "released_list", "reset", "dispatch" }) do
  M[name] = function(...) return Input[name](shared, ...) end
end
return M
