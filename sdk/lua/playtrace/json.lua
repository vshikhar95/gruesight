-- SPDX-License-Identifier: Apache-2.0
-- JSON encoder/decoder that obeys the playtrace encoding rules (PROTOCOL.md, "Encoding rules").
--   json.encode(v)        integral numbers become integers (30, never 30.0); object keys are sorted
--   json.array(t)         mark t as an array so an empty one encodes as [] (returns t)
--   json.object(t)        mark t as an object (an empty table is {} by default anyway)
--   json.null             encodes as null; json.decode drops nulls from objects (absent == null)
--   json.decode(s, keep)  arrays come back marked, so decode -> encode keeps [] vs {};
--                         keep=true returns json.null for nulls in objects too (nulls in arrays always stay)
-- An unmarked table encodes as an array when it is a non-empty 1..n sequence, else as an object.
local json = {}

local ARRAY, OBJECT = {}, {}
local array_mt, object_mt = { __playtrace = ARRAY }, { __playtrace = OBJECT }
json.null = setmetatable({}, { __tostring = function() return "null" end })

function json.array(t) return setmetatable(t or {}, array_mt) end
function json.object(t) return setmetatable(t or {}, object_mt) end

local function kind(t)
  local mt = getmetatable(t)
  return mt and mt.__playtrace
end

local escapes = { ['"'] = '\\"', ["\\"] = "\\\\", ["\b"] = "\\b", ["\f"] = "\\f", ["\n"] = "\\n", ["\r"] = "\\r", ["\t"] = "\\t" }
local function escape(c) return escapes[c] or string.format("\\u%04x", c:byte()) end

local function encode_number(n)
  if n ~= n or n == math.huge or n == -math.huge then error("cannot encode " .. tostring(n), 0) end
  if n == math.floor(n) then return n == 0 and "0" or string.format("%.0f", n) end
  for digits = 15, 17 do -- shortest representation that reads back exactly
    local s = string.format("%." .. digits .. "g", n)
    if tonumber(s) == n then return s end
  end
end

local encode

local function encode_table(t, stack)
  if t == json.null then return "null" end
  if stack[t] then error("circular reference", 0) end
  stack[t] = true
  local k, out = kind(t), {}
  if k == nil then
    local n = 0
    for key in pairs(t) do
      if type(key) ~= "number" then n = -1; break end
      n = n + 1
    end
    k = (n > 0 and n == #t) and ARRAY or OBJECT
  end
  if k == ARRAY then
    local n = #t
    for key in pairs(t) do
      if type(key) ~= "number" or key < 1 or key > n or key ~= math.floor(key) then
        error("array has non-sequence key " .. tostring(key), 0)
      end
    end
    for i = 1, n do
      local v = t[i]
      if v == nil then error("array has a hole at " .. i .. " (use json.null)", 0) end
      out[i] = encode(v, stack)
    end
    stack[t] = nil
    return "[" .. table.concat(out, ",") .. "]"
  end
  local keys = {}
  for key in pairs(t) do
    if type(key) ~= "string" then error("object key must be a string, got " .. type(key), 0) end
    keys[#keys + 1] = key
  end
  table.sort(keys)
  for i, key in ipairs(keys) do out[i] = encode(key, stack) .. ":" .. encode(t[key], stack) end
  stack[t] = nil
  return "{" .. table.concat(out, ",") .. "}"
end

encode = function(v, stack)
  local tv = type(v)
  if tv == "string" then return '"' .. v:gsub('[%z\1-\31"\\]', escape) .. '"' end
  if tv == "number" then return encode_number(v) end
  if tv == "boolean" then return v and "true" or "false" end
  if tv == "nil" then return "null" end
  if tv == "table" then return encode_table(v, stack) end
  error("cannot encode a " .. tv, 0)
end

function json.encode(v) return (encode(v, {})) end

---------------------------------------------------------------------------------------------------
local function utf8_char(cp)
  if cp < 0x80 then return string.char(cp) end
  if cp < 0x800 then return string.char(0xC0 + math.floor(cp / 64), 0x80 + cp % 64) end
  if cp < 0x10000 then return string.char(0xE0 + math.floor(cp / 4096), 0x80 + math.floor(cp / 64) % 64, 0x80 + cp % 64) end
  return string.char(0xF0 + math.floor(cp / 262144), 0x80 + math.floor(cp / 4096) % 64, 0x80 + math.floor(cp / 64) % 64, 0x80 + cp % 64)
end

local simple = { ['"'] = '"', ["\\"] = "\\", ["/"] = "/", b = "\b", f = "\f", n = "\n", r = "\r", t = "\t" }

local function fail(s, i, msg)
  local line, col = 1, 1
  for j = 1, i - 1 do
    if s:byte(j) == 10 then line, col = line + 1, 1 else col = col + 1 end
  end
  error(string.format("%s at line %d col %d", msg, line, col), 0)
end

local decode_value

local function skip(s, i) return s:find("[^ \t\r\n]", i) or #s + 1 end

local function decode_string(s, i) -- s:sub(i, i) == '"'
  local parts, j = {}, i + 1
  while true do
    local a, b = s:find('["\\%c]', j)
    if not a then fail(s, i, "unterminated string") end
    parts[#parts + 1] = s:sub(j, a - 1)
    local c = s:sub(a, a)
    if c == '"' then return table.concat(parts), a + 1 end
    if c ~= "\\" then fail(s, a, "control character in string") end
    local e = s:sub(a + 1, a + 1)
    if e == "u" then
      local hex = s:match("^%x%x%x%x", a + 2) or fail(s, a, "bad \\u escape")
      local cp = tonumber(hex, 16)
      b = a + 5
      if cp >= 0xD800 and cp < 0xDC00 then
        local lo = s:match("^\\u(%x%x%x%x)", b + 1)
        lo = lo and tonumber(lo, 16)
        if lo and lo >= 0xDC00 and lo < 0xE000 then
          cp = 0x10000 + (cp - 0xD800) * 1024 + (lo - 0xDC00)
          b = b + 6
        end
      end
      parts[#parts + 1] = utf8_char(cp)
    else
      parts[#parts + 1] = simple[e] or fail(s, a, "bad escape \\" .. e)
      b = a + 1
    end
    j = b + 1
  end
end

local function decode_array(s, i, keep)
  local res, n = json.array(), 0
  i = skip(s, i + 1)
  if s:sub(i, i) == "]" then return res, i + 1 end
  while true do
    local v
    v, i = decode_value(s, skip(s, i), keep, true)
    n = n + 1
    res[n] = v
    i = skip(s, i)
    local c = s:sub(i, i)
    if c == "]" then return res, i + 1 end
    if c ~= "," then fail(s, i, "expected ',' or ']'") end
    i = i + 1
  end
end

local function decode_object(s, i, keep)
  local res = {}
  i = skip(s, i + 1)
  if s:sub(i, i) == "}" then return res, i + 1 end
  while true do
    if s:sub(i, i) ~= '"' then fail(s, i, "expected a string key") end
    local key, v
    key, i = decode_string(s, i)
    i = skip(s, i)
    if s:sub(i, i) ~= ":" then fail(s, i, "expected ':'") end
    v, i = decode_value(s, skip(s, i + 1), keep)
    res[key] = v
    i = skip(s, i)
    local c = s:sub(i, i)
    if c == "}" then return res, i + 1 end
    if c ~= "," then fail(s, i, "expected ',' or '}'") end
    i = skip(s, i + 1)
  end
end

decode_value = function(s, i, keep, in_array)
  local c = s:sub(i, i)
  if c == '"' then return decode_string(s, i) end
  if c == "{" then return decode_object(s, i, keep) end
  if c == "[" then return decode_array(s, i, keep) end
  local num = s:match("^-?%d+%.?%d*[eE]?[-+]?%d*", i)
  if num and num ~= "" and tonumber(num) then return tonumber(num), i + #num end
  for word, v in pairs({ ["true"] = true, ["false"] = false }) do
    if s:sub(i, i + #word - 1) == word then return v, i + #word end
  end
  if s:sub(i, i + 3) == "null" then
    if keep or in_array then return json.null, i + 4 end
    return nil, i + 4
  end
  fail(s, i, "unexpected " .. (c == "" and "end of input" or "'" .. c .. "'"))
end

function json.decode(s, keep)
  if type(s) ~= "string" then error("json.decode expects a string, got " .. type(s), 0) end
  local v, i = decode_value(s, skip(s, 1), keep)
  i = skip(s, i)
  if i <= #s then fail(s, i, "trailing garbage") end
  return v
end

return json
