-- Self-tests for png, det, input, the stub top-ups, glyph-text capture and boot:  luajit sdk/lua/test_love2.lua
local here = debug.getinfo(1, "S").source:match("^@(.*/)") or "./"
package.path = here .. "?.lua;" .. here .. "?/init.lua;" .. package.path

local real_print = print -- boot.load redirects print to stderr
local passed = 0
local function eq(got, want, label)
  if got ~= want then error(string.format("%s: got %s, want %s", label or "eq", tostring(got), tostring(want)), 2) end
  passed = passed + 1
end
local function near(got, want, label) eq(math.abs(got - want) < 1e-9, true, (label or "near") .. " " .. tostring(got) .. " ~ " .. tostring(want)) end
local function fails(fn, pattern, label)
  local ok, err = pcall(fn)
  eq(ok, false, (label or "fails") .. " should raise")
  eq(tostring(err):find(pattern) ~= nil, true, (label or "fails") .. " message: " .. tostring(err))
end

local function unhex(h) return (h:gsub("%x%x", function(x) return string.char(tonumber(x, 16)) end)) end

---------------------------------------------------------------------------------------------------
-- png
local png = require("gruesight.png")
local FIXTURES = {
  [6] = "89504e470d0a1a0a0000000d494844520000001800000014080600000097b5fd83000001724944415478dabdd1bd8f125114c6e1c3c7cc0233c02cb07e14d2d850b80d8516dec68618b7a1d0421a1ba21275a24bd413b5304491b810568210ac686ca86f4d4c6ca8a9696ca8fd0f8eefc06e7672130b63b2c52f73e64d369be12122aaa788a4808aa884ca440d85670555510dd5897c1f4f462dd44523a2e614cf19d2688e1644bcc47385d628422e498a2214aa81c6c6e6a381b13551cfd81875c25b14ff80c88da0288a3d26373e26d7c26da31d9478466e72402ebed37510fec04d1f929be9919bc5eda15d947b4d6ebe432e7e0b770f5d4017dfc5e812bdb7ec285976ec119a58769cb659414f2ddb1e22dc3b27255ea0be6527695b2ae895653b9f116ef7a4f45bf431bef9028a3c248a7e238ae18e9ff6047d0dbd073d47c7c6f6121d19db1bd4dede0ac8ca92824a495165a5a40a5256971b4a15a5a2ae4a5595a4a6f6a5aecabeaf6e082b252d754bbaaa222375d09caaaaccd43dd1aa2673f54016aace4bd59095f265ad9a40be1d20db140ac8f6d8d89e7bfb4e0000017349444154806c0f8c0dc876cfd8806c77c2db39205f0f9037a040b62706289013430314c84edf0005721ac819da960d02b2f737647c01d940de01720277f23420278f43ef41404e1e191b9093ededcd40e69414b820452e4a894b52e67243b1920a57a4ca55a9714dea5cf77df68599a5c52de97257463c6a4e792a339e89662d739ecb8217bce4a5ac78256b5e03f94380ec5028203b636303b2333036203b3d6303b2d3096fe7807c3740de80023931314081ec0c0d5020a7fb0628903d207bb877d117940372ee5f90f105e400d905721a77e63420678ecede0bc113c899f6f65d035967a5a08b52d4fb52d24acafaa0a1744d2aba2155cd52d39fa4ae47beafbf0b6b2d2dfd53ba7a2923fdab39d5bf65a645b4cec85c5f9185bec64b7d5356fa8eacf57d20ff08903d0a05646f6c6c40f606c60664af676c40f63ae1ed1c900f03e40d28909d89010ae4f4d00005b2d73f030dca013907e43c6d2b040179ef7f91f3c803f22e907327ef9b809c6f07f71fbaab297cddcc48c80000000049454e44ae426082",
  [2] = "89504e470d0a1a0a0000000d494844520000001800000014080200000018d76ad4000000dd4944415478daadd4ab8f13511480f1af8f99b6d3dbf72c0fc118cc08d68c00c1319886b0a602046330356b468039ba21c1d460aa6b30d547379b60aa47d760aaf90f60f622205941ba6df213474ccebdf3890b10410c09a49081c0146690c31c0a5058c01256b0860d186c610725ece100355cb5a876ba7ab50857adab8606ae890b7021ae856be33ab808d7c5395c0fd7c70d7043dc0837c64d7031ee02f700f7b0c12382b01e840dafe9055ee8b5bcb6d7f122afeb39af5769dedea8fa41ead080e60984488258a24406a9c4993c1649a6f27426692e9773c90a79a1220b79b5420e7d66000000de4944415494e94aaed632dbc83b937c2b1f76322fe57a2fc5413ed5785dc50e4f77c6d8cfb95fdd20ec7b036f7837760021b4a00d9d63289146b1c68926a9a69966a232d5e94c67b9e6739d175aa8ea42174b5dae74b5d6f54637a6b6d5ed4e77a5967bdd1ff450e37315bb7bba33c67ecbfdea7aa320fc1a84e3ca7f63574f4397db8f7ad0bf23fe6736221bc4962476999a647625964fed7a669adb97b9ad0afba6660bfbbeb472653fd6f67363bfccfa5b7bb2b367a5bddcdb9b83bdaf71531d3a3cdd19637fe4c8baa33f758370e2c5dec5b1b1273084118cfdfcd76f78558545f50cd5fe0000000049454e44ae426082",
  [0] = "89504e470d0a1a0a0000000d4948445200000018000000140800000000b2dea25f0000001c4944415478da6360e01291d330b2710b884ac9ab68ea99b660d5967d272edd7981efbd4b0000001c49444154c6c8c0851d3031e000cc0cacd8010b034e306af900580e006dfb30ad6775fded0000000049454e44ae426082",
  [4] = "89504e470d0a1a0a0000000d49484452000000180000001408040000003dbc3508000000544944415478daedcf3f0fc1501405f0e3cf5bde6c369bcd66b3d9dca0c10b1a341844421a34a441c364369bcd66b3d9d7385abd9f427a4f72ef6fb9c3012ccd028b2cb16c5758658d755ac6d0e5825b9e9c2b6fbcf3c1a7fb2b47e6cd0000005549444154e29b1f66408d5f6c1d8a8c0e448ef645aef61265914c0ba1a88b4034802f1ac313cd72982ba8a63a473b4e471d447db5138dd45a3455cb7cf4d5c045fedb388a7ad88b86d8882658c5272d9d96fedbd25fe864d4d5b2a7488d0000000049454e44ae426082",
  [3] = "89504e470d0a1a0a0000000d4948445200000018000000140803000000a06b0db10000000c504c54450a141e28323c46505ac8d2dc8fe1559e0000000474524e53ff80000712c7ee48000000234944415478da7590b10d00300cc220f0ffc755db03e2482c1e6281e4c916ff3b5b06b8333b7781591a92d700000023494441549bdc3fe020ee5c70947a88dc0e38a89f438ed256c2de825f438ed026a5ad1e8a7c5fc32fadd21d0000000049454e44ae426082",
}

-- the fixtures (made with zlib level 9: dynamic and fixed Huffman blocks, filters 0-4 cycling per row, split IDAT)
-- are 24x20 with pixel (x, y) = r (x*10)%256, g (y*12)%256, b (x*y)%256, a 255 except when (x+y)%5 == 0 -> 100+x
local W, H = 24, 20
local function expect(ctype, x, y)
  local r, g, b, a = (x * 10) % 256, (y * 12) % 256, (x * y) % 256, ((x + y) % 5 ~= 0) and 255 or 100 + x
  if ctype == 6 then return r, g, b, a end
  if ctype == 2 then return r, g, b, 255 end
  if ctype == 0 then return r, r, r, 255 end
  if ctype == 4 then return r, r, r, a end
  local pal = { { 10, 20, 30, 255 }, { 40, 50, 60, 128 }, { 70, 80, 90, 0 }, { 200, 210, 220, 7 } }
  local c = pal[(x + y) % 4 + 1]
  return c[1], c[2], c[3], c[4]
end
for _, pure in ipairs({ false, true }) do
  for ctype, hex in pairs(FIXTURES) do
    local img = png.decode(unhex(hex), { pure = pure })
    local label = "colour type " .. ctype .. (pure and " pure" or " libz")
    eq(img.width, W, label .. " width"); eq(img.height, H, label .. " height")
    for y = 0, H - 1 do
      for x = 0, W - 1 do
        local r, g, b, a = img:getBytes(x, y)
        local er, eg, eb, ea = expect(ctype, x, y)
        if r ~= er or g ~= eg or b ~= eb or a ~= ea then
          error(string.format("%s pixel (%d,%d): got %d,%d,%d,%d want %d,%d,%d,%d", label, x, y, r, g, b, a, er, eg, eb, ea))
        end
      end
    end
    passed = passed + 1
    local r, g, b, a = img:getPixel(1, 0)
    near(r, ({ [6] = 10, [2] = 10, [0] = 10, [4] = 10 })[ctype] and 10 / 255 or 40 / 255, label .. " getPixel is 0..1")
  end
end

-- an encoder with stored (deflate level 0) blocks and every filter type, to test without zlib
local function crc_free_chunk(kind, body)
  return string.char(math.floor(#body / 16777216) % 256, math.floor(#body / 65536) % 256, math.floor(#body / 256) % 256, #body % 256)
    .. kind .. body .. "\0\0\0\0"
end
local function be32(n) return string.char(math.floor(n / 16777216) % 256, math.floor(n / 65536) % 256, math.floor(n / 256) % 256, n % 256) end
local function encode_stored(w, h, ctype, pixel) -- pixel(x, y) -> array of channel bytes
  local chans = ({ [0] = 1, [2] = 3, [4] = 2, [6] = 4 })[ctype]
  local raw, prev = {}, {}
  for i = 1, w * chans do prev[i] = 0 end
  for y = 0, h - 1 do
    local row = {}
    for x = 0, w - 1 do for _, v in ipairs(pixel(x, y)) do row[#row + 1] = v end end
    local ft = y % 5
    raw[#raw + 1] = string.char(ft)
    for i, v in ipairs(row) do
      local a = row[i - chans] or 0
      local b = prev[i]
      local c = prev[i - chans] or 0
      local pred = 0
      if ft == 1 then pred = a elseif ft == 2 then pred = b elseif ft == 3 then pred = math.floor((a + b) / 2)
      elseif ft == 4 then
        local p = a + b - c
        local pa, pb, pc = math.abs(p - a), math.abs(p - b), math.abs(p - c)
        pred = (pa <= pb and pa <= pc) and a or (pb <= pc and b or c)
      end
      raw[#raw + 1] = string.char((v - pred) % 256)
    end
    prev = row
  end
  local data = table.concat(raw)
  local z, pos = { "\120\1" }, 1
  repeat
    local chunk = data:sub(pos, pos + 99) -- tiny blocks: exercises block boundaries
    pos = pos + #chunk
    local final = pos > #data and 1 or 0
    z[#z + 1] = string.char(final) .. string.char(#chunk % 256, math.floor(#chunk / 256)) ..
      string.char((255 - #chunk % 256), 255 - math.floor(#chunk / 256)) .. chunk
  until final == 1
  local s1, s2 = 1, 0
  for i = 1, #data do s1 = (s1 + data:byte(i)) % 65521; s2 = (s2 + s1) % 65521 end
  z[#z + 1] = be32(s2 * 65536 + s1) -- Adler-32, which libz verifies
  return "\137PNG\r\n\26\n" .. crc_free_chunk("IHDR", be32(w) .. be32(h) .. string.char(8, ctype, 0, 0, 0))
    .. crc_free_chunk("IDAT", table.concat(z)) .. crc_free_chunk("IEND", "")
end
for _, ctype in ipairs({ 0, 2, 4, 6 }) do
  local function px(x, y)
    local r, g, b, a = (x * 37 + y * 11) % 256, (x * y * 3) % 256, (200 - x - y) % 256, (x * 9 + 5) % 256
    return ({ [0] = { r }, [2] = { r, g, b }, [4] = { r, a }, [6] = { r, g, b, a } })[ctype]
  end
  for _, pure in ipairs({ false, true }) do
    local img = png.decode(encode_stored(17, 13, ctype, px), { pure = pure })
    local bad
    for y = 0, 12 do
      for x = 0, 16 do
        local want = px(x, y)
        local r, g, b, a = img:getBytes(x, y)
        local er, eg, eb, ea
        if ctype == 0 then er, eg, eb, ea = want[1], want[1], want[1], 255
        elseif ctype == 2 then er, eg, eb, ea = want[1], want[2], want[3], 255
        elseif ctype == 4 then er, eg, eb, ea = want[1], want[1], want[1], want[2]
        else er, eg, eb, ea = want[1], want[2], want[3], want[4] end
        if r ~= er or g ~= eg or b ~= eb or a ~= ea then bad = string.format("(%d,%d)", x, y) end
      end
    end
    eq(bad, nil, "stored-block PNG, colour type " .. ctype .. (pure and " pure" or " libz") .. " mismatch at " .. tostring(bad))
  end
end

fails(function() png.decode("not a png") end, "not a PNG", "garbage")
fails(function()
  local d = unhex(FIXTURES[6]); png.decode(d:sub(1, 24) .. "\16" .. d:sub(26))
end, "bit depth 16", "depth 16")
eq(select(2, png.load("/nonexistent/x.png")) ~= nil, true, "missing file gives nil, err")

-- a real PNG from Mari0 (read only), if MARI0_DIR names a checkout: libz and pure inflate agree and the size matches the header
do
  local dir = os.getenv("MARI0_DIR")
  local path = dir and dir .. "/graphics/portaltiles.png"
  if path and io.open(path, "rb") then
    local a, b = png.load(path), png.load(path, { pure = true })
    local Stub = require("gruesight.love.stub")
    local sw, sh = Stub.png_size(path)
    eq(a.width, sw, "real png width"); eq(a.height, sh, "real png height")
    local diff = 0
    for y = 0, a.height - 1 do
      for x = 0, a.width - 1 do
        local r1, g1, b1, a1 = a:getBytes(x, y)
        local r2, g2, b2, a2 = b:getBytes(x, y)
        if r1 ~= r2 or g1 ~= g2 or b1 ~= b2 or a1 ~= a2 then diff = diff + 1 end
      end
    end
    eq(diff, 0, "real png: libz and pure Lua decode identically")
  else
    print("note: MARI0_DIR unset or Mari0 PNG not present, real-PNG check skipped")
  end
end

---------------------------------------------------------------------------------------------------
-- det
local det = require("gruesight.det")
local builtin = pairs
local function keys_of(t) local out = {} for k in pairs(t) do out[#out + 1] = k end return out end
local function join(list) local s = {} for i, v in ipairs(list) do s[i] = tostring(v) end return table.concat(s, ",") end

local uninstall = det.install_pairs()
eq(pairs ~= builtin, true, "install replaces pairs")
local t1, t2 = {}, {}
local names = { "zeta", "alpha", "mid", "beta", "omega", "x1", "x10", "x2" }
for _, n in ipairs(names) do t1[n] = true end
for i = #names, 1, -1 do t2[names[i]] = true end
for i = 1, 50 do t2["pad" .. i] = true; t2["pad" .. i] = nil end -- different hash layout
eq(join(keys_of(t1)), join(keys_of(t2)), "same keys, different insertion order, same iteration")
eq(join(keys_of(t1)), "alpha,beta,mid,omega,x1,x10,x2,zeta", "strings ascending")

local obj1, obj2, fn1 = {}, {}, function() end
local mixed = { [true] = 1, [false] = 2, [2.5] = 3, [-1] = 4, [10] = 5, b = 6, a = 7, [obj1] = 8, [fn1] = 9, [obj2] = 10 }
local order = keys_of(mixed)
eq(join({ order[1], order[2], order[3], order[4] }), "-1,2.5,10,a", "numbers ascending, then strings")
eq(join({ order[5], order[6], order[7] }), "b,false,true", "then booleans, false first")
eq(#order, 10, "all keys visited")
-- other types: stable across calls and across a rebuilt table with the same objects in another order
local again = { [obj2] = 1, [fn1] = 1, [obj1] = 1 }
local function others(t) local o = {} for k in pairs(t) do if type(k) == "table" or type(k) == "function" then o[#o + 1] = k end end return o end
local a1, a2 = others(mixed), others(again)
for i = 1, 3 do eq(a1[i], a2[i], "object key order stable " .. i) end

-- nested, arrays, nil-ing mid-loop, empty
local nested = { b = { y = 1, x = 2 }, a = { q = 1, p = 2 } }
local seen = {}
for k, v in pairs(nested) do for k2 in pairs(v) do seen[#seen + 1] = k .. k2 end end
eq(join(seen), "ap,aq,bx,by", "nested")
local arr = { 10, 20, 30 }
local s = 0
for i, v in pairs(arr) do s = s + i * v end
eq(s, 140, "array")
local drop = { a = 1, b = 2, c = 3 }
local visited = {}
for k in pairs(drop) do visited[#visited + 1] = k; drop.c = nil end
eq(join(visited), "a,b", "removing a later key mid-loop skips it")
eq(next({}), nil, "empty")
for _ in pairs({}) do error("empty table iterated") end
local with_mt = setmetatable({}, { __pairs = function() return function(_, k) if not k then return 1, "one" end end end })
for k, v in pairs(with_mt) do eq(v, "one", "__pairs honoured") end
local sorted = {}
for k in det.sorted({ c = 1, a = 1, b = 1 }) do sorted[#sorted + 1] = k end
eq(join(sorted), "a,b,c", "det.sorted")

uninstall()
eq(pairs, builtin, "uninstall restores the builtin")
uninstall() -- twice is harmless
eq(pairs, builtin, "double uninstall")

---------------------------------------------------------------------------------------------------
-- input
local input = require("gruesight.input")
local i1 = input.new()
eq(i1:down("a"), false, "nothing held")
i1:set({ "a", "b" })
eq(i1:pressed("a"), true, "pressed on the first tick"); eq(i1:down("b"), true, "down")
i1:set({ "a" })
eq(i1:pressed("a"), false, "held is not pressed"); eq(i1:down("a"), true, "still down")
eq(i1:released("b"), true, "released")
i1:set({ "a", "b" })
eq(i1:pressed("b"), true, "pressed again")
eq(table.concat(i1:pressed_list(), ","), "b", "pressed_list")
i1:set({})
eq(table.concat(i1:released_list(), ","), "a,b", "released_list sorted")
i1:set({ a = true, b = false })
eq(table.concat(i1:held(), ","), "a", "set form { name = bool }")
-- shared instance
input.set({ "x" })
eq(input.pressed("x"), true, "module-level pressed"); input.set({ "x" }); eq(input.pressed("x"), false, "module-level held")
input.reset(); eq(input.down("x"), false, "reset")

---------------------------------------------------------------------------------------------------
-- stub top-ups
local Stub = require("gruesight.love.stub")
Stub.install{ root = here .. "examples/love_minimal", width = 160, height = 90 }
local l = love
eq(l._version_major, 11, "love._version_major")
local r, g, b, a = l.math.colorFromBytes(255, 128, 0)
near(r, 1); near(g, 128 / 255); near(a, 1, "alpha defaults to 1")
local rb, gb, bb, ab = l.math.colorToBytes(1, 0.5, 0, 0.2)
eq(rb, 255); eq(gb, 128); eq(bb, 0); eq(ab, 51, "colorToBytes")
eq(select(4, l.math.colorToBytes(1, 1, 1)), 255, "colorToBytes alpha default")
near(l.math.gammaToLinear(1), 1); near(l.math.gammaToLinear(0), 0)
near(l.math.gammaToLinear(0.5), 0.21404114048223, "gammaToLinear(0.5)")
near(l.math.linearToGamma(l.math.gammaToLinear(0.3)), 0.3, "gamma round trip")
local gr, gg, gb2, ga = l.math.gammaToLinear(0.5, 0.5, 0.5, 0.25)
eq(ga, 0.25, "gamma leaves alpha alone")
eq(type(l.math.gammaToLinear({ 0.5, 0.5, 0.5, 1 })), "table", "gamma on a table")

eq(select("#", l.graphics.getBackgroundColor()), 4, "background colour")
local br = l.graphics.getBackgroundColor(); eq(br, 0, "default background is black")
l.graphics.setBackgroundColor(0.25, 0.5, 0.75)
local r2, g2, b2, a2 = l.graphics.getBackgroundColor()
near(r2, 0.25); near(g2, 0.5); near(b2, 0.75); near(a2, 1, "setBackgroundColor remembered")
l.graphics.setBackgroundColor({ 0.1, 0.2, 0.3, 0.4 })
eq(select(4, l.graphics.getBackgroundColor()), 0.4, "setBackgroundColor(table)")
l.graphics.setColor(0.5, 0.25, 1)
near(l.graphics.getColor(), 0.5, "setColor remembered")

-- types
local img = l.graphics.newImage("nonexistent.png")
local quad = l.graphics.newQuad(0, 0, 8, 8, img)
local cases = { { img, "Image", { "Image", "Texture", "Drawable", "Object" } }, { quad, "Quad", { "Quad", "Object" } },
  { l.graphics.newCanvas(10, 10), "Canvas", { "Canvas", "Texture", "Drawable", "Object" } },
  { l.graphics.newFont(12), "Font", { "Font", "Object" } }, { l.graphics.newSpriteBatch(img), "SpriteBatch", { "SpriteBatch", "Drawable", "Object" } },
  { l.audio.newSource("x.ogg"), "Source", { "Source", "Object" } }, { l.image.newImageData(2, 2), "ImageData", { "ImageData", "Data", "Object" } } }
for _, c in ipairs(cases) do
  eq(c[1]:type(), c[2], c[2] .. ":type()")
  for _, t in ipairs(c[3]) do eq(c[1]:typeOf(t), true, c[2] .. " typeOf " .. t) end
  eq(c[1]:typeOf("Quad") and c[2] ~= "Quad", false, c[2] .. " is not a Quad")
end
eq(img:typeOf("Canvas"), false, "an Image is not a Canvas")

-- fonts: the BMFont signature no longer breaks arithmetic
local bm = l.graphics.newFont("x.fnt", "x.png")
eq(type(bm:getHeight()), "number", "newFont(fnt, image) has a numeric height")
eq(l.graphics.newFont("a.ttf", 20):getHeight(), 20, "newFont(path, size)")
eq(l.graphics.newFont(14):getHeight(), 14, "newFont(size)")

-- mouse
Stub.mouse.x, Stub.mouse.y, Stub.mouse.down[1] = 12, 34, true
local mx, my = l.mouse.getPosition()
eq(mx, 12); eq(my, 34); eq(l.mouse.getX(), 12); eq(l.mouse.isDown(1), true); eq(l.mouse.isDown(2), false); eq(l.mouse.isDown(2, 1), true)

-- registry and preloads
local reg = debug.getregistry()
eq(reg.ImageData ~= nil, true, "registry ImageData"); eq(type(reg.Text), "table", "registry Text"); eq(type(reg.SpriteBatch), "table", "registry SpriteBatch")
eq(type(require("love.system")), "table", "preload love.system")
local utf8 = require("utf8")
eq(utf8.len("h\195\169llo"), 5, "utf8.len"); eq(utf8.char(104, 233, 8364), "h\195\169\226\130\172", "utf8.char")
eq(utf8.codepoint("\226\130\172"), 8364, "utf8.codepoint")
eq(type(require("socket").gettime()), "number", "socket.gettime")

-- ImageData and Image:getData over PNG files
do
  local dir = os.tmpname(); os.remove(dir); os.execute("mkdir -p '" .. dir .. "'")
  local path = dir .. "/pic.png"
  local f = io.open(path, "wb"); f:write(unhex(FIXTURES[6])); f:close()
  local data = l.image.newImageData(path)
  eq(data:getWidth(), W, "ImageData width before decode"); eq(data:getHeight(), H)
  local pr, pg, pb, pa = data:getPixel(3, 2)
  near(pr, 30 / 255); near(pg, 24 / 255); near(pb, 6 / 255); near(pa, 103 / 255, "ImageData:getPixel")
  data:setPixel(3, 2, 1, 0, 0.5, 0.25)
  local qr, qg, qb, qa = data:getPixel(3, 2)
  near(qr, 1); near(qg, 0); near(qb, 128 / 255, "setPixel rounds to a byte"); near(qa, 64 / 255)
  local count = 0
  data:mapPixel(function(x, y, pr_, pg_, pb_, pa_) count = count + 1; if x == 0 and y == 0 then return 0, 1, 0, 1 end end)
  eq(count, W * H, "mapPixel visits every pixel"); near(select(2, data:getPixel(0, 0)), 1, "mapPixel writes")
  local clone = data:clone(); clone:setPixel(0, 0, 0, 0, 0, 0)
  near(select(2, data:getPixel(0, 0)), 1, "clone is independent")
  fails(function() data:getPixel(W, 0) end, "out%-of%-range", "out of range")
  -- images
  local image = l.graphics.newImage(path)
  eq(image:getWidth(), W, "newImage width from the header")
  local d2 = image:getData()
  near(d2:getPixel(3, 2), 30 / 255, "Image:getData pixels"); eq(image:getData(), d2, "getData is stable")
  local from_data = l.graphics.newImage(data)
  eq(from_data:getData(), data, "newImage(ImageData):getData")
  -- ImageData from PNG bytes, and a missing file (blank 1x1, as before)
  near(l.image.newImageData(unhex(FIXTURES[6])):getPixel(1, 0), 10 / 255, "ImageData from bytes")
  eq(select(1, l.image.newImageData("/nonexistent.png"):getWidth()), 1, "missing PNG is a blank 1x1")
  os.remove(path); os.execute("rmdir '" .. dir .. "'")
end

---------------------------------------------------------------------------------------------------
-- capture: glyph text, draw items, batches, rng freezing
local Capture = require("gruesight.love.capture")
do
  local font = l.graphics.newImage("font.png")
  local CH = "abcdefghijklmnopqrstuvwxyz0123456789: "
  local quads, map = {}, {}
  for i = 1, #CH do
    local c = CH:sub(i, i)
    quads[c] = l.graphics.newQuad((i - 1) * 8, 0, 8, 8, font)
    map[quads[c]] = c
  end
  local function text(s, x, y, scale)
    scale = scale or 1
    for i = 1, #s do l.graphics.draw(font, quads[s:sub(i, i)], x + (i - 1) * 8 * scale, y, 0, scale, scale) end
  end
  local frame = Capture.draw(function()
    text("score 120", 4, 4)
    text("hi", 100, 4)
    l.graphics.push(); l.graphics.translate(10, 40); text("level 1-1", 0, 1); l.graphics.pop() -- off-by-one baseline, translated
    text("big", 20, 70, 2)
  end)
  local d = frame.draws[1]
  eq(d.drawable, font, "draw items keep the drawable"); eq(d.quad, quads.s, "draw items keep the quad"); eq(d.image, "font.png", "image path")
  local words = Capture.words(frame, map)
  local out = {}
  for i, w in ipairs(words) do out[i] = w.text end
  eq(table.concat(out, "|"), "score|120|hi|level|1|1|big", "words in reading order (the '-' has no glyph, so 1-1 splits)")
  eq(words[1].x, 4); eq(words[1].y, 4); eq(words[1].w, 40, "word width"); eq(words[1].h, 8)
  eq(words[7].w, 48, "scaled glyphs"); eq(words[7].h, 16)
  -- function mapping, viewport-string keys, and ignoring unmapped quads
  local by_key = {}
  for c, q in pairs(quads) do by_key[table.concat({ q:getViewport() }, ",")] = c end
  local words2 = Capture.words(frame, by_key)
  eq(#words2, #words, "viewport-key mapping")
  local words3 = Capture.words(frame, function(q) return map[q] == "s" and "S" or nil end)
  eq(#words3 > 0 and words3[1].text, "S", "function mapping; unmapped glyphs skipped")
  eq(#Capture.words(frame, map, { image = "other.png" }), 0, "image filter")
  -- wide gaps split words even without a blank glyph
  local f2 = Capture.draw(function() text("ab", 0, 0); text("cd", 40, 0) end)
  local w2 = Capture.words(f2, map)
  eq(#w2, 2, "gap splits"); eq(w2[2].text, "cd")

  -- sprite batches: one draw per sprite, offset by the batch position
  local batch = l.graphics.newSpriteBatch(font)
  batch:add(quads.a, 0, 0); batch:add(quads.b, 8, 0); batch:add(quads.c, 16, 0)
  eq(batch:getCount(), 3, "batch counts adds")
  local f3 = Capture.draw(function() l.graphics.draw(batch, 50, 30) end)
  eq(#f3.draws, 3, "batch -> draw per sprite"); eq(f3.draws[2].x, 58); eq(f3.draws[2].y, 30); eq(f3.draws[2].batch, true)
  eq(Capture.words(f3, map)[1].text, "abc", "words from a sprite batch")
  batch:clear()
  eq(#Capture.draw(function() l.graphics.draw(batch, 0, 0) end).draws, 0, "cleared batch draws nothing")
  -- drawables that answer getDimensions with nothing no longer break draw
  local odd = l.graphics.newParticleSystem()
  Capture.draw(function() l.graphics.draw(odd, 1, 2) end)

  -- rng freezing
  local real_random = math.random
  local seen
  Capture.draw(function() seen = { math.random(), math.random(7), l.math.random(5, 9) } end, { freeze_rng = true })
  eq(seen[1], 0.5, "frozen math.random()"); eq(seen[2], 1, "frozen math.random(n)"); eq(seen[3], 5, "frozen love.math.random(m, n)")
  eq(math.random, real_random, "math.random restored")
end

---------------------------------------------------------------------------------------------------
-- boot, driving the love_minimal example game
local boot = require("gruesight.love.boot")
local Input = require("gruesight.input")
local game_dir = here .. "examples/love_minimal"
do
  boot.load(game_dir, { width = 160, height = 90, pairs = true })
  eq(pairs ~= builtin, true, "boot.load(pairs = true) installs sorted pairs")
  boot.keys({ left = "a", right = "d", jump = "space" })
  eq(type(love.update), "function", "main.lua ran")

  local function run(seed, plan) -- plan: list of { frames, buttons }
    boot.seed(seed)
    boot.tick = 0
    Input.reset()
    love.load()
    local total = 0
    for _, p in ipairs(plan) do total = total + boot.step(p[1], p[2]) end
    return total, game_state()
  end
  local plan = { { 3, { "right" } }, { 1, {} }, { 2, { "jump" } }, { 1, {} }, { 4, { "jump" } }, { 4, { "left" } } }
  local n1, s1 = run(42, plan)
  eq(n1, 15, "boot.step returns the ticks run"); eq(boot.tick, 15, "boot.tick")
  eq(s1.score, 2, "space pressed twice (a tick between presses), a held jump is one press")
  eq(s1.player.x, 20 + 3 - 4, "held keys move the player via love.keyboard.isDown")
  eq(s1.trail, "cgko", "pairs order in the game is sorted")
  local _, s2 = run(42, plan)
  local c1 = require("gruesight.canonical")
  eq(c1.hash(c1.dump(s1)), c1.hash(c1.dump(s2)), "same seed, same plan: same state")
  -- split invariance: the same inputs in different step sizes
  local _, s3 = run(42, { { 1, { "right" } }, { 2, { "right" } }, { 1, {} }, { 1, { "jump" } }, { 1, { "jump" } }, { 1, {} }, { 4, { "jump" } }, { 4, { "left" } } })
  eq(s3.score, 2, "splitting steps keeps edges"); eq(s3.player.x, s1.player.x, "splitting steps keeps movement")
  local _, s4 = run(7, plan)
  eq(s4.things.coin.x ~= s1.things.coin.x or s4.things.gem.x ~= s1.things.gem.x, true, "a different seed gives a different level")

  -- RNG helpers
  boot.seed(5)
  local a1 = love.math.random(); boot.seed(5); eq(love.math.random(), a1, "love.math.random reseeds")
  boot.seed(5); local m1 = math.random(); boot.seed(5); eq(math.random(), m1, "math.random reseeds")
  local lo, hi = love.math.getRandomSeed(); eq(lo, 5, "getRandomSeed low"); eq(hi, 0, "getRandomSeed high")
  love.math.setRandomSeed(9, 1); lo, hi = love.math.getRandomSeed(); eq(lo, 9); eq(hi, 1, "setRandomSeed(low, high)")
  boot.seed(5)
  local g1, g2 = love.math.newRandomGenerator(), love.math.newRandomGenerator()
  boot.seed(5)
  local h1, h2 = love.math.newRandomGenerator(), love.math.newRandomGenerator()
  eq(g1:random(), h1:random(), "unseeded generators are deterministic"); eq(g2:random(), h2:random(), "second generator too")
  eq(love.math.newRandomGenerator(77):random(), love.math.newRandomGenerator(77):random(), "explicit seed")

  -- opts: draw / capture / early stop / hooks
  local draws = 0
  local orig_draw = love.draw
  love.draw = function() draws = draws + 1 end
  boot.step(3, {}, nil, { draw = "every" }); eq(draws, 3, "draw = every")
  boot.step(3, {}, nil, { draw = "last" }); eq(draws, 4, "draw = last")
  love.draw = orig_draw
  local ticks, frame = boot.step(2, {}, nil, { capture = true })
  eq(ticks, 2); eq(#Capture.words(frame, glyph) > 0, true, "capture returns the last frame")
  local order = {}
  boot.step(2, {}, nil, { before_tick = function(t) order[#order + 1] = "b" .. t end, after_tick = function(t) order[#order + 1] = "a" .. t end })
  eq(table.concat(order, ","), "b" .. (boot.tick - 1) .. ",a" .. (boot.tick - 1) .. ",b" .. boot.tick .. ",a" .. boot.tick, "tick hooks")
  Stub.quit = true
  eq(boot.step(5, {}), 1, "stops after the tick in which the game quit")
  Stub.quit = false
  eq(boot.step(0, {}), 0, "zero frames")
end

real_print(string.format("ok: %d checks passed", passed))
