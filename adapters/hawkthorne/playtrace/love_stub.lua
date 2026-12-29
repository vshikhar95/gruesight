-- A headless `love` table so hawkthorne's own code runs under plain luajit, deterministically:
-- no window, no GPU, no audio device, no wall clock, no disk writes. Run with cwd = src/.
--   graphics: images/fonts/quads are plain objects with real sizes (PNG header), draw calls are no-ops
--   filesystem: reads src/ through io; writes go to an in-memory table; maps/<name>.lua is converted
--               from maps/<name>.tmx on demand by playtrace/tmx_to_lua.py (the build step the repo gitignores)
--   keyboard.isDown reads Stub.held; timer.getTime is the simulated clock Stub.time
-- Anything not listed falls through to a no-op (logged once to stderr if PLAYTRACE_STUB_DEBUG is set).
local Stub = { held = {}, time = 0, saves = {}, maps = {}, quit = false, capture = nil }
-- While Stub.capture is a table, print/printf/draw record what would appear: {text=, x=, y=} or {image=, x=, y=}.
local function record(item) if Stub.capture then Stub.capture[#Stub.capture + 1] = item end end
local here = (debug.getinfo(1, "S").source:match("^@(.*/)") or "./")

local warned = {}
local function nop() end
local function fallback(name)
  return function(_, key)
    local full = name .. "." .. tostring(key)
    if not warned[full] and os.getenv("PLAYTRACE_STUB_DEBUG") then warned[full] = true; io.stderr:write("love stub: no-op ", full, "\n") end
    return nop
  end
end
local function module(name, t) return setmetatable(t or {}, { __index = fallback(name) }) end

-- An object whose unknown methods are no-ops returning nothing.
local function object(name, t) return setmetatable(t, { __index = fallback(name) }) end

local function readFile(path)
  local f = io.open(path, "rb")
  if not f then return nil end
  local data = f:read("*a")
  f:close()
  return data
end

local function pngSize(path)
  local data = readFile(path)
  if not data or data:sub(2, 4) ~= "PNG" then return 1, 1 end
  local function u32(i) local a, b, c, d = data:byte(i, i + 3); return ((a * 256 + b) * 256 + c) * 256 + d end
  return u32(17), u32(21)
end

local function image(w, h, path)
  return object("Image", { _w = w, _h = h, path = path,
    getWidth = function(self) return self._w end, getHeight = function(self) return self._h end,
    getDimensions = function(self) return self._w, self._h end, typeOf = function(_, t) return t == "Image" or t == "Drawable" end })
end

local function font(size)
  size = size or 12
  return object("Font", { size = size,
    getHeight = function(self) return self.size end,
    getWidth = function(self, text) return #tostring(text or "") * math.floor(self.size * 0.5 + 0.5) end,
    getWrap = function(self, text, limit)
      local lines, line = {}, ""
      for word in tostring(text):gmatch("%S+") do
        local try = line == "" and word or (line .. " " .. word)
        if self:getWidth(try) > limit and line ~= "" then lines[#lines + 1] = line; line = word else line = try end
      end
      if line ~= "" then lines[#lines + 1] = line end
      local width = 0
      for _, l in ipairs(lines) do width = math.max(width, self:getWidth(l)) end
      return width, lines
    end,
    getLineHeight = function() return 1 end, getBaseline = function(self) return self.size end })
end

local currentFont = font(12)
local color = { 1, 1, 1, 1 }

local graphics = module("love.graphics", {
  newImage = function(src)
    if type(src) == "table" and src._w then return image(src._w, src._h) end
    local w, h = pngSize(src)
    return image(w, h, src)
  end,
  newQuad = function(x, y, w, h, sw, sh)
    return object("Quad", { getViewport = function() return x, y, w, h end, setViewport = function(self, a, b, c, d) x, y, w, h = a, b, c, d end,
      getTextureDimensions = function() return sw, sh end })
  end,
  newFont = function(a, b) return font(type(a) == "number" and a or b) end,
  newImageFont = function() return font(12) end,
  newCanvas = function(w, h) return image(w or 1056, h or 672) end,
  newSpriteBatch = function() return object("SpriteBatch", { add = function() return 1 end }) end,
  newParticleSystem = function() return object("ParticleSystem", { getCount = function() return 0 end }) end,
  newShader = function() return object("Shader", {}) end,
  getFont = function() return currentFont end,
  setFont = function(f) currentFont = f or currentFont end,
  getWidth = function() return 1056 end, getHeight = function() return 672 end,
  getDimensions = function() return 1056, 672 end,
  getColor = function() return color[1], color[2], color[3], color[4] end,
  setColor = function(r, g, b, a)
    if type(r) == "table" then r, g, b, a = r[1], r[2], r[3], r[4] end
    color = { r or 1, g or 1, b or 1, a or 1 }
  end,
  getBlendMode = function() return "alpha", "alphamultiply" end,
  getCanvas = function() return nil end,
  captureScreenshot = nop,
  print = function(text, x, y) record({ text = text, x = tonumber(x) or 0, y = tonumber(y) or 0 }) end,
  printf = function(text, x, y) record({ text = text, x = tonumber(x) or 0, y = tonumber(y) or 0 }) end,
  draw = function(img, x, y)
    if type(img) == "table" and img.path then record({ image = img.path, x = tonumber(x) or 0, y = tonumber(y) or 0 }) end
  end,
})

local filesystem = module("love.filesystem")
local function isDir(path)
  local f = io.open(path, "rb")
  if not f then return false end
  local ok, _, code = f:read(0)
  f:close()
  return ok == nil and code == 21 -- EISDIR
end
local function mapSource(path)
  local name = path:match("^maps/(.+)%.lua$")
  if not name or readFile(path) then return nil end
  if Stub.maps[name] == nil then
    local tmx = "maps/" .. name .. ".tmx"
    if not readFile(tmx) then Stub.maps[name] = false; return nil end
    local p = io.popen("python3 -I '" .. here .. "tmx_to_lua.py' '" .. tmx .. "'")
    Stub.maps[name] = p:read("*a")
    p:close()
  end
  return Stub.maps[name] or nil
end
local function contents(path)
  return Stub.saves[path] or mapSource(path) or readFile(path)
end
function filesystem.getInfo(path)
  if Stub.saves[path] or mapSource(path) then return { type = "file" } end
  if isDir(path) then return { type = "directory" } end
  if readFile(path) then return { type = "file" } end
  return nil
end
function filesystem.read(path)
  local data = contents(path)
  if not data then return nil, "Could not open file " .. path end
  return data, #data
end
function filesystem.write(path, data) Stub.saves[path] = tostring(data); return true end
function filesystem.remove(path) Stub.saves[path] = nil; return true end
function filesystem.load(path)
  local data = contents(path)
  if not data then error("Could not open file " .. path) end
  return assert(loadstring(data, "@" .. path))
end
function filesystem.lines(path) return (contents(path) or ""):gmatch("[^\n]*") end
function filesystem.getDirectoryItems(dir)
  local items = {}
  local p = io.popen("ls -1 '" .. dir .. "' 2>/dev/null") -- `ls` sorts, so listing order is stable
  for line in p:lines() do items[#items + 1] = line end
  p:close()
  return items
end
filesystem.createDirectory = function() return true end
filesystem.getSaveDirectory = function() return "/nonexistent-playtrace-save" end
filesystem.getIdentity = function() return "hawkthorne" end
filesystem.isFused = function() return false end

local function source()
  local playing = false
  return object("Source", { play = function() playing = true; return true end, stop = function() playing = false end,
    pause = function() playing = false end, isPlaying = function() return playing end, isStopped = function() return not playing end,
    getVolume = function() return 1 end, clone = function(self) return self end, typeOf = function() return false end })
end

love = module("love", {
  _os = "OS X", _version = "11.5",
  getVersion = function() return 11, 5, 0, "Mysterious Mysteries" end,
  graphics = graphics,
  filesystem = filesystem,
  audio = module("love.audio", { newSource = source, getVolume = function() return 1 end }),
  sound = module("love.sound", { newSoundData = function() return object("SoundData", {}) end }),
  image = module("love.image", { newImageData = function(w, h) return image(w or 1, h or 1) end }),
  timer = module("love.timer", { getTime = function() return Stub.time end, sleep = nop, getFPS = function() return 60 end,
    getDelta = function() return 1 / 60 end, step = function() return 1 / 60 end }),
  keyboard = module("love.keyboard", {
    isDown = function(...)
      for i = 1, select("#", ...) do if Stub.held[(select(i, ...))] then return true end end
      return false
    end,
    setKeyRepeat = nop, hasKeyRepeat = function() return false end }),
  mouse = module("love.mouse", { getPosition = function() return 0, 0 end, isVisible = function() return false end }),
  window = module("love.window", { getMode = function() return 1056, 672, { fullscreen = false } end, setMode = function() return true end,
    isOpen = function() return false end, getFullscreen = function() return false end }),
  joystick = module("love.joystick", { getJoysticks = function() return {} end, getJoystickCount = function() return 0 end }),
  event = module("love.event", { push = function(e) if e == "quit" then Stub.quit = true end end, quit = function() Stub.quit = true end }),
  system = module("love.system", { getOS = function() return "OS X" end }),
  math = module("love.math"),
  handlers = {},
})

return Stub
