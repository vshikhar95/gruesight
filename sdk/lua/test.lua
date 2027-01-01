-- Self-tests for the Lua SDK:  luajit sdk/lua/test.lua   (any cwd; also runs on plain Lua 5.1 + LuaJIT's bit/ffi optional)
local here = debug.getinfo(1, "S").source:match("^@(.*/)") or "./"
package.path = here .. "?.lua;" .. here .. "?/init.lua;" .. package.path
local json = require("gruesight.json")
local canonical = require("gruesight.canonical")
local run = require("gruesight.run")
local Stub = require("gruesight.love.stub")
local Capture = require("gruesight.love.capture")

local passed = 0
local function eq(got, want, label)
  if got ~= want then error(string.format("%s: got %s, want %s", label or "eq", tostring(got), tostring(want)), 2) end
  passed = passed + 1
end
local function throws(fn, label)
  if pcall(fn) then error((label or "throws") .. ": expected an error", 2) end
  passed = passed + 1
end

-- json ---------------------------------------------------------------------------------------------
eq(json.encode({}), "{}", "empty table is {}")
eq(json.encode(json.array()), "[]", "marked empty array")
eq(json.encode({ events = json.array() }), '{"events":[]}', "nested empty array")
eq(json.encode({ 1, 2, 3 }), "[1,2,3]", "sequence")
eq(json.encode({ b = 1, a = { c = true, a = false } }), '{"a":{"a":false,"c":true},"b":1}', "sorted keys")
eq(json.encode(30), "30", "integer")
eq(json.encode(30.0), "30", "integral float stays an integer")
eq(json.encode(-0.0), "0", "negative zero")
eq(json.encode(2 ^ 40), "1099511627776", "large integer")
eq(json.encode(0.1), "0.1", "shortest float")
eq(json.encode(1 / 3), "0.3333333333333333", "full-precision float")
eq(json.encode({ id = json.null }), '{"id":null}', "null")
eq(json.encode("a\"b\\c\n\1é"), '"a\\"b\\\\c\\n\\u0001é"', "string escapes")
throws(function() json.encode(0 / 0) end, "nan")
throws(function() json.encode({ 1, nil, 3, n = 1 }) end, "mixed table")
throws(function() local t = {}; t.t = t; json.encode(t) end, "cycle")
eq(json.encode(json.decode("[]")), "[]", "decoded [] stays an array")
eq(json.encode(json.decode("{}")), "{}", "decoded {} stays an object")
local doc = '{"a":[1,2.5,{"b":[]}],"c":"x\\u00e9\\ud83d\\ude00\\n","d":{},"e":true,"f":-12,"g":1e3}'
local v = json.decode(doc)
eq(v.a[2], 2.5, "decode float"); eq(v.c, "x\195\169\240\159\152\128\n", "decode unicode, surrogate pair")
eq(v.g, 1000, "exponent"); eq(json.encode(v), '{"a":[1,2.5,{"b":[]}],"c":"x\195\169\240\159\152\128\\n","d":{},"e":true,"f":-12,"g":1000}', "round trip")
eq(json.decode('{"id":null,"x":1}').id, nil, "null dropped from objects")
eq(json.decode('{"id":null}', true).id, json.null, "null kept on request")
eq(json.decode("[null,1]")[1], json.null, "null kept in arrays")
eq(json.decode(' {"id" : 7 , "op":"hello"} \n').id, 7, "whitespace")
for _, bad in ipairs({ "", "{", '{"a"}', "[1,]", '"abc', "{} x", "nul", '{"a":1,}' }) do throws(function() json.decode(bad) end, "bad json " .. bad) end

-- canonical ----------------------------------------------------------------------------------------
local function build(order)
  local t = { list = { 3, 1, 2 }, nested = {} }
  for _, i in ipairs(order) do t["key" .. i] = i * 0.1; t.nested["n" .. i] = { i, tostring(i) } end
  t.fn = print
  return t
end
local asc, desc = {}, {}
for i = 1, 300 do asc[i], desc[301 - i] = i, i end
local dump_a, dump_d = canonical.dump(build(asc)), canonical.dump(build(desc))
eq(dump_a, dump_d, "dump independent of insertion order")
eq(canonical.hash(dump_a), canonical.hash(dump_d), "hash independent of insertion order")
eq(canonical.dump({ 0.1, 2 }), "{1=0.10000000000000001,2=2,}", "%.17g floats")
eq(canonical.dump({ f = print, a = 1 }), "{\"a\"=1,}", "functions skipped")
local loop = { name = "x" }; loop.self = loop
eq(canonical.dump(loop), '{"name"="x","self"=<cycle>,}', "cycle terminates")
eq(canonical.lines({ z = { 1, "x" }, a = {}, m = { k = 0.5 } }), 'a={}\nm.k=0.5\nz[1]=1\nz[2]="x"', "lines")
eq(canonical.dump({ world = 1, a = 2 }, { skip = { world = true } }), "{\"a\"=2,}", "skip keys")
eq(canonical.hash(""), "cbf29ce484222325", "fnv vector empty")
eq(canonical.hash("a"), "af63dc4c8601ec8c", "fnv vector a")
eq(canonical.hash_pure("foobar"), "85944171f73967e8", "pure-Lua fnv vector")
eq(canonical.hash_pure(dump_a), canonical.hash(dump_a), "pure Lua and native hash agree")
local interpreter = arg and arg[-1] or "luajit"
local snippet = string.format(
  "package.path=%q..package.path; local c=require('gruesight.canonical'); local t={}; for i=1,300 do t['k'..i]={i,{x=i/7}} end; io.write(c.hash_of(t))",
  here .. "?.lua;")
local p = io.popen(interpreter .. " -e '" .. snippet:gsub("'", "'\\''") .. "'")
local other = p:read("*a"); p:close()
local mine = {}; for i = 1, 300 do mine["k" .. i] = { i, { x = i / 7 } } end
eq(other, canonical.hash_of(mine), "hash stable across processes")

-- run loop -----------------------------------------------------------------------------------------
local function drive(ops, lines)
  local out, flushes = {}, 0
  local i = 0
  run(ops, {
    input = { lines = function() return function() i = i + 1; return lines[i] end end },
    output = { write = function(_, ...) out[#out + 1] = (table.concat({ ... }):gsub("\n$", "")) end, flush = function() flushes = flushes + 1 end },
    redirect_print = false,
  })
  return out, flushes
end
local ops = {
  step = function(req) return { tick = req.frames, events = json.array() } end,
  boom = function() error({ code = "unsupported", message = "no" }) end,
  crash = function() local x = nil; return x.y end,
  empty = function() end,
  badcode = function() error({ code = "weird", message = "m" }, 0) end,
  state_table = function() return { b = 1, a = 2 } end,
}
local out, flushes = drive(ops, {
  '{"id":1,"op":"step","frames":30}', "not json", '[1]', '{"id":2,"op":"nope"}', '{"id":3,"op":"boom"}', "",
  '{"id":4,"op":"crash"}', '{"id":5,"op":"empty"}', '{"id":6,"op":"badcode"}', '{"id":7,"op":"state_hash"}',
  '{"id":8,"op":"state_dump"}', '{"id":9,"op":"state_table"}', '{"id":10,"op":"quit"}', '{"id":11,"op":"step"}' })
eq(out[1], '{"id":1,"ok":{"events":[],"tick":30}}', "step response")
eq(out[2], '{"id":null,"error":{"code":"bad_request","message":"' .. out[2]:match('"message":"(.-)"}}') .. '"}}', "unparseable")
eq(out[2]:sub(1, 8), '{"id":nu', "unparseable has null id")
eq(out[3]:sub(1, 8), '{"id":nu', "non-object has null id")
eq(out[4], '{"id":2,"error":{"code":"unknown_op","message":"unknown op nope"}}', "unknown op")
eq(out[5], '{"id":3,"error":{"code":"unsupported","message":"no"}}', "error table mapped")
eq(out[6]:match('"code":"(%w+)"'), "internal", "lua error is internal")
eq(out[7], '{"id":5,"ok":{}}', "nil payload is {}")
eq(out[8]:match('"code":"(%w+)"'), "internal", "unknown code is internal")
eq(out[9], '{"id":7,"ok":{"hash":"' .. canonical.hash("a=2\nb=1") .. '","tick":30}}', "derived state_hash tracks tick")
eq(out[10], '{"id":8,"ok":{"dump":"a=2\\nb=1","tick":30}}', "derived state_dump is one line per leaf")
eq(out[11], '{"id":9,"error":{"code":"unknown_op","message":"unknown op state_table"}}', "state_table is not an op")
eq(out[12], '{"id":10,"ok":{}}', "quit answers {}")
eq(#out, 12, "nothing after quit")
eq(flushes, 12, "flush after every line")

-- love stub + capture ------------------------------------------------------------------------------
local function crc32(s)
  local crc = 0xFFFFFFFF
  for i = 1, #s do
    crc = bit.bxor(crc, s:byte(i))
    for _ = 1, 8 do crc = bit.bxor(bit.rshift(crc, 1), bit.band(0xEDB88320, -bit.band(crc, 1))) end
  end
  return bit.bxor(crc, 0xFFFFFFFF)
end
local function be32(n) return string.char(bit.band(bit.rshift(n, 24), 255), bit.band(bit.rshift(n, 16), 255), bit.band(bit.rshift(n, 8), 255), bit.band(n, 255)) end
local function chunk(tag, data) return be32(#data) .. tag .. data .. be32(crc32(tag .. data)) end
local function png(w, h) -- 8-bit grayscale, zlib "stored" block
  local raw = ("\0" .. ("\128"):rep(w)):rep(h)
  local a, b = 1, 0
  for i = 1, #raw do a = (a + raw:byte(i)) % 65521; b = (b + a) % 65521 end
  local len = #raw
  local z = "\120\1\1" .. string.char(len % 256, math.floor(len / 256), (255 - len % 256), 255 - math.floor(len / 256)) .. raw .. be32(b * 65536 + a)
  return "\137PNG\r\n\26\n" .. chunk("IHDR", be32(w) .. be32(h) .. "\8\0\0\0\0") .. chunk("IDAT", z) .. chunk("IEND", "")
end
local path = os.tmpname()
local f = io.open(path, "wb"); f:write(png(3, 5)); f:close()
local w, h = Stub.png_size(path)
eq(w, 3, "png width"); eq(h, 5, "png height")
eq(Stub.png_size(path .. ".missing"), nil, "missing png")

Stub.install{ width = 320, height = 180 }
local img = love.graphics.newImage(path)
eq(select(2, img:getDimensions()), 5, "newImage reads the PNG header")
os.remove(path)

love.filesystem.write("save.txt", "hi")
eq(love.filesystem.read("save.txt"), "hi", "in-memory write is readable")
eq(love.filesystem.getInfo("save.txt").size, 2, "getInfo of a written file")
eq(love.filesystem.read("definitely/missing"), nil, "missing file")
Stub.held.space = true
eq(love.keyboard.isDown("a", "space"), true, "isDown reads the held set")
Stub.held.space = nil
eq(love.keyboard.isDown("space"), false, "released")
Stub.set_tick(90)
eq(love.timer.getTime(), 1.5, "timer follows the tick")
love.math.setRandomSeed(7); local r1 = love.math.random(100); love.math.setRandomSeed(7)
eq(love.math.random(100), r1, "love.math.random is seedable")
local src = love.audio.newSource("boom.ogg"); src:play()
eq(Stub.played[1].path, "boom.ogg", "play is remembered"); eq(Stub.played[1].tick, 90, "with its tick")
eq(type(love.nothing), "function", "unknown love member falls back to a no-op")

local function draw()
  love.graphics.push()
  love.graphics.translate(10, 20)
  love.graphics.printf("hello", 5, 6, 100, "center")
  love.graphics.push()
  love.graphics.scale(2, 2)
  love.graphics.print("big", 1, 1)
  love.graphics.rectangle("fill", 0, 0, 10, 4)
  love.graphics.pop()
  love.graphics.draw(img, 3, 4)
  love.graphics.pop()
  love.graphics.print("top", 1, 2)
end
local frame = Capture.draw(draw)
eq(#frame.items, 5, "items recorded"); eq(#frame.texts, 3, "texts")
local t1 = frame.texts[1]
eq(t1.text, "hello", "printf text"); eq(t1.x, 15, "printf x translated"); eq(t1.y, 26, "printf y translated")
eq(t1.limit, 100, "printf limit"); eq(t1.align, "center", "printf align")
eq(frame.texts[2].x, 12, "scaled text x"); eq(frame.texts[2].y, 22, "scaled text y")
eq(frame.rects[1].w, 20, "rect scaled"); eq(frame.rects[1].x, 10, "rect origin")
eq(frame.draws[1].x, 13, "draw x"); eq(frame.draws[1].w, 3, "draw width from image"); eq(frame.draws[1].h, 5, "draw height")
eq(frame.texts[3].x, 1, "pop restored the transform")
local order = Capture.reading_order(frame.texts)
eq(order[1].text, "top", "reading order")
throws(function() Capture.draw(function() love.graphics.translate(5, 5); error("draw failed") end) end, "draw error propagates")
local after = Capture.draw(function() love.graphics.print("x", 0, 0) end)
eq(after.texts[1].x, 0, "capture state does not leak into the next frame")

print(string.format("ok: %d checks passed", passed))
