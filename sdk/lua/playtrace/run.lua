-- SPDX-License-Identifier: Apache-2.0
-- The adapter's stdio loop. `run(ops, opts)` reads one JSON request per line, calls ops[op](req) and
-- writes one JSON response per line (flushed). Returns after `quit`, or at EOF.
--
--   ops.<op>(req) -> payload      the `ok` value (nil means {}). Fail with `playtrace.fail(code, msg)` or
--                                 error({code = "bad_request", message = "..."}); any other Lua error
--                                 becomes `internal` (message = first line, traceback goes to stderr).
--   ops.quit(req)                 optional cleanup; the loop answers {} and returns whatever it returns.
--   ops.state_table() -> table    optional. When ops.state_hash / ops.state_dump are absent, both are
--                                 derived from canonical.lines of this table (a state_dump needs "state_dump" in hello.capabilities). The `tick` they report is the
--                                 `tick` of the latest reset/step payload, tracked here.
--   opts.input / opts.output      file-like objects (default io.stdin / io.stdout; tests pass fakes)
--   opts.canonical                options for canonical.dump when state_table is used (e.g. { skip = ... })
--   opts.redirect_print           default true: print/io.write go to stderr so the game cannot corrupt stdout
local json = require("playtrace.json")
local canonical = require("playtrace.canonical")

local CODES = { bad_request = true, unknown_op = true, unsupported = true, internal = true }
local NOT_OPS = { state_table = true }

local function stderr(...) io.stderr:write(...) end

local function first_line(s) return (tostring(s):match("^[^\n]*")) end

local function failure(code, message)
  return { code = CODES[code] and code or "internal", message = tostring(message) }
end

local function respond(out, id, key, value)
  local text
  local ok, body = pcall(json.encode, value)
  if not ok then
    stderr("playtrace: cannot encode response: ", tostring(body), "\n")
    key, body = "error", json.encode(failure("internal", "could not encode response: " .. first_line(body)))
  end
  text = '{"id":' .. json.encode(id == nil and json.null or id) .. ',"' .. key .. '":' .. body .. "}"
  out:write(text, "\n")
  out:flush()
end

local function on_error(e)
  if type(e) == "table" then return e end
  return { code = "internal", message = first_line(e), trace = debug.traceback(tostring(e), 2) }
end

local function run(ops, opts)
  opts = opts or {}
  local input, out = opts.input or io.stdin, opts.output or io.stdout
  if opts.redirect_print ~= false then require("playtrace.stdio").redirect_print() end

  local tick = 0
  local function dump_state()
    return canonical.lines(ops.state_table(), opts.canonical)
  end
  local derived = {}
  if ops.state_table then
    if not ops.state_hash then derived.state_hash = function() return { tick = tick, hash = canonical.hash(dump_state()) } end end
    if not ops.state_dump then derived.state_dump = function() return { tick = tick, dump = dump_state() } end end
  end

  for line in input:lines() do
    if line:match("%S") then
      local parsed, req = pcall(json.decode, line)
      if not parsed or type(req) ~= "table" or req.id == nil or type(req.op) ~= "string" then
        local why = parsed and "request must be a JSON object with an id and an op" or first_line(req)
        respond(out, nil, "error", failure("bad_request", why))
      else
        local id, op = req.id, req.op
        local handler = (not NOT_OPS[op]) and (ops[op] or derived[op])
        if op == "quit" then
          if type(ops.quit) == "function" then
            local ran, e = xpcall(ops.quit, on_error, req)
            if not ran then stderr(tostring(type(e) == "table" and (e.trace or e.message) or e), "\n") end
          end
          respond(out, id, "ok", json.object({}))
          return
        elseif type(handler) ~= "function" then
          respond(out, id, "error", failure("unknown_op", "unknown op " .. op))
        else
          local ran, result = xpcall(handler, on_error, req)
          if ran then
            if type(result) == "table" and type(result.tick) == "number" and (op == "reset" or op == "step") then
              tick = result.tick
            end
            respond(out, id, "ok", result == nil and json.object({}) or result)
          else
            if result.trace then stderr(result.trace, "\n") end
            respond(out, id, "error", failure(result.code, result.message or "error"))
          end
        end
      end
    end
  end
end

return run
