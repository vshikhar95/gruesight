-- Everything Mari0 needs from `love` that gruesight.love.stub does not provide (see GRUESIGHT_NOTES.md).
local ffi = require("ffi")
local Stub = require("gruesight.love.stub")

local M = {}

ffi.cdef [[int uncompress(uint8_t *dest, unsigned long *destLen, const uint8_t *src, unsigned long srcLen);]]
local zlib = ffi.load("z")

---------------------------------------------------------------------------------------------------
-- PNG -> RGBA bytes (8-bit, non-interlaced; colour types 0, 2, 3, 4, 6). Mari0 stores tile properties
-- (collision, breakable, coinblock...) as pixel alpha in its tileset PNGs, so the stub's pixel-less ImageData
-- is not enough.
local function be32(s, i) local a, b, c, d = s:byte(i, i + 3); return ((a * 256 + b) * 256 + c) * 256 + d end

local function decode_png(path)
  local f = io.open(path, "rb")
  if not f then return nil end
  local data = f:read("*a")
  f:close()
  local pos, idat, plte, trns, w, h, depth, ctype = 9, {}, nil, nil
  while pos < #data do
    local len, kind = be32(data, pos), data:sub(pos + 4, pos + 7)
    local body = data:sub(pos + 8, pos + 7 + len)
    if kind == "IHDR" then w, h, depth, ctype = be32(body, 1), be32(body, 5), body:byte(9), body:byte(10)
    elseif kind == "PLTE" then plte = body
    elseif kind == "tRNS" then trns = body
    elseif kind == "IDAT" then idat[#idat + 1] = body end
    pos = pos + 12 + len
  end
  assert(depth == 8, "png depth " .. tostring(depth) .. ": " .. path)
  local chans = ({ [0] = 1, [2] = 3, [3] = 1, [4] = 2, [6] = 4 })[ctype]
  local z, stride = table.concat(idat), w * chans
  local raw_len = ffi.new("unsigned long[1]", (stride + 1) * h)
  local raw = ffi.new("uint8_t[?]", raw_len[0])
  assert(zlib.uncompress(raw, raw_len, z, #z) == 0, "inflate failed: " .. path)
  local out = ffi.new("uint8_t[?]", w * h * 4)
  local prev, cur = ffi.new("uint8_t[?]", stride), ffi.new("uint8_t[?]", stride)
  for y = 0, h - 1 do
    local ft, base = raw[y * (stride + 1)], y * (stride + 1) + 1
    for i = 0, stride - 1 do
      local x, a, b, c = raw[base + i], i >= chans and cur[i - chans] or 0, prev[i], i >= chans and prev[i - chans] or 0
      if ft == 1 then x = x + a elseif ft == 2 then x = x + b elseif ft == 3 then x = x + math.floor((a + b) / 2)
      elseif ft == 4 then
        local p = a + b - c
        local pa, pb, pc = math.abs(p - a), math.abs(p - b), math.abs(p - c)
        x = x + ((pa <= pb and pa <= pc) and a or (pb <= pc and b or c))
      end
      cur[i] = x % 256
    end
    for px = 0, w - 1 do
      local o, r, g, b, al = (y * w + px) * 4
      if ctype == 6 then r, g, b, al = cur[px * 4], cur[px * 4 + 1], cur[px * 4 + 2], cur[px * 4 + 3]
      elseif ctype == 2 then r, g, b, al = cur[px * 3], cur[px * 3 + 1], cur[px * 3 + 2], 255
      elseif ctype == 0 then r = cur[px]; g, b, al = r, r, 255
      elseif ctype == 4 then r = cur[px * 2]; g, b, al = r, r, cur[px * 2 + 1]
      else
        local idx = cur[px]
        r, g, b = plte:byte(idx * 3 + 1, idx * 3 + 3)
        al = trns and trns:byte(idx + 1) or 255
      end
      out[o], out[o + 1], out[o + 2], out[o + 3] = r, g, b, al
    end
    prev, cur = cur, prev
  end
  return w, h, out
end

-- love.image.ImageData on the registry (main.lua wraps its getPixel/setPixel/mapPixel for 0-255 colours).
-- Pixels decode lazily, so images the game only passes along cost nothing.
local ImageData = { __name = "ImageData" }
ImageData.__index = ImageData
local function new_data(w, h, path)
  return setmetatable({ _w = w, _h = h, path = path }, ImageData)
end
local function px(self)
  if not self.px then
    if self.path then
      local w, h, out = decode_png(self.path)
      if w then self._w, self._h, self.px = w, h, out end
    end
    self.px = self.px or ffi.new("uint8_t[?]", self._w * self._h * 4)
  end
  return self.px
end
function ImageData:getWidth() return self._w end
function ImageData:getHeight() return self._h end
function ImageData:getDimensions() return self._w, self._h end
function ImageData:typeOf(t) return t == "ImageData" or t == "Object" end
function ImageData:getPixel(x, y)
  local p, o = px(self), (y * self._w + x) * 4
  return p[o] / 255, p[o + 1] / 255, p[o + 2] / 255, p[o + 3] / 255
end
function ImageData:setPixel(x, y, r, g, b, a)
  local p, o = px(self), (y * self._w + x) * 4
  p[o], p[o + 1], p[o + 2], p[o + 3] = r * 255 + 0.5, g * 255 + 0.5, b * 255 + 0.5, (a or 1) * 255 + 0.5
end
function ImageData:mapPixel(fn)
  for y = 0, self._h - 1 do
    for x = 0, self._w - 1 do
      local r, g, b, a = fn(x, y, self:getPixel(x, y))
      if r then self:setPixel(x, y, r, g, b, a) end
    end
  end
end
function ImageData:getFFIPointer() return px(self) end
function ImageData:clone()
  local c = new_data(self._w, self._h, self.path)
  if self.px then c.px = ffi.new("uint8_t[?]", self._w * self._h * 4); ffi.copy(c.px, self.px, self._w * self._h * 4) end
  return c
end
function ImageData:encode() end
function ImageData:paste() end

---------------------------------------------------------------------------------------------------
-- Call after Stub.install and before dofile("main.lua").
function M.install()
  M.patch_requires()
  local reg = debug.getregistry()
  reg.ImageData, reg.Text, reg.SpriteBatch = ImageData, reg.Text or {}, reg.SpriteBatch or {}
  love._version_major = 11

  love.image.newImageData = function(a, b)
    if type(a) == "number" then return new_data(a, b) end
    if type(a) == "string" then return new_data(1, 1, a) end
    return new_data(1, 1) -- FileData / byte data (online images): blank
  end
  local newImage = love.graphics.newImage
  love.graphics.newImage = function(src, ...)
    if getmetatable(src) == ImageData then
      local img = newImage({ _w = src._w, _h = src._h })
      img.path = src.path
      return img
    end
    return newImage(src, ...)
  end
  -- the stub's newFont(path, imagepath) (BMFont signature) reads the 2nd argument as a size
  local newFont = love.graphics.newFont
  love.graphics.newFont = function(a) return newFont(type(a) == "number" and a or 8) end
  -- drawables other than images (sprite batches, text, meshes) answer getDimensions with nothing, which Capture.draw trips on
  for _, name in ipairs({ "newSpriteBatch", "newParticleSystem", "newText", "newMesh" }) do
    local orig = love.graphics[name]
    love.graphics[name] = function(...)
      local obj = orig(...)
      obj.getDimensions = function() return 0, 0 end
      return obj
    end
  end
  -- main.lua captures love.mouse.getX/getY/isDown at load, so the fake mouse must exist before dofile
  M.mouse = { x = 0, y = 0, down = {} }
  love.mouse.getX = function() return M.mouse.x end
  love.mouse.getY = function() return M.mouse.y end
  love.mouse.getPosition = function() return M.mouse.x, M.mouse.y end
  love.mouse.isDown = function(b) return M.mouse.down[b] or false end
  love.math.colorFromBytes = function(r, g, b, a) return r / 255, g / 255, b / 255, (a or 255) / 255 end
  love.math.colorToBytes = function(r, g, b, a)
    local function byte(v) return math.floor((v or 0) * 255 + 0.5) end
    return byte(r), byte(g), byte(b), a and byte(a) or 255
  end
  -- main.lua does `require "love.system"`, `require "utf8"` (LuaJIT has no utf8) and `require "socket"` at load
  package.preload["love.system"] = function() return love.system end
  package.preload["socket"] = function() return { gettime = function() return Stub.tick / Stub.tick_rate end } end
  package.preload["socket.http"] = function() return {} end
  package.preload["utf8"] = function()
    return { len = function(s) return select(2, s:gsub("[^\128-\191]", "")) end, char = function(...) return string.char(...) end }
  end
end

---------------------------------------------------------------------------------------------------
-- Source patches applied as the game's files are `require`d (nothing on disk changes). Stub images and quads
-- are Lua tables where LÖVE's are userdata, so `type(x) == "table"` ("a list of quads/images") misfires.
local PATCHES = {
  game = { { 'type%(v%.graphic%) == "table"', '(type(v.graphic) == "table" and not v.graphic.typeOf)' } },
  enemy = { { 'type%(self%.quadgroup%) == "table"', '(type(self.quadgroup) == "table" and not self.quadgroup.getViewport)' } },
}
function M.patch_requires()
  table.insert(package.loaders, 2, function(name)
    local patches = PATCHES[name]
    if not patches then return nil end
    local path = package.searchpath(name, package.path)
    local f = io.open(path, "rb")
    local src = f:read("*a")
    f:close()
    for _, p in ipairs(patches) do
      local n
      src, n = src:gsub(p[1], (p[2]:gsub("%%", "%%%%")))
      assert(n > 0, "patch did not apply to " .. name .. ": " .. p[1])
    end
    return assert(loadstring(src, "@" .. path))
  end)
end

return M
