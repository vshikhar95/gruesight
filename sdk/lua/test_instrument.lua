-- Self-tests for gruesight.instrument:  luajit sdk/lua/test_instrument.lua
local here = debug.getinfo(1, "S").source:match("^@(.*/)") or "./"
package.path = here .. "?.lua;" .. here .. "?/init.lua;" .. package.path
local I = require("gruesight.instrument")
local unpack = unpack or table.unpack

local passed = 0
local function eq(got, want, label)
  if got ~= want then error(string.format("%s: got %s, want %s", label or "eq", tostring(got), tostring(want)), 2) end
  passed = passed + 1
end

-- wrap ---------------------------------------------------------------------------------------------
local T = {}
function T.f(a, b) return a, nil, b, nil end
local seen
local unwrap = I.wrap(T, "f", function(args, res) seen = { args = args, res = res } end)
local n = select("#", T.f(1, 2))
eq(n, 4, "multiple returns incl. trailing nil preserved")
eq(select(3, T.f(1, 2)), 2, "values preserved")
eq(seen.args.n, 2, "args n"); eq(seen.args[2], 2, "args")
eq(seen.res.n, 4, "results n"); eq(seen.res[3], 2, "results")
unwrap()
seen = nil; T.f(1, 2); eq(seen, nil, "unwrap restores the original")

-- on_call errors never propagate (stderr noise is expected)
local real_stderr = io.stderr
io.stderr = { write = function() end }
I.wrap(T, "f", function() error("boom") end)
eq(T.f(7, 8), 7, "on_call error swallowed, result returned")
io.stderr = real_stderr
T.f = nil
function T.g(x) return x * 2 end
local order = {}
local u1 = I.wrap(T, "g", function() order[#order + 1] = "a" end)
local u2 = I.wrap(T, "g", function() order[#order + 1] = "b" end)
eq(T.g(2), 4, "stacked result"); eq(table.concat(order), "ab", "inner fires first")
u1() -- out of order: the outer wrapper must keep working
order = {}; T.g(1); eq(table.concat(order), "b", "stale inner is pass-through")
u2(); order = {}; eq(T.g(3), 6, "after both unwraps"); eq(#order, 0, "nothing fires")

-- watch --------------------------------------------------------------------------------------------
local log = {}
local obj = { hp = 3, other = 1 }
local unwatch = I.watch(obj, "hp", function(new, old) log[#log + 1] = tostring(old) .. ">" .. tostring(new) end)
eq(obj.hp, 3, "reads through shadow"); eq(rawget(obj, "hp"), nil, "raw field moved")
obj.hp = 3; eq(#log, 0, "no change, no call")
obj.hp = 2; obj.hp = nil; obj.hp = 5
eq(table.concat(log, ","), "3>2,2>nil,nil>5", "old/new values")
obj.other = 9; eq(rawget(obj, "other"), 9, "other keys untouched")
unwatch(); eq(rawget(obj, "hp"), 5, "unwatch restores raw field"); eq(getmetatable(obj), nil, "metatable restored")
obj.hp = 1; eq(#log, 3, "no calls after unwatch")

local class = { speed = 10 }
local inst = setmetatable({ hp = 1 }, { __index = class })
local written = {}
getmetatable(inst).__newindex = function(t, k, v) rawset(written, k, v) end
local un = I.watch(inst, "hp", function() end)
eq(inst.speed, 10, "existing __index (table) chained")
inst.extra = 1; eq(written.extra, 1, "existing __newindex (function) chained")
un()
local fidx = setmetatable({}, { __index = function(_, k) return k .. "!" end })
I.watch(fidx, "x", function() end)
eq(fidx.y, "y!", "existing __index (function) chained")

-- trace --------------------------------------------------------------------------------------------
local tr = I.trace
local function idle() end
local function die() end
local function tick(dead) idle(); if dead then die() end end
local function runner(dead) return function() tick(dead) end end  -- one source line, so the closures compare equal
local normal, death = tr.around(runner(false)), tr.around(runner(true))
local function has(list, name) for _, c in ipairs(list) do if c:find("^" .. name .. "@") then return true end end end
eq(has(normal.calls, "idle"), true, "records named functions")
eq(normal.counts[normal.calls[1]] ~= nil, true, "counts")
local d = tr.diff(normal, death)
eq(#d, 1, "diff size"); eq(d[1]:find("^die@") ~= nil, true, "diff finds die")
eq(#tr.diff(death, normal), 0, "diff is one-directional")

local other = tr.around(function() tick(true) end, { filter = "no_such_path" })
eq(#other.calls, 0, "filter excludes")
tr.start({ filter = "test_instrument" }); tick(true); local kept = tr.stop()
eq(#kept > 0, true, "filter keeps matching source")
tr.start({ max = 2 }); tick(true); local cut = tr.stop()
eq(#cut, 2, "max entries"); eq(cut.truncated, true, "truncated flag")

-- hooks are removed on error and a previous hook is restored
local prev_calls = 0
local function prev_hook() prev_calls = prev_calls + 1 end
debug.sethook(prev_hook, "c")
local ok = pcall(tr.around, function() error("sim crashed") end)
eq(ok, false, "error propagates")
eq(debug.gethook(), prev_hook, "previous hook restored after error")
debug.sethook()
eq(debug.gethook(), nil, "no hook left behind")
tr.start(); tr.stop(); eq(debug.gethook(), nil, "start/stop leaves no hook")

print(string.format("ok: %d checks passed", passed))
