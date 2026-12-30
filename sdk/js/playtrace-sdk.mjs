// SPDX-License-Identifier: Apache-2.0
import { createHash } from "node:crypto";
import { createInterface } from "node:readline";

// Reject values JSON would silently discard (a Map, for example, serializes to {}).
function canonical(value) {
  if (value === null || typeof value === "string" || typeof value === "boolean" ||
      (typeof value === "number" && Number.isFinite(value))) return JSON.stringify(value);
  if (Array.isArray(value)) return "[" + Array.from(value, canonical).join(",") + "]";
  if (typeof value === "object" &&
      [Object.prototype, null].includes(Object.getPrototypeOf(value))) {
    return "{" + Object.keys(value).sort().map(k => JSON.stringify(k) + ":" + canonical(value[k])).join(",") + "}";
  }
  throw new Error("snapshot must contain only finite numbers, strings, booleans, null, arrays and plain objects");
}

class RequestError extends Error {
  constructor(message, code = "bad_request") {
    super(message);
    this.code = code;
  }
}

function requireField(condition, message) {
  if (!condition) throw new RequestError(message);
}

// Each hook is synchronous, except that reset may be async (to import a game's modules). Keep the returned state per reset, including game-owned RNG and timers.
export async function serve({ hello, reset, frame, observe, snapshot = state => state, layout }) {
  // Reserve the wire for responses. Loggers used by a game hook can still write normal diagnostics.
  const reply = process.stdout.write.bind(process.stdout);
  process.stdout.write = process.stderr.write.bind(process.stderr);
  const capabilities = [...new Set(["blind", "state_dump", ...(hello.capabilities ?? []), ...(layout ? ["layout"] : [])])];
  const spec = { starts: ["default"], settings: {}, ...hello, protocol: "playtrace/1", capabilities };
  let tick = 0, state, ready = false, previous = new Set();
  const dispatch = async req => {
    if (req.op === "hello") return spec;
    if (req.op === "quit") return {};
    if (req.op === "reset") {
      requireField(spec.starts.includes(req.start), "unknown start");
      requireField(Number.isInteger(req.seed) && req.seed >= 0 && req.seed <= 0xffffffff, "invalid seed");
      requireField(req.settings && typeof req.settings === "object" && !Array.isArray(req.settings), "invalid settings");
      const events = [];
      state = await reset(req, (kind, data = {}) => events.push({ tick: 0, kind, data }));
      previous = new Set();
      tick = 0;
      ready = true;
      return { tick, events };
    }
    if (!["step", "perceive", "state_hash", "state_dump", "layout"].includes(req.op))
      throw new RequestError("unknown operation", "unknown_op");
    requireField(ready, "reset first");
    switch (req.op) {
      case "step": {
        requireField(Number.isInteger(req.frames) && req.frames >= 1 && req.frames <= 0xffffffff, "invalid frames");
        requireField(Array.isArray(req.buttons) && req.buttons.every(b => spec.buttons.includes(b)), "unknown buttons");
        const held = new Set(req.buttons);
        const events = [];
        const emit = (kind, data = {}) => events.push({ tick, kind, data });
        for (let i = 0; i < req.frames; i++) {
          tick++;
          frame(state, held, previous, emit);
          previous = held;
        }
        return { tick, events };
      }
      case "perceive": {
        requireField(["blind", "assisted"].includes(req.mode) && capabilities.includes(req.mode), "unsupported mode");
        // A string is the game's own rendered text. Rich views label each line at its source.
        const view = observe(state, req.mode);
        const fields = typeof view === "string" ? { lines: view.split("\n").map(text => ({ source: "game", text })) } : view;
        return { ...fields, tick, mode: req.mode, t_ms: tick * 1000 / spec.tick_rate, text: fields.lines.map(l => l.text).join("\n") };
      }
      case "layout":
        if (!layout) throw new RequestError("layout unavailable", "unsupported");
        return { ...layout(state), tick };
      default: {
        const dump = canonical({ tick, held: [...previous].sort(), game: snapshot(state) });
        return req.op === "state_dump" ? { tick, dump } : { tick, hash: createHash("sha256").update(dump).digest("hex") };
      }
    }
  };

  const lines = createInterface({ input: process.stdin, crlfDelay: Infinity });
  for await (const line of lines) {
    let id = null, req, response;
    try {
      try { req = JSON.parse(line); } catch { throw new RequestError("invalid JSON"); }
      requireField(Number.isSafeInteger(req?.id) && req.id >= 0 && typeof req.op === "string", "invalid request");
      id = req.id;
      response = { id, ok: await dispatch(req) };
    } catch (error) {
      response = { id, error: { code: error instanceof RequestError ? error.code : "internal", message: error.message } };
    }
    reply(JSON.stringify(response) + "\n");
    if (req?.op === "quit" && response.ok) {
      lines.close();
      process.stdin.destroy();
      return;
    }
  }
}
