-- SPDX-License-Identifier: Apache-2.0
-- Deterministic iteration. LuaJIT orders hash keys by address / string hash, which differs between processes,
-- so a game that loops with pairs() over a string-keyed table (physics, update lists) diverges on replay.
--
--   local det = require("gruesight.det")
--   local uninstall = det.install_pairs()     -- BEFORE the game's modules load; replaces the global `pairs`
--   for k, v in det.sorted(t) do ... end       -- the same ordering, explicitly
--
-- Order: numbers ascending, then strings ascending (byte order), then false before true, then everything else
-- (tables, functions, userdata, threads) grouped by type name and ordered by an id assigned the first time this
-- module sees the object (a counter in weak storage, never an address or tostring). Caveat for object keys: if
-- several never-seen objects are keys of one table, they get ids in raw `next` order on that first call, which is
-- process-dependent; later calls are stable. Keep sets of tables out of replay-relevant loops, or give them a number
-- or string key.
--
-- Cost: every call collects the keys (O(n)) and sorts them (O(n log n)); nothing is cached, so mutation between
-- calls is always safe. A table whose raw `next` order is already 1, 2, ..., n (an array) skips the sort and
-- returns `next` itself. The iterator walks a snapshot of the keys and reads each value when it gets there, so
-- assigning nil to fields mid-loop is fine (removed keys are skipped) and keys added mid-loop are not visited.
-- `__pairs` metamethods are honoured. `install_pairs` only changes the global `pairs`: a module that did
-- `local pairs = pairs` before the install keeps the builtin, which is why the install must come first.
-- It does not change `next`, `ipairs` or `table.*`, and `pairs(t)` on a table with no keys is still `next, t, nil`.
local det = {}

local next, sort, type, getmetatable = next, table.sort, type, getmetatable

local ids, counter = setmetatable({}, { __mode = "k" }), 0
local function id_of(o)
  local id = ids[o]
  if not id then counter = counter + 1; id = counter; ids[o] = id end
  return id
end

local RANK = { number = 1, string = 2, boolean = 3 }

local function lt(a, b)
  local ta, tb = type(a), type(b)
  local ra, rb = RANK[ta] or 4, RANK[tb] or 4
  if ra ~= rb then return ra < rb end
  if ra == 1 or ra == 2 then return a < b end
  if ra == 3 then return (not a) and b end
  if ta ~= tb then return ta < tb end
  return id_of(a) < id_of(b)
end

-- Sorted-key iterator: det.sorted(t) is a drop-in for pairs(t).
function det.sorted(t)
  local mt = getmetatable(t)
  local custom = type(mt) == "table" and mt.__pairs
  if custom then return custom(t) end
  local keys, n, sequence = {}, 0, true
  for k in next, t do
    n = n + 1
    keys[n] = k
    if k ~= n then sequence = false end
  end
  if sequence then return next, t, nil end
  sort(keys, lt)
  local i = 0
  return function()
    while true do
      i = i + 1
      local k = keys[i]
      if k == nil then return nil end
      local v = t[k]
      if v ~= nil then return k, v end
    end
  end
end

-- Replace the global `pairs` with det.sorted. Returns uninstall(), which restores the previous `pairs` (and does
-- nothing if someone else replaced it again since).
function det.install_pairs()
  local previous = pairs
  pairs = det.sorted
  return function()
    if pairs == det.sorted then pairs = previous end
  end
end

return det
