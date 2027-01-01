-- SPDX-License-Identifier: Apache-2.0
-- require("gruesight"): the SDK in one table. Needs package.path to include "<sdk>/?/init.lua" and "<sdk>/?.lua".
local gruesight = {
  json = require("gruesight.json"),
  canonical = require("gruesight.canonical"),
  run = require("gruesight.run"),
}

-- provenance helpers: gruesight.line / game / derived / authored / perception
for k, v in pairs(require("gruesight.provenance")) do gruesight[k] = v end

-- print / io.write to stderr from now on (run does this itself once its loop starts)
gruesight.redirect_print = require("gruesight.stdio").redirect_print

-- Fail the current op with a protocol error: code is bad_request | unknown_op | unsupported | internal.
function gruesight.fail(code, message) error({ code = code, message = message }, 0) end

return gruesight
