-- A tiny fake LÖVE game (no assets): walk with a/d, press space to bump the score, touch things to pick them up.
-- It reads input both ways (love.keyboard.isDown and love.keypressed), iterates string-keyed tables with pairs,
-- uses math.random, and draws its text from a bitmap font one glyph quad at a time. That is what the SDK's
-- boot, input, det and capture modules exist for.
local W, H = 160, 90
local player, things, font, quads
score, trail, pickups = 0, "", {}
glyph = {}                                           -- quad -> character, for Capture.words

local CHARS = "abcdefghijklmnopqrstuvwxyz0123456789: "

function love.load()
  player = { x = 20, y = 60 }
  score, trail, pickups = 0, "", {}
  things = {}
  for _, name in ipairs({ "coin", "gem", "key", "orb" }) do things[name] = { x = math.random(30, 140), taken = false } end
  if not font then
    font, quads = love.graphics.newImage("font.png"), {}
    for i = 1, #CHARS do
      local ch = CHARS:sub(i, i)
      quads[ch] = love.graphics.newQuad((i - 1) * 8, 0, 8, 8, font)
      glyph[quads[ch]] = ch
    end
  end
end

function love.keypressed(key)
  if key == "space" then score = score + 1 end
end

function love.update(dt)
  if love.keyboard.isDown("a") then player.x = player.x - 1 end
  if love.keyboard.isDown("d") then player.x = player.x + 1 end
  for name, t in pairs(things) do                     -- order matters here: `trail` records it
    if trail == "" or #trail < 4 then trail = trail .. name:sub(1, 1) end
    if not t.taken and math.abs(t.x - player.x) < 3 then
      t.taken = true
      score = score + 10
      pickups[#pickups + 1] = name
    end
  end
end

local function text(s, x, y)
  for i = 1, #s do love.graphics.draw(font, quads[s:sub(i, i)], x + (i - 1) * 8, y) end
end

function love.draw()
  love.graphics.rectangle("fill", player.x, player.y, 8, 8)
  text("score: " .. score, 4, 4)
  for name, t in pairs(things) do
    if not t.taken then text(name, t.x, 20) end
  end
end

function game_state() return { player = player, things = things, score = score, trail = trail } end
