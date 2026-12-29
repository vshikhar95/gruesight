-- Self-tests for the provenance helpers:  luajit sdk/lua/test_provenance.lua
local here = debug.getinfo(1, "S").source:match("^@(.*/)") or "./"
package.path = here .. "?.lua;" .. here .. "?/init.lua;" .. package.path
local playtrace = require("playtrace")
local json = playtrace.json

local passed = 0
local function eq(got, want, label)
  if got ~= want then error(string.format("%s: got %s, want %s", label, tostring(got), tostring(want)), 2) end
  passed = passed + 1
end

eq(json.encode(playtrace.game("a")), '{"source":"game","text":"a"}', "game line")
eq(json.encode(playtrace.derived("b", "d = x")), '{"rule":"d = x","source":"derived","text":"b"}', "derived line with its rule")
eq(json.encode(playtrace.authored("c")), '{"source":"authored","text":"c"}', "authored line")
eq(json.encode(playtrace.line(nil, "u")), '{"text":"u"}', "unspecified source is just text")
eq(pcall(playtrace.line, "made-up", "x"), false, "unknown source is refused")

local p = playtrace.perception({ lines = { playtrace.game("one"), playtrace.authored("two"), playtrace.derived("three", "r") } })
eq(p.text, "one\ntwo\nthree", "text is the lines joined with a newline")
eq(playtrace.perception({}).text, "", "no lines, empty text")

print(string.format("ok: %d checks passed", passed))
