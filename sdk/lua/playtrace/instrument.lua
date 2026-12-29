-- SPDX-License-Identifier: Apache-2.0
-- Instrumentation helpers for adapting an existing Lua game without editing its source:
--   wrap(tbl, name, on_call)    observe calls to a function (events)
--   watch(tbl, field, on_change) observe assignments to a field (state changes; bring-up use, see caveats)
--   trace.start/stop/around/diff find "which functions run when X happens" (bring-up)
-- LuaJIT 2.1 / Lua 5.1. Hook errors are logged to stderr and never reach the game.
local M = {}

local SELF = debug.getinfo(1, "S").short_src
local unpack = unpack or table.unpack

local function log(what, err) io.stderr:write("playtrace.instrument: ", what, " failed: ", tostring(err), "\n") end

-- wrap -----------------------------------------------------------------------------------------------
-- Replaces tbl[name]; on_call(args, results) runs after the original returns, both tables carry `n`.
-- Returns unwrap(). Works for methods living on a shared class table (wrap the class, not the instance).
-- Functions the game captured in a local/upvalue before wrapping (`local die = Player.die`) never see it.
-- Unwrapping out of stacking order is safe: the stale wrapper just becomes a pass-through.
function M.wrap(tbl, name, on_call)
  local orig = tbl[name]
  assert(type(orig) == "function", "wrap: " .. tostring(name) .. " is not a function")
  local live = true
  local function pack(...) return { n = select("#", ...), ... } end
  local function finish(args, ...)
    if live then
      local ok, err = pcall(on_call, args, pack(...))
      if not ok then log("on_call for " .. tostring(name), err) end
    end
    return ...
  end
  local function wrapper(...)
    return finish(pack(...), orig(...))
  end
  tbl[name] = wrapper
  return function()
    live = false
    if rawget(tbl, name) == wrapper then tbl[name] = orig end
  end
end

-- watch ----------------------------------------------------------------------------------------------
-- Moves tbl[field] into a hidden shadow and installs a fresh metatable on tbl (copy of the old one, with
-- __index/__newindex chained to the old ones), so every assignment goes through on_change(new, old).
-- Caveats (this is a bring-up tool, not for tables the game iterates):
--  * rawget/rawset bypass it; `pairs`/`next` no longer see the field (it lives in the shadow), so it can
--    change what the game iterates and therefore determinism (__pairs does not exist in LuaJIT 5.1 mode);
--  * getmetatable(tbl) returns a different table while watched;
--  * in-place mutation of a nested table value is not detected;
--  * every access to a missing key on tbl pays a function call.
function M.watch(tbl, field, on_change)
  local old_mt = getmetatable(tbl)
  local prev_index, prev_newindex = old_mt and old_mt.__index, old_mt and old_mt.__newindex
  local shadow = { value = rawget(tbl, field) }
  local mt = {}
  if old_mt then for k, v in pairs(old_mt) do mt[k] = v end end
  mt.__index = function(t, k)
    if k == field then return shadow.value end
    if type(prev_index) == "function" then return prev_index(t, k) end
    if prev_index ~= nil then return prev_index[k] end
  end
  mt.__newindex = function(t, k, v)
    if k == field then
      local old = shadow.value
      shadow.value = v
      if v ~= old then
        local ok, err = pcall(on_change, v, old)
        if not ok then log("on_change for " .. tostring(field), err) end
      end
    elseif type(prev_newindex) == "function" then prev_newindex(t, k, v)
    elseif prev_newindex ~= nil then prev_newindex[k] = v
    else rawset(t, k, v) end
  end
  rawset(tbl, field, nil)
  setmetatable(tbl, mt)
  return function()
    -- once the field is raw again our metamethods are bypassed for it; restore the old metatable if still ours
    rawset(tbl, field, shadow.value)
    if getmetatable(tbl) == mt then setmetatable(tbl, old_mt) end
  end
end

-- trace ----------------------------------------------------------------------------------------------
-- Call tracer on debug.sethook(fn, "c"). A call is the string "name@short_src:linedefined" ("?" if unnamed).
-- LuaJIT only runs hooks in the interpreter: starting a hook flushes compiled traces and keeps them off
-- while it is set, so tracing is slow and timing-sensitive code behaves differently (fine for bring-up).
local trace = {}
M.trace = trace
local active

-- opts: filter = Lua pattern on short_src (e.g. "^src/" or "/mygame/src/"), max = entries (default 100000),
-- c = true to include C functions (default false; instrument.lua's own frames are always skipped).
function trace.start(opts)
  assert(not active, "trace already running")
  opts = opts or {}
  local list, max, filter, with_c = {}, opts.max or 100000, opts.filter, opts.c
  local prev = { debug.gethook() }
  active = { list = list, prev = prev }
  debug.sethook(function()
    local i = debug.getinfo(2, "nS")
    if not i or i.short_src == SELF then return end
    if i.what == "C" and not with_c then return end
    if filter and not i.short_src:find(filter) then return end
    if #list >= max then list.truncated = true; return end
    list[#list + 1] = string.format("%s@%s:%d", i.name or "?", i.short_src, i.linedefined)
  end, "c")
end

-- Stops the trace, restores the previous hook, returns the list of calls (list.truncated if max was hit).
function trace.stop()
  assert(active, "trace not running")
  local a = active
  active = nil
  if a.prev[1] then debug.sethook(a.prev[1], a.prev[2], a.prev[3]) else debug.sethook() end
  return a.list
end

function trace.counts(calls)
  local counts = {}
  for _, c in ipairs(calls) do counts[c] = (counts[c] or 0) + 1 end
  return counts
end

-- Traces exactly one call of fn (say one simulation tick). Hook is removed even if fn errors (then re-raised).
-- Returns { calls = {...}, counts = { call -> n } }.
function trace.around(fn, opts)
  trace.start(opts)
  local ok, err = pcall(fn)
  local calls = trace.stop()
  if not ok then error(err, 0) end
  return { calls = calls, counts = trace.counts(calls) }
end

-- Sorted functions called in b but not in a. Each is an around() result or a plain list of calls.
function trace.diff(a, b)
  local function set(x)
    local s = {}
    for _, c in ipairs(x.calls or x) do s[c] = true end
    return s
  end
  local sa, out = set(a), {}
  for c in pairs(set(b)) do if not sa[c] then out[#out + 1] = c end end
  table.sort(out)
  return out
end

return M
