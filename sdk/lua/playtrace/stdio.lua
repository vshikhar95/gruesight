-- SPDX-License-Identifier: Apache-2.0
-- Send print and io.write to stderr so a game's logging can never corrupt the protocol on stdout.
-- playtrace.run does this when the loop starts; call it earlier (playtrace.redirect_print()) when the game prints
-- while loading, before run is reached. Returns restore(), which puts the originals back.
local M = {}

function M.redirect_print()
  local print0, write0 = print, io.write
  print = function(...)
    local parts = {}
    for i = 1, select("#", ...) do parts[i] = tostring((select(i, ...))) end
    io.stderr:write(table.concat(parts, "\t"), "\n")
  end
  io.write = function(...) io.stderr:write(...) end
  return function() print, io.write = print0, write0 end
end

return M
