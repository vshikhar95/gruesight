-- SPDX-License-Identifier: Apache-2.0
-- A headless `love` table, so a LÖVE game's own update code runs under plain luajit, deterministically:
-- no window, no GPU, no audio device, no wall clock, no disk writes.
--
--   local Stub = require("gruesight.love.stub")
--   Stub.install{ root = "src", width = 800, height = 600, tick_rate = 60 }   -- defines the global `love`
--   dofile("src/main.lua"); love.load()
--   Stub.held.space = true; Stub.set_tick(n); love.update(Stub.dt)
--
-- graphics   images/quads/fonts/canvases are plain objects; image sizes come from PNG headers; draw calls are
--            no-ops (wrap them with gruesight.love.capture to read what a frame shows)
-- filesystem reads real files under `root`; writes live in Stub.saves (memory only)
-- keyboard   isDown(...) reads Stub.held[keyname]
-- timer      getTime() = tick / tick_rate, set with Stub.set_tick(n): an integer tick, never accumulated dt
-- audio      sources are no-op objects; every play() is appended to Stub.played as { path, tick }
-- math       love.math.random / newRandomGenerator are seeded and deterministic (seed with setRandomSeed)
-- image      love.image.newImageData(path) / love.graphics.newImage(path):getData() decode real PNG pixels
--            (gruesight.png); ImageData has getPixel/setPixel/mapPixel and lives on debug.getregistry()
-- mouse      love.mouse reads Stub.mouse = { x, y, down = { [button] = bool } }
-- types      obj:type() / obj:typeOf("Image") work for Image, Canvas, Quad, Font, SpriteBatch, Source, ImageData
-- Anything else falls back to a no-op (named once on stderr when GRUESIGHT_STUB_DEBUG is set); unknown
-- `new*` functions return a no-op object.
local Stub = { held = {}, saves = {}, played = {}, quit = false, tick = 0, tick_rate = 60, dt = 1 / 60,
  mouse = { x = 0, y = 0, down = {} } }

local function nop() end
local warned = {}

local function fallback(name)
  return function(_, key)
    local full = name .. "." .. tostring(key)
    if not warned[full] and os.getenv("GRUESIGHT_STUB_DEBUG") then
      warned[full] = true
      io.stderr:write("love stub: no-op ", full, "\n")
    end
    if tostring(key):match("^new%u") then
      return function() return setmetatable({}, { __index = fallback(tostring(key):sub(4)) }) end
    end
    return nop
  end
end
local function module(name, t) return setmetatable(t or {}, { __index = fallback(name) }) end
local object = module -- an object whose unknown methods are no-ops returning nothing

-- LÖVE's class tree, for obj:type() and obj:typeOf(name)
local PARENTS = { Image = { "Texture", "Drawable", "Object" }, Canvas = { "Texture", "Drawable", "Object" },
  Quad = { "Object" }, Font = { "Object" }, SpriteBatch = { "Drawable", "Object" }, ParticleSystem = { "Drawable", "Object" },
  Source = { "Object" }, ImageData = { "Data", "Object" }, SoundData = { "Data", "Object" }, RandomGenerator = { "Object" },
  Shader = { "Object" }, Text = { "Drawable", "Object" }, Mesh = { "Drawable", "Object" } }
local function typed(kind, obj)
  local is = { [kind] = true }
  for _, p in ipairs(PARENTS[kind] or { "Object" }) do is[p] = true end
  obj.type = function() return kind end
  obj.typeOf = function(_, name) return is[name] == true end
  return obj
end
Stub.typed = typed

---------------------------------------------------------------------------------------------------
local function read_file(path)
  local f = io.open(path, "rb")
  if not f then return nil end
  local data = f:read("*a")
  f:close()
  return data
end

-- Width, height of a PNG, read from the IHDR chunk. nil when the file is missing or not a PNG.
function Stub.png_size(path)
  local f = io.open(path, "rb")
  if not f then return nil end
  local head = f:read(24)
  f:close()
  if not head or #head < 24 or head:sub(1, 8) ~= "\137PNG\r\n\26\n" or head:sub(13, 16) ~= "IHDR" then return nil end
  local function u32(i)
    local a, b, c, d = head:byte(i, i + 3)
    return ((a * 256 + b) * 256 + c) * 256 + d
  end
  return u32(17), u32(21)
end

local function utf8_len(s) return select(2, s:gsub("[^\128-\191]", "")) end

local function new_font(size)
  size = size or 12
  local f = { size = size }
  function f:getHeight() return self.size end
  function f:getWidth(text)
    local widest = 0
    for line in (tostring(text or "") .. "\n"):gmatch("(.-)\n") do widest = math.max(widest, utf8_len(line)) end
    return widest * math.floor(self.size * 0.5 + 0.5)
  end
  function f:getWrap(text, limit)
    local lines, width = {}, 0
    for para in (tostring(text) .. "\n"):gmatch("(.-)\n") do
      local line = ""
      for word in para:gmatch("%S+") do
        local try = line == "" and word or (line .. " " .. word)
        if self:getWidth(try) > limit and line ~= "" then lines[#lines + 1] = line; line = word else line = try end
      end
      lines[#lines + 1] = line
    end
    for _, l in ipairs(lines) do width = math.max(width, self:getWidth(l)) end
    return width, lines
  end
  function f:getLineHeight() return 1 end
  function f:getBaseline() return self.size end
  function f:getAscent() return self.size * 0.8 end
  function f:getDescent() return -self.size * 0.2 end
  function f:setFilter() end
  return typed("Font", object("Font", f))
end

-- `disk` is the real file behind `path` (for getData); images made from an ImageData carry it in `_data`
local function new_image(w, h, path, kind, disk)
  return typed(kind or "Image", object(kind or "Image", { _w = w, _h = h, path = path, _disk = disk or false, _data = false,
    getWidth = function(self) return self._w end, getHeight = function(self) return self._h end,
    getDimensions = function(self) return self._w, self._h end,
    getData = function(self) -- the pixels behind the image: decoded on first use, then the same ImageData each time
      if not self._data then self._data = Stub.new_image_data(self._w, self._h, self._disk or nil) end
      return self._data
    end }))
end

-- ImageData: real pixels, decoded lazily from a PNG (so images a game only passes along cost nothing).
-- Components are 0..1 floats like LÖVE 11. The class is what debug.getregistry().ImageData holds, so games
-- that wrap its methods at load (Mari0 does, for 0-255 colours) wrap this one.
local ImageData = setmetatable({}, { __index = fallback("ImageData") })
ImageData.__index = ImageData
local new_data
function new_data(w, h, path, bytes)
  -- false, not nil: the class falls back to no-op methods, which would answer a missing field
  local d = setmetatable({ _w = w, _h = h, path = path or false, _bytes = bytes or false, px = false }, ImageData)
  return typed("ImageData", d)
end
local function pixels(self)
  if not self.px then
    local png = require("gruesight.png")
    local img
    if self._bytes then img = png.decode(self._bytes, { name = "ImageData" })
    elseif self.path then img = png.load(self.path) end
    if img then self._w, self._h, self.px = img.width, img.height, img.rgba end
    self.px = self.px or png.blank(self._w, self._h).rgba
  end
  return self.px
end
function ImageData:getWidth() return self._w end
function ImageData:getHeight() return self._h end
function ImageData:getDimensions() return self._w, self._h end
function ImageData:getPixel(x, y)
  local p, o = pixels(self), (y * self._w + x) * 4
  if x < 0 or y < 0 or x >= self._w or y >= self._h then error("Attempt to get out-of-range pixel!", 2) end
  return p[o] / 255, p[o + 1] / 255, p[o + 2] / 255, p[o + 3] / 255
end
function ImageData:setPixel(x, y, r, g, b, a)
  if type(r) == "table" then r, g, b, a = r[1], r[2], r[3], r[4] end
  if x < 0 or y < 0 or x >= self._w or y >= self._h then error("Attempt to set out-of-range pixel!", 2) end
  local p, o = pixels(self), (y * self._w + x) * 4
  local function byte(v) return math.max(0, math.min(255, math.floor(v * 255 + 0.5))) end
  p[o], p[o + 1], p[o + 2], p[o + 3] = byte(r or 0), byte(g or 0), byte(b or 0), byte(a or 1)
end
function ImageData:mapPixel(fn)
  for y = 0, self._h - 1 do
    for x = 0, self._w - 1 do
      local r, g, b, a = fn(x, y, self:getPixel(x, y))
      if r ~= nil then self:setPixel(x, y, r, g, b, a) end
    end
  end
end
function ImageData:getFFIPointer() return pixels(self) end
function ImageData:clone()
  local c = new_data(self._w, self._h, self.path, self._bytes)
  local src, dst = pixels(self), pixels(c)
  for i = 0, self._w * self._h * 4 - 1 do dst[i] = src[i] end
  return c
end
function ImageData:paste(src, dx, dy, sx, sy, sw, sh)
  sx, sy, sw, sh = sx or 0, sy or 0, sw or src._w, sh or src._h
  for y = 0, sh - 1 do
    for x = 0, sw - 1 do
      local tx, ty = dx + x, dy + y
      if tx >= 0 and ty >= 0 and tx < self._w and ty < self._h then self:setPixel(tx, ty, src:getPixel(sx + x, sy + y)) end
    end
  end
end
function ImageData:encode() end
Stub.ImageData = ImageData
Stub.new_image_data = new_data

---------------------------------------------------------------------------------------------------
-- Deterministic RNG (Park-Miller), the love.math.random surface.
local function new_rng(seed)
  local g = { state = 1 }
  function g:setSeed(s) s = math.floor(tonumber(s) or 1) % 2147483647; self.state = s == 0 and 1 or s end
  function g:getSeed() return self.state end
  function g:random(m, n)
    self.state = (self.state * 16807) % 2147483647
    local r = (self.state - 1) / 2147483646
    if m == nil then return r end
    if n == nil then m, n = 1, m end
    return m + math.floor(r * (n - m + 1))
  end
  g:setSeed(seed or 1)
  return g
end

Stub.new_rng = new_rng

-- the UTF-8 library of Lua 5.3, for games that `require "utf8"` under LuaJIT
Stub.utf8 = {
  charpattern = "[\0-\127\194-\244][\128-\191]*",
  len = function(s) return select(2, s:gsub("[^\128-\191]", "")) end,
  char = function(...)
    local out = {}
    for i = 1, select("#", ...) do
      local c = select(i, ...)
      if c < 0x80 then out[i] = string.char(c)
      elseif c < 0x800 then out[i] = string.char(0xC0 + math.floor(c / 64), 0x80 + c % 64)
      elseif c < 0x10000 then out[i] = string.char(0xE0 + math.floor(c / 4096), 0x80 + math.floor(c / 64) % 64, 0x80 + c % 64)
      else out[i] = string.char(0xF0 + math.floor(c / 262144), 0x80 + math.floor(c / 4096) % 64, 0x80 + math.floor(c / 64) % 64, 0x80 + c % 64) end
    end
    return table.concat(out)
  end,
  codepoint = function(s, i, j)
    i = i or 1
    j = j or i
    local out = {}
    local pos = i
    while pos <= j do
      local b = s:byte(pos)
      local n = b < 0x80 and 1 or b < 0xE0 and 2 or b < 0xF0 and 3 or 4
      local c = n == 1 and b or b % (2 ^ (7 - n))
      for k = 1, n - 1 do c = c * 64 + (s:byte(pos + k) % 64) end
      out[#out + 1] = c
      pos = pos + n
    end
    return unpack(out)
  end,
}

-- love.math.gammaToLinear / linearToGamma: a number, (r, g, b[, a]) or a table; alpha is left alone
local function gamma(r, g, b, a, f)
  if type(r) == "table" then
    local t = { f(r[1]), f(r[2]), f(r[3]) }
    t[4] = r[4]
    return t
  end
  if g == nil then return f(r) end
  return f(r), f(g), f(b), a
end

local function png_size_of(head)
  if #head < 24 or head:sub(1, 8) ~= "\137PNG\r\n\26\n" or head:sub(13, 16) ~= "IHDR" then return nil end
  local function u32(i)
    local a, b, c, d = head:byte(i, i + 3)
    return ((a * 256 + b) * 256 + c) * 256 + d
  end
  return u32(17), u32(21)
end
Stub.png_size_of = png_size_of

local function new_source(path)
  local src = { path = path, volume = 1, playing = false }
  function src:play() self.playing = true; Stub.played[#Stub.played + 1] = { path = self.path, tick = Stub.tick }; return true end
  function src:stop() self.playing = false end
  function src:pause() self.playing = false end
  function src:resume() self.playing = true end
  function src:isPlaying() return self.playing end
  function src:isStopped() return not self.playing end
  function src:setVolume(v) self.volume = v end
  function src:getVolume() return self.volume end
  function src:clone() return new_source(self.path) end
  return typed("Source", object("Source", src))
end

---------------------------------------------------------------------------------------------------
-- opts: root (directory love.filesystem reads from, default "."), width, height, tick_rate, identity
function Stub.install(opts)
  opts = opts or {}
  local root = opts.root and (opts.root:gsub("/$", "")) or nil
  local W, H = opts.width or 800, opts.height or 600
  Stub.tick_rate = opts.tick_rate or 60
  Stub.dt = 1 / Stub.tick_rate
  Stub.width, Stub.height = W, H

  local function real(path)
    if path:sub(1, 1) == "/" or not root then return path end
    return root .. "/" .. path
  end

  local font, color, background = new_font(12), { 1, 1, 1, 1 }, { 0, 0, 0, 1 }
  local function unpack_color(r, g, b, a)
    if type(r) == "table" then r, g, b, a = r[1], r[2], r[3], r[4] end
    return r or 1, g or 1, b or 1, a or 1
  end
  local graphics = module("love.graphics", {
    newImage = function(src)
      if type(src) == "table" and src._w then
        local img = new_image(src._w, src._h)
        if getmetatable(src) == ImageData then img._data = src end
        return img
      end
      local w, h = Stub.png_size(real(src))
      return new_image(w or 1, h or 1, src, nil, real(src))
    end,
    newQuad = function(x, y, w, h, sw, sh)
      if type(sw) == "table" then sw, sh = sw:getDimensions() end
      return typed("Quad", object("Quad", { getViewport = function() return x, y, w, h end,
        setViewport = function(_, a, b, c, d) x, y, w, h = a, b, c, d end,
        getTextureDimensions = function() return sw, sh end }))
    end,
    newFont = function(a, b) -- (size), (path, size) or the BMFont form (fnt, image): a size is optional
      return new_font(type(a) == "number" and a or type(b) == "number" and b or nil)
    end,
    newImageFont = function() return new_font(12) end,
    newCanvas = function(w, h) return new_image(w or W, h or H, nil, "Canvas") end,
    -- a batch remembers its sprites in `sprites` ({ quad?, x, y, r, sx, sy }), so gruesight.love.capture can see them
    newSpriteBatch = function(image)
      local b = { image = image, sprites = {}, color = { 1, 1, 1, 1 } }
      local function entry(a, ...) -- (quad, x, y, r, sx, sy, ...) or (x, y, r, sx, sy, ...)
        local quad = type(a) ~= "number" and a or nil
        local x, y, r, sx, sy
        if quad then x, y, r, sx, sy = ... else x, y, r, sx, sy = a, ... end
        return { quad = quad, x = x or 0, y = y or 0, r = r or 0, sx = sx or 1, sy = sy or sx or 1 }
      end
      function b:add(...) self.sprites[#self.sprites + 1] = entry(...); return #self.sprites end
      b.addLayer = b.add
      function b:set(id, ...) self.sprites[id] = entry(...) end
      function b:clear() self.sprites = {} end
      function b:getCount() return #self.sprites end
      function b:setTexture(i) self.image = i end
      function b:getTexture() return self.image end
      function b:setColor(r, g, bl, a) self.color = { unpack_color(r, g, bl, a) } end
      function b:getColor() return unpack(self.color) end
      return typed("SpriteBatch", object("SpriteBatch", b))
    end,
    newParticleSystem = function() return typed("ParticleSystem", object("ParticleSystem", { getCount = function() return 0 end })) end,
    getFont = function() return font end,
    setFont = function(f) font = f or font end,
    getWidth = function() return W end, getHeight = function() return H end,
    getDimensions = function() return W, H end,
    getColor = function() return color[1], color[2], color[3], color[4] end,
    setColor = function(r, g, b, a)
      if type(r) == "table" then r, g, b, a = r[1], r[2], r[3], r[4] end
      color = { r or 1, g or 1, b or 1, a or 1 }
    end,
    getBackgroundColor = function() return background[1], background[2], background[3], background[4] end,
    setBackgroundColor = function(r, g, b, a) background = { unpack_color(r, g, b, a) } end,
    getBlendMode = function() return "alpha", "alphamultiply" end,
    getCanvas = function() return nil end,
  })

  -- filesystem: real reads under root, memory writes
  local function is_dir(path)
    local f = io.open(real(path), "rb")
    if not f then return false end
    local ok, _, code = f:read(0)
    f:close()
    return ok == nil and code == 21 -- EISDIR
  end
  local function contents(path) return Stub.saves[path] or read_file(real(path)) end
  local filesystem = module("love.filesystem", {
    getInfo = function(path)
      if Stub.saves[path] then return { type = "file", size = #Stub.saves[path] } end
      if is_dir(path) then return { type = "directory" } end
      local data = read_file(real(path))
      return data and { type = "file", size = #data } or nil
    end,
    read = function(path)
      local data = contents(path)
      if not data then return nil, "Could not open file " .. path end
      return data, #data
    end,
    write = function(path, data) Stub.saves[path] = tostring(data); return true end,
    append = function(path, data) Stub.saves[path] = (Stub.saves[path] or contents(path) or "") .. tostring(data); return true end,
    remove = function(path) Stub.saves[path] = nil; return true end,
    load = function(path)
      local data = contents(path)
      if not data then error("Could not open file " .. path) end
      return assert(loadstring(data, "@" .. path))
    end,
    lines = function(path) return (contents(path) or ""):gmatch("[^\n]+") end,
    getDirectoryItems = function(dir)
      local items, seen = {}, {}
      local p = io.popen("ls -1 '" .. real(dir):gsub("'", "'\\''") .. "' 2>/dev/null") -- listing order is sorted below
      if p then
        for line in p:lines() do items[#items + 1] = line; seen[line] = true end
        p:close()
      end
      local prefix = dir == "" and "" or (dir:gsub("/$", "") .. "/")
      for path in pairs(Stub.saves) do
        local name = path:match("^" .. prefix:gsub("%p", "%%%0") .. "([^/]+)")
        if name and not seen[name] then items[#items + 1] = name; seen[name] = true end
      end
      table.sort(items)
      return items
    end,
    createDirectory = function() return true end,
    getSaveDirectory = function() return "/nonexistent-gruesight-save" end,
    getIdentity = function() return opts.identity or "game" end,
    isFused = function() return false end,
  })

  love = module("love", {
    _os = "OS X", _version = "11.5", _version_major = 11, _version_minor = 5, _version_revision = 0,
    getVersion = function() return 11, 5, 0, "Mysterious Mysteries" end,
    graphics = graphics,
    filesystem = filesystem,
    audio = module("love.audio", { newSource = new_source, getVolume = function() return 1 end,
      play = function(src) if src and src.play then src:play() end end }),
    sound = module("love.sound", { newSoundData = function() return object("SoundData", {}) end }),
    image = module("love.image", { newImageData = function(w, h)
      if type(w) == "string" then
        if w:sub(1, 8) == "\137PNG\r\n\26\n" then -- the bytes of a PNG (FileData / love.filesystem.read)
          local sw, sh = Stub.png_size_of(w)
          return new_data(sw or 1, sh or 1, nil, w)
        end
        local pw, ph = Stub.png_size(real(w))
        return new_data(pw or 1, ph or 1, real(w))
      end
      if type(w) == "table" and w.getWidth then return w:clone() end
      return new_data(w or 1, h or 1)
    end }),
    timer = module("love.timer", {
      getTime = function() return Stub.tick / Stub.tick_rate end,
      getDelta = function() return Stub.dt end, getAverageDelta = function() return Stub.dt end,
      getFPS = function() return Stub.tick_rate end, step = function() return Stub.dt end, sleep = nop }),
    keyboard = module("love.keyboard", {
      isDown = function(...)
        for i = 1, select("#", ...) do
          local k = select(i, ...)
          if type(k) == "table" then
            for _, kk in ipairs(k) do if Stub.held[kk] then return true end end
          elseif Stub.held[k] then return true end
        end
        return false
      end,
      isScancodeDown = function(...) return love.keyboard.isDown(...) end,
      setKeyRepeat = nop, hasKeyRepeat = function() return false end }),
    mouse = module("love.mouse", { getPosition = function() return Stub.mouse.x, Stub.mouse.y end,
      getX = function() return Stub.mouse.x end, getY = function() return Stub.mouse.y end,
      isDown = function(...)
        for i = 1, select("#", ...) do if Stub.mouse.down[(select(i, ...))] then return true end end
        return false
      end, isVisible = function() return false end }),
    window = module("love.window", { getMode = function() return W, H, { fullscreen = false } end,
      setMode = function() return true end, isOpen = function() return false end,
      getFullscreen = function() return false end, getDPIScale = function() return 1 end }),
    joystick = module("love.joystick", { getJoysticks = function() return {} end, getJoystickCount = function() return 0 end }),
    event = module("love.event", { push = function(e) if e == "quit" then Stub.quit = true end end,
      quit = function() Stub.quit = true end }),
    system = module("love.system", { getOS = function() return "OS X" end }),
    math = module("love.math", (function()
      local rng = new_rng(1)
      return { random = function(...) return rng:random(...) end, setRandomSeed = function(s) rng:setSeed(s) end,
        getRandomSeed = function() return rng:getSeed() end,
        newRandomGenerator = function(s) return typed("RandomGenerator", object("RandomGenerator", new_rng(s))) end,
        colorFromBytes = function(r, g, b, a)
          if type(r) == "table" then r, g, b, a = r[1], r[2], r[3], r[4] end
          return r / 255, g / 255, b / 255, (a or 255) / 255
        end,
        colorToBytes = function(r, g, b, a)
          if type(r) == "table" then r, g, b, a = r[1], r[2], r[3], r[4] end
          local function byte(v) return math.floor((v or 0) * 255 + 0.5) end
          return byte(r), byte(g), byte(b), a and byte(a) or 255
        end,
        gammaToLinear = function(r, g, b, a) return gamma(r, g, b, a, function(c) return c <= 0.04045 and c / 12.92 or ((c + 0.055) / 1.055) ^ 2.4 end) end,
        linearToGamma = function(r, g, b, a) return gamma(r, g, b, a, function(c) return c <= 0.0031308 and c * 12.92 or 1.055 * c ^ (1 / 2.4) - 0.055 end) end }
    end)()),
    handlers = {},
  })

  -- classes games wrap at load (`debug.getregistry().SpriteBatch`, ...): keep any the host already put there
  local reg = debug.getregistry()
  reg.ImageData = reg.ImageData or ImageData
  reg.Text = reg.Text or {}
  reg.SpriteBatch = reg.SpriteBatch or {}
  for _, cls in ipairs({ reg.Text, reg.SpriteBatch }) do
    for _, m in ipairs({ "set", "setf", "add", "addf", "setColor", "getColor" }) do cls[m] = cls[m] or nop end
  end

  -- modules LÖVE ships that a plain luajit lacks
  local preload = package.preload
  preload["love.system"] = preload["love.system"] or function() return love.system end
  preload["socket"] = preload["socket"] or function() return { gettime = function() return Stub.tick / Stub.tick_rate end } end
  preload["socket.http"] = preload["socket.http"] or function() return {} end
  if not pcall(require, "utf8") then preload["utf8"] = function() return Stub.utf8 end end
  return Stub
end

-- Put the sim clock at an integer tick (love.timer.getTime() becomes tick / tick_rate).
function Stub.set_tick(n) Stub.tick = n end

return Stub
