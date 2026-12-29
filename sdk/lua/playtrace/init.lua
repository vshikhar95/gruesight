-- SPDX-License-Identifier: Apache-2.0
-- require("playtrace"): the SDK in one table. Needs package.path to include "<sdk>/?/init.lua" and "<sdk>/?.lua".
local playtrace = {
  json = require("playtrace.json"),
  canonical = require("playtrace.canonical"),
  run = require("playtrace.run"),
}

-- provenance helpers: playtrace.line / game / derived / authored / perception
for k, v in pairs(require("playtrace.provenance")) do playtrace[k] = v end

-- print / io.write to stderr from now on (run does this itself once its loop starts)
playtrace.redirect_print = require("playtrace.stdio").redirect_print

-- Fail the current op with a protocol error: code is bad_request | unknown_op | unsupported | internal.
function playtrace.fail(code, message) error({ code = code, message = message }, 0) end

return playtrace
