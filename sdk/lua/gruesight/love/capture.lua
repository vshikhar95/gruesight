-- SPDX-License-Identifier: Apache-2.0
-- Screen-text capture: run a love.draw and record what it would put on screen, in screen pixels.
--
--   local Capture = require("gruesight.love.capture")
--   local frame = Capture.draw()            -- calls love.draw(); or Capture.draw(function() ... end)
--   for _, t in ipairs(frame.texts) do print(t.text, t.x, t.y, t.limit, t.align) end
--
-- frame = { items, texts, draws, rects } in paint order (texts/draws/rects are views of items):
--   text  { kind="text", text, x, y, limit?, align?, w, h, size, color }   print / printf
--   draw  { kind="draw", image?, drawable, quad?, batch?, x, y, w, h }     love.graphics.draw (image = file path;
--         drawable is the object drawn, quad the Quad object when one was passed; a SpriteBatch made by the stub
--         becomes one draw per sprite, with batch = true and drawable = the batch's image)
--   rect  { kind="rect", mode, x, y, w, h, color }                         love.graphics.rectangle (bounding box)
-- Positions are transformed by push/pop/translate/scale/rotate/shear/origin, so they are screen pixels.
-- Capture.words(frame, glyphs) rebuilds words from bitmap-font text drawn quad by quad.
-- Capture.draw(fn, { freeze_rng = true }) swaps math.random / love.math.random for constants during the call, for
-- games whose draw consumes random numbers (which would shift the simulation).
-- Works with the stub or the real love.graphics. A game that cached `local print = love.graphics.print`
-- before the capture started is invisible to it.
local Capture = {}

local WRAPPED = { "print", "printf", "draw", "rectangle", "push", "pop", "translate", "scale", "rotate", "shear", "origin" }

-- 2x3 affine matrices { a, b, c, d, tx, ty }: x' = a*x + c*y + tx, y' = b*x + d*y + ty
local function identity() return { 1, 0, 0, 1, 0, 0 } end
local function multiply(m, n) -- m * n (n is applied first)
  return { m[1] * n[1] + m[3] * n[2], m[2] * n[1] + m[4] * n[2], m[1] * n[3] + m[3] * n[4], m[2] * n[3] + m[4] * n[4],
    m[1] * n[5] + m[3] * n[6] + m[5], m[2] * n[5] + m[4] * n[6] + m[6] }
end
local function apply(m, x, y) return m[1] * x + m[3] * y + m[5], m[2] * x + m[4] * y + m[6] end
local function copy(m) return { m[1], m[2], m[3], m[4], m[5], m[6] } end

-- axis-aligned bounding box of the rectangle (x, y, w, h) under m
local function bbox(m, x, y, w, h)
  local xs, ys = {}, {}
  for i, c in ipairs({ { x, y }, { x + w, y }, { x, y + h }, { x + w, y + h } }) do xs[i], ys[i] = apply(m, c[1], c[2]) end
  local x0, y0 = math.min(unpack(xs)), math.min(unpack(ys))
  return x0, y0, math.max(unpack(xs)) - x0, math.max(unpack(ys)) - y0
end

local function plain_text(t) -- print accepts a string or { color, string, color, string, ... }
  if type(t) ~= "table" then return tostring(t) end
  local parts = {}
  for _, v in ipairs(t) do if type(v) == "string" then parts[#parts + 1] = v end end
  return table.concat(parts)
end

local function num(v, default) return tonumber(v) or default end

-- fn defaults to love.draw. Returns the captured frame; errors from fn propagate after restoring love.graphics.
function Capture.draw(fn, opts)
  fn = fn or love.draw
  opts = opts or {}
  local g = love.graphics
  local orig = {}
  for _, name in ipairs(WRAPPED) do orig[name] = g[name] end

  local frame = { items = {}, texts = {}, draws = {}, rects = {} }
  local m, stack = identity(), {}
  local function add(item, view)
    frame.items[#frame.items + 1] = item
    view[#view + 1] = item
  end
  local function color()
    if not orig.print or not g.getColor then return nil end
    local ok, r, gr, b, a = pcall(g.getColor)
    return ok and r and { r, gr, b, a } or nil
  end
  local function font()
    local ok, f = pcall(g.getFont)
    return ok and f or nil
  end
  local function record_text(text, x, y, limit, align, sx, sy)
    local f, s = font(), plain_text(text)
    local size = f and f.getHeight and f:getHeight() or 12
    local w = f and f.getWidth and f:getWidth(s) or #s * size * 0.5
    local px, py = apply(m, num(x, 0), num(y, 0))
    local item = { kind = "text", text = s, x = px, y = py, size = size, color = color(),
      w = w * num(sx, 1) * m[1], h = size * num(sy or sx, 1) * m[4] }
    if limit then item.limit, item.align = limit * m[1], align or "left" end
    add(item, frame.texts)
  end

  g.print = function(text, x, y, r, sx, sy, ...)
    record_text(text, x, y, nil, nil, sx, sy)
    return orig.print(text, x, y, r, sx, sy, ...)
  end
  g.printf = function(text, x, y, limit, align, r, sx, sy, ...)
    record_text(text, x, y, num(limit, 0), align, sx, sy)
    return orig.printf(text, x, y, limit, align, r, sx, sy, ...)
  end
  g.draw = function(drawable, a, b, c, d, e, f2, g2, h2, ...)
    local quad = a ~= nil and type(a) ~= "number"
    local x, y, r, sx, sy
    if quad then x, y, r, sx, sy = b, c, d, e, f2 else x, y, r, sx, sy = a, b, c, d, e end
    local iw, ih = 0, 0
    if quad and a.getViewport then
      local _, _, w, h = a:getViewport()
      iw, ih = w, h
    elseif type(drawable) == "table" and drawable.getDimensions then
      iw, ih = drawable:getDimensions() -- batches, particle systems and text objects answer nothing: 0 x 0
    end
    iw, ih = num(iw, 0), num(ih, 0)
    sx = num(sx, 1)
    if type(drawable) == "table" and type(drawable.sprites) == "table" then
      -- a stub SpriteBatch: one draw per sprite added to it, positioned by the batch's own offset
      local img = drawable.image
      for _, spr in ipairs(drawable.sprites) do
        local sw, sh = 0, 0
        if spr.quad and spr.quad.getViewport then
          local _, _, w, h = spr.quad:getViewport()
          sw, sh = w, h
        elseif type(img) == "table" and img.getDimensions then
          sw, sh = num((img:getDimensions()), 0), num(select(2, img:getDimensions()), 0)
        end
        local bx, by, bw, bh = bbox(m, num(x, 0) + spr.x * sx, num(y, 0) + spr.y * num(sy, sx), sw * spr.sx * sx, sh * spr.sy * num(sy, sx))
        add({ kind = "draw", image = type(img) == "table" and img.path or nil, drawable = img, quad = spr.quad, batch = true,
          x = bx, y = by, w = bw, h = bh }, frame.draws)
      end
      return orig.draw(drawable, a, b, c, d, e, f2, g2, h2, ...)
    end
    local bx, by, bw, bh = bbox(m, num(x, 0), num(y, 0), iw * sx, ih * num(sy, sx))
    add({ kind = "draw", image = type(drawable) == "table" and drawable.path or nil, drawable = drawable, x = bx, y = by,
      w = bw, h = bh, quad = quad and a or nil }, frame.draws)
    return orig.draw(drawable, a, b, c, d, e, f2, g2, h2, ...)
  end
  g.rectangle = function(mode, x, y, w, h, ...)
    local bx, by, bw, bh = bbox(m, num(x, 0), num(y, 0), num(w, 0), num(h, 0))
    add({ kind = "rect", mode = mode, x = bx, y = by, w = bw, h = bh, color = color() }, frame.rects)
    return orig.rectangle(mode, x, y, w, h, ...)
  end
  g.push = function(...) stack[#stack + 1] = copy(m); return orig.push(...) end
  g.pop = function(...) m = table.remove(stack) or identity(); return orig.pop(...) end
  g.origin = function(...) m = identity(); return orig.origin(...) end
  g.translate = function(dx, dy, ...) m = multiply(m, { 1, 0, 0, 1, num(dx, 0), num(dy, 0) }); return orig.translate(dx, dy, ...) end
  g.scale = function(sx, sy, ...)
    sx = num(sx, 1)
    m = multiply(m, { sx, 0, 0, num(sy, sx), 0, 0 })
    return orig.scale(sx, sy, ...)
  end
  g.rotate = function(angle, ...)
    local c, s = math.cos(num(angle, 0)), math.sin(num(angle, 0))
    m = multiply(m, { c, s, -s, c, 0, 0 })
    return orig.rotate(angle, ...)
  end
  g.shear = function(kx, ky, ...)
    m = multiply(m, { 1, num(ky, 0), num(kx, 0), 1, 0, 0 })
    return orig.shear(kx, ky, ...)
  end

  local random, lrandom = math.random, love and love.math and love.math.random
  if opts.freeze_rng then
    local function fixed(lo, hi) return hi and lo or lo and 1 or 0.5 end
    math.random = fixed
    if lrandom then love.math.random = fixed end
  end
  local ok, err = pcall(fn)
  math.random = random
  if lrandom then love.math.random = lrandom end
  for _, name in ipairs(WRAPPED) do g[name] = orig[name] end
  if not ok then error(err, 0) end
  return frame
end

-- Texts sorted into reading order (top to bottom, then left to right); rows within `row_px` count as one line.
function Capture.reading_order(texts, row_px)
  row_px = row_px or 4
  local sorted = {}
  for i, t in ipairs(texts) do sorted[i] = t end
  table.sort(sorted, function(a, b)
    if math.abs(a.y - b.y) > row_px then return a.y < b.y end
    if a.x ~= b.x then return a.x < b.x end
    return a.text < b.text
  end)
  return sorted
end

-- Bitmap-font text drawn one glyph quad at a time -> words.
--   glyphs: { [quad] = "a", ... } keyed by the Quad object (or by "x,y,w,h" of its viewport), or a function(quad, item)
--           returning the character (nil = not a glyph; "" or " " = a blank that separates words)
--   opts:   image = path or drawable to restrict to one font image; tol = baseline tolerance in px (default 2);
--           gap = largest gap between neighbouring glyphs that still joins them, default half a glyph width
-- Draws that map to no character are ignored. Returns [{text, x, y, w, h}] in reading order (rows top to bottom,
-- left to right). Shadowed text drawn twice at slightly different offsets comes out twice; filter by colour or
-- offset before calling if that matters.
function Capture.words(frame, glyphs, opts)
  opts = opts or {}
  local tol = opts.tol or 2
  local items = {}
  for _, d in ipairs(frame.draws) do
    local q = d.quad
    if q and type(q) == "table" and (opts.image == nil or d.image == opts.image or d.drawable == opts.image) then
      local ch
      if type(glyphs) == "function" then
        ch = glyphs(q, d)
      else
        ch = glyphs[q]
        if ch == nil and q.getViewport then ch = glyphs[table.concat({ q:getViewport() }, ",")] end
      end
      if ch ~= nil then items[#items + 1] = { ch = tostring(ch), d = d } end
    end
  end
  table.sort(items, function(a, b)
    if a.d.y ~= b.d.y then return a.d.y < b.d.y end
    return a.d.x < b.d.x
  end)
  local rows, row = {}, nil
  for _, it in ipairs(items) do
    if row and it.d.y - row.y <= tol then row[#row + 1] = it else row = { y = it.d.y, it }; rows[#rows + 1] = row end
  end
  local words = {}
  for _, r in ipairs(rows) do
    table.sort(r, function(a, b) if a.d.x ~= b.d.x then return a.d.x < b.d.x end return a.ch < b.ch end)
    local w
    local function flush() if w then words[#words + 1] = w; w = nil end end
    for _, it in ipairs(r) do
      local d = it.d
      if it.ch:match("^%s*$") then
        flush()
      else
        if w and d.x - (w.x + w.w) > (opts.gap or w.last_w * 0.5) then flush() end
        if not w then
          w = { text = it.ch, x = d.x, y = d.y, w = d.w, h = d.h, last_w = d.w }
        else
          local x1 = math.max(w.x + w.w, d.x + d.w)
          w.text, w.w, w.h, w.last_w = w.text .. it.ch, x1 - w.x, math.max(w.h, d.h), d.w
        end
      end
    end
    flush()
  end
  for _, wd in ipairs(words) do wd.last_w = nil end
  return words
end

return Capture
