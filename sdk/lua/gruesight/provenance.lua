-- SPDX-License-Identifier: Apache-2.0
-- Provenance helpers: label each line of a perception with where it comes from.
--   game(text)             read directly from the running game (its state, its own names, text it draws)
--   derived(text, rule)    computed from game state by a rule you state, e.g. "distance = |x_you - x_it|"
--   authored(text)         your own judgement: place names the game lacks, hint phrasing, descriptions
--   line(source, text, rule)   the general form (source nil = unspecified)
--   perception(t)          t.lines -> t.text (the lines joined with "\n"); returns t
-- Never restate game data (a position typed in by hand drifts from the game): read it or derive it.
local P = {}

local SOURCES = { game = true, derived = true, authored = true }

function P.line(source, text, rule)
  if source ~= nil and not SOURCES[source] then error("source must be game, derived or authored, got " .. tostring(source), 2) end
  return { source = source, text = tostring(text), rule = rule }
end

function P.game(text) return P.line("game", text) end
function P.derived(text, rule) return P.line("derived", text, rule) end
function P.authored(text) return P.line("authored", text) end

function P.perception(t)
  local parts = {}
  for i, l in ipairs(t.lines or {}) do parts[i] = l.text end
  t.text = table.concat(parts, "\n")
  return t
end

return P
