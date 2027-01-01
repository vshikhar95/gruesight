-- SPDX-License-Identifier: Apache-2.0
-- Canonical state dump + stable hash, for `state_hash` (and the optional `state_dump`).
--   canonical.dump(v, opts)   text: sorted keys, floats "%.17g", functions/userdata/cdata skipped,
--                             cycles written as <cycle>. Never depends on pairs() order or addresses.
--                             opts.skip = { key = true } drops those keys everywhere (e.g. back-pointers
--                             to the world); opts.max_depth (default 64) cuts runaway nesting.
--   canonical.lines(v, o)     the same data, one "path=value" line per leaf (for state_dump)
--   canonical.hash(text)      FNV-1a 64-bit, 16 lowercase hex chars (a replay checksum, not a digest)
--   canonical.hash_of(v, o)   hash(dump(v, o))
-- The dump format and the hash are identical to the ones a private game and hawkthorne hand-rolled, so hashes
-- carry over when an adapter switches to the SDK.
-- ponytail: if your state holds a table used as a *set* keyed by objects, dump it yourself as a sorted list.
local canonical = {}

local function number(n)
  if n ~= n then return "nan" end
  if n == math.huge then return "inf" elseif n == -math.huge then return "-inf" end
  return string.format("%.17g", n)
end

local skippable = { ["function"] = true, userdata = true, cdata = true, thread = true }

local function sorted_keys(t, skip)
  local keys = {}
  for k, v in pairs(t) do
    local tk = type(k)
    if (tk == "string" or tk == "number") and not skip[k] and not skippable[type(v)] then keys[#keys + 1] = k end
  end
  table.sort(keys, function(a, b)
    local ta, tb = type(a), type(b)
    if ta ~= tb then return ta == "number" end
    return a < b
  end)
  return keys
end

local function write(v, out, seen, depth, o)
  local tv = type(v)
  if tv == "nil" then out[#out + 1] = "nil"
  elseif tv == "boolean" then out[#out + 1] = v and "true" or "false"
  elseif tv == "number" then out[#out + 1] = number(v)
  elseif tv == "string" then out[#out + 1] = string.format("%q", v)
  elseif tv == "table" then
    if seen[v] or depth > o.max_depth then out[#out + 1] = "<cycle>"; return end
    seen[v] = true
    out[#out + 1] = "{"
    for _, k in ipairs(sorted_keys(v, o.skip)) do
      out[#out + 1] = type(k) == "number" and number(k) or string.format("%q", k)
      out[#out + 1] = "="
      write(v[k], out, seen, depth + 1, o)
      out[#out + 1] = ","
    end
    out[#out + 1] = "}"
    seen[v] = nil
  else out[#out + 1] = "<" .. tv .. ">" end
end

function canonical.dump(v, opts)
  local o = { skip = opts and opts.skip or {}, max_depth = opts and opts.max_depth or 64 }
  local out = {}
  write(v, out, {}, 0, o)
  return table.concat(out)
end

-- One line per leaf, "path.to.key=value", sorted; what the core shows when two replays differ (it diffs
-- dumps line by line). Same skipping rules as dump. `hash_of_lines` hashes this text.
function canonical.lines(v, opts)
  local o = { skip = opts and opts.skip or {}, max_depth = opts and opts.max_depth or 64 }
  local out = {}
  local function walk(x, path, seen, depth)
    if type(x) ~= "table" then
      local one = {}
      write(x, one, {}, 0, o)
      out[#out + 1] = path .. "=" .. table.concat(one)
      return
    end
    if seen[x] or depth > o.max_depth then out[#out + 1] = path .. "=<cycle>"; return end
    local keys = sorted_keys(x, o.skip)
    if #keys == 0 then out[#out + 1] = path .. "={}"; return end
    seen[x] = true
    for _, k in ipairs(keys) do
      walk(x[k], path .. (type(k) == "number" and "[" .. number(k) .. "]" or (path == "" and "" or ".") .. k), seen, depth + 1)
    end
    seen[x] = nil
  end
  walk(v, "", {}, 0)
  return table.concat(out, "\n")
end

-- FNV-1a 64 with LuaJIT's 64-bit cdata when available, else in pure Lua on two 32-bit halves.
local has_ffi, ffi = pcall(require, "ffi")
local has_bit, bit = pcall(require, "bit")

local function xor8(a, b) -- a, b in 0..255, no bit library needed
  local r, p = 0, 1
  for _ = 1, 8 do
    if a % 2 ~= b % 2 then r = r + p end
    a, b, p = (a - a % 2) / 2, (b - b % 2) / 2, p * 2
  end
  return r
end

local function hash_pure(text)
  local hi, lo = 0xcbf29ce4, 0x84222325
  for i = 1, #text do
    local low = lo % 256
    lo = lo - low + xor8(low, text:byte(i))
    -- multiply by the prime 2^40 + 0x1b3, modulo 2^64
    local t = lo * 0x1b3
    local carry = (t - t % 4294967296) / 4294967296
    local new_hi = (hi * 0x1b3 + carry + (lo % 16777216) * 256) % 4294967296
    hi, lo = new_hi, t % 4294967296
  end
  return string.format("%08x%08x", hi, lo)
end

local function hash_ffi(text)
  local h, prime = 14695981039346656037ULL, 1099511628211ULL
  for i = 1, #text do h = bit.bxor(h, text:byte(i)) * prime end
  h = ffi.cast("uint64_t", h)
  return string.format("%08x%08x", tonumber(h / 4294967296ULL), tonumber(h % 4294967296ULL))
end

canonical.hash_pure = hash_pure
canonical.hash = (has_ffi and has_bit) and hash_ffi or hash_pure

function canonical.hash_of(v, opts) return canonical.hash(canonical.dump(v, opts)) end

return canonical
