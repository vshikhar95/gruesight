-- SPDX-License-Identifier: Apache-2.0
-- PNG decoder: pure Lua, with a LuaJIT ffi + libz fast path for the inflate step when libz can be loaded.
--
--   local png = require("playtrace.png")
--   local img = png.load("graphics/tiles.png")       -- or png.decode(bytes); nil, err when the file is missing
--   img.width, img.height
--   local r, g, b, a = img:getPixel(x, y)            -- 0-based, components in 0..1
--   local r, g, b, a = img:getBytes(x, y)            -- 0..255 integers
--   img.rgba                                          -- 0-based buffer of width*height*4 bytes (ffi array or table)
--
-- Supports non-interlaced images, bit depth 8, colour types 0 (grey), 2 (RGB), 3 (palette, with tRNS alpha),
-- 4 (grey + alpha) and 6 (RGBA); filters 0-4. Anything else raises an error that names the file (depth 16 and
-- Adam7 are not supported). Chunk CRCs and the zlib Adler-32 are not verified. `opts.pure = true` forces the
-- pure Lua inflate (tests compare both paths). The libz binding is declared lazily on the first decode, and a
-- failed declaration (another module already declared `uncompress`) is tolerated.
local png = {}

local ffi_ok, ffi = pcall(require, "ffi")
if not ffi_ok then ffi = nil end

local zlib -- false once known to be unavailable
local function libz()
  if zlib == nil then
    zlib = false
    if ffi then
      pcall(ffi.cdef, "int uncompress(uint8_t *dest, unsigned long *destLen, const uint8_t *src, unsigned long srcLen);")
      for _, name in ipairs({ "z", "libz.so.1", "libz.dylib" }) do
        local ok, lib = pcall(ffi.load, name)
        if ok and pcall(function() return lib.uncompress end) then zlib = lib; break end
      end
    end
  end
  return zlib
end

local function be32(s, i)
  local a, b, c, d = s:byte(i, i + 3)
  return ((a * 256 + b) * 256 + c) * 256 + d
end

-- a zeroed 0-based byte buffer
local function buffer(n)
  if ffi then return ffi.new("uint8_t[?]", n) end
  local t = {}
  for i = 0, n - 1 do t[i] = 0 end
  return t
end

---------------------------------------------------------------------------------------------------
-- Pure Lua inflate (RFC 1951), canonical-Huffman decoding one bit at a time. `src` is the zlib stream.
-- Returns a 0-based table of bytes and its length.
local LBASE = { 3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258 }
local LEXT = { 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0 }
local DBASE = { 1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145,
  8193, 12289, 16385, 24577 }
local DEXT = { 0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13 }
local CLORDER = { 16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15 }

local function huffman(lengths, n) -- lengths: 0-based array of n code lengths
  local count, symbol, offs = {}, {}, {}
  for i = 0, 15 do count[i] = 0 end
  for i = 0, n - 1 do count[lengths[i]] = count[lengths[i]] + 1 end
  offs[1] = 0
  for i = 1, 14 do offs[i + 1] = offs[i] + count[i] end
  for i = 0, n - 1 do
    local l = lengths[i]
    if l ~= 0 then symbol[offs[l]] = i; offs[l] = offs[l] + 1 end
  end
  return { count = count, symbol = symbol }
end

local fixed_lit, fixed_dist
local function fixed_tables()
  if not fixed_lit then
    local l = {}
    for i = 0, 143 do l[i] = 8 end
    for i = 144, 255 do l[i] = 9 end
    for i = 256, 279 do l[i] = 7 end
    for i = 280, 287 do l[i] = 8 end
    fixed_lit = huffman(l, 288)
    local d = {}
    for i = 0, 29 do d[i] = 5 end
    fixed_dist = huffman(d, 30)
  end
  return fixed_lit, fixed_dist
end

local function inflate_pure(src, start)
  local pos, bitbuf, bitcnt = start, 0, 0 -- pos: next byte (1-based)
  local out, n = {}, 0
  local byte = string.byte
  local function bits(need)
    local val = bitbuf
    while bitcnt < need do
      local b = byte(src, pos)
      if not b then error("inflate: truncated stream", 0) end
      pos = pos + 1
      val = val + b * 2 ^ bitcnt
      bitcnt = bitcnt + 8
    end
    bitbuf = math.floor(val / 2 ^ need)
    bitcnt = bitcnt - need
    return val % 2 ^ need
  end
  local function decode(h)
    local code, first, index = 0, 0, 0
    for len = 1, 15 do
      code = code + bits(1)
      local c = h.count[len]
      if code - c < first then return h.symbol[index + (code - first)] end
      index, first = index + c, (first + c) * 2
      code = code * 2
    end
    error("inflate: bad huffman code", 0)
  end
  local function codes(lit, dist)
    while true do
      local sym = decode(lit)
      if sym < 256 then
        out[n] = sym; n = n + 1
      elseif sym == 256 then
        return
      else
        sym = sym - 257
        if sym >= 29 then error("inflate: bad length symbol", 0) end
        local len = LBASE[sym + 1] + bits(LEXT[sym + 1])
        local ds = decode(dist)
        local d = DBASE[ds + 1] + bits(DEXT[ds + 1])
        if d > n then error("inflate: distance too far back", 0) end
        for _ = 1, len do out[n] = out[n - d]; n = n + 1 end
      end
    end
  end
  repeat
    local final, kind = bits(1), bits(2)
    if kind == 0 then
      bitbuf, bitcnt = 0, 0 -- stored blocks start on a byte boundary
      local len = byte(src, pos) + byte(src, pos + 1) * 256
      pos = pos + 4
      for i = 0, len - 1 do out[n + i] = byte(src, pos + i) or error("inflate: truncated stored block", 0) end
      n, pos = n + len, pos + len
    elseif kind == 1 then
      codes(fixed_tables())
    elseif kind == 2 then
      local nlen, ndist, ncode = bits(5) + 257, bits(5) + 1, bits(4) + 4
      local lengths = {}
      for i = 0, 18 do lengths[i] = 0 end
      for i = 1, ncode do lengths[CLORDER[i]] = bits(3) end
      local lencode = huffman(lengths, 19)
      local ll, idx = {}, 0
      while idx < nlen + ndist do
        local sym = decode(lencode)
        if sym < 16 then
          ll[idx] = sym; idx = idx + 1
        else
          local prev, rep = 0, 0
          if sym == 16 then
            if idx == 0 then error("inflate: repeat with no previous length", 0) end
            prev, rep = ll[idx - 1], 3 + bits(2)
          elseif sym == 17 then rep = 3 + bits(3)
          else rep = 11 + bits(7) end
          for _ = 1, rep do ll[idx] = prev; idx = idx + 1 end
        end
      end
      local lit, dl = {}, {}
      for i = 0, nlen - 1 do lit[i] = ll[i] end
      for i = 0, ndist - 1 do dl[i] = ll[nlen + i] end
      codes(huffman(lit, nlen), huffman(dl, ndist))
    else
      error("inflate: bad block type", 0)
    end
  until final == 1
  return out, n
end

---------------------------------------------------------------------------------------------------
local CHANS = { [0] = 1, [2] = 3, [3] = 1, [4] = 2, [6] = 4 }

local function paeth(a, b, c)
  local p = a + b - c
  local pa, pb, pc = math.abs(p - a), math.abs(p - b), math.abs(p - c)
  if pa <= pb and pa <= pc then return a elseif pb <= pc then return b else return c end
end

local Image = {}
Image.__index = Image
function Image:getBytes(x, y)
  local p, o = self.rgba, (y * self.width + x) * 4
  return p[o], p[o + 1], p[o + 2], p[o + 3]
end
function Image:getPixel(x, y)
  local r, g, b, a = self:getBytes(x, y)
  return r / 255, g / 255, b / 255, a / 255
end

-- Decode PNG file contents. Returns the image, or raises an error (prefixed with opts.name when given).
function png.decode(data, opts)
  opts = opts or {}
  local name = opts.name and (opts.name .. ": ") or ""
  local function fail(msg) error("png: " .. name .. msg, 0) end
  if data:sub(1, 8) ~= "\137PNG\r\n\26\n" then fail("not a PNG") end
  local pos, idat, plte, trns, w, h, depth, ctype, interlace = 9, {}, nil, nil
  while pos + 7 <= #data do
    local len, kind = be32(data, pos), data:sub(pos + 4, pos + 7)
    local body = data:sub(pos + 8, pos + 7 + len)
    if kind == "IHDR" then
      w, h, depth, ctype, interlace = be32(body, 1), be32(body, 5), body:byte(9), body:byte(10), body:byte(13)
    elseif kind == "PLTE" then plte = body
    elseif kind == "tRNS" then trns = body
    elseif kind == "IDAT" then idat[#idat + 1] = body
    elseif kind == "IEND" then break end
    pos = pos + 12 + len
  end
  if not w then fail("missing IHDR") end
  if depth ~= 8 then fail("bit depth " .. tostring(depth) .. " is not supported (only 8)") end
  if interlace ~= 0 then fail("interlaced images are not supported") end
  local chans = CHANS[ctype]
  if not chans then fail("colour type " .. tostring(ctype)) end
  if ctype == 3 and not plte then fail("palette image without PLTE") end
  if #idat == 0 then fail("no IDAT") end

  local z, stride = table.concat(idat), w * chans
  local want = (stride + 1) * h
  local raw
  local lib = (not opts.pure) and libz()
  if lib then
    local len = ffi.new("unsigned long[1]", want)
    raw = ffi.new("uint8_t[?]", want)
    if lib.uncompress(raw, len, z, #z) ~= 0 then fail("inflate failed") end
    if len[0] < want then fail("image data is short (" .. tonumber(len[0]) .. " of " .. want .. " bytes)") end
  else
    local ok, out, n = pcall(inflate_pure, z, 3) -- skip the 2-byte zlib header
    if not ok then fail(out) end
    if n < want then fail("image data is short (" .. n .. " of " .. want .. " bytes)") end
    raw = out
  end

  local rgba = buffer(w * h * 4)
  local prev, cur = {}, {}
  for i = 0, stride - 1 do prev[i] = 0 end
  for y = 0, h - 1 do
    local base = y * (stride + 1)
    local ft = raw[base]
    base = base + 1
    if ft > 4 then fail("bad filter type " .. ft .. " on row " .. y) end
    for i = 0, stride - 1 do
      local x = raw[base + i]
      if ft ~= 0 then
        local a = i >= chans and cur[i - chans] or 0
        local b = prev[i]
        if ft == 1 then x = x + a
        elseif ft == 2 then x = x + b
        elseif ft == 3 then x = x + math.floor((a + b) / 2)
        else x = x + paeth(a, b, i >= chans and prev[i - chans] or 0) end
        x = x % 256
      end
      cur[i] = x
    end
    local o = y * w * 4
    for px = 0, w - 1 do
      local r, g, b, al
      if ctype == 6 then r, g, b, al = cur[px * 4], cur[px * 4 + 1], cur[px * 4 + 2], cur[px * 4 + 3]
      elseif ctype == 2 then r, g, b, al = cur[px * 3], cur[px * 3 + 1], cur[px * 3 + 2], 255
      elseif ctype == 0 then r = cur[px]; g, b, al = r, r, 255
      elseif ctype == 4 then r = cur[px * 2]; g, b, al = r, r, cur[px * 2 + 1]
      else
        local idx = cur[px]
        r, g, b = plte:byte(idx * 3 + 1, idx * 3 + 3)
        if not r then fail("palette index " .. idx .. " out of range") end
        al = trns and trns:byte(idx + 1) or 255
      end
      rgba[o], rgba[o + 1], rgba[o + 2], rgba[o + 3] = r, g, b, al
      o = o + 4
    end
    prev, cur = cur, prev
  end
  return setmetatable({ width = w, height = h, rgba = rgba, colortype = ctype }, Image)
end

-- Read and decode a file. Returns nil, message when the file cannot be opened; decode errors propagate.
function png.load(path, opts)
  local f, err = io.open(path, "rb")
  if not f then return nil, err end
  local data = f:read("*a")
  f:close()
  opts = opts or {}
  opts.name = opts.name or path
  return png.decode(data, opts)
end

-- A zeroed RGBA image of the given size (the buffer love.image.newImageData(w, h) wraps).
function png.blank(w, h)
  return setmetatable({ width = w, height = h, rgba = buffer(w * h * 4) }, Image)
end

png.buffer = buffer
return png
