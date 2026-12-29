// SPDX-License-Identifier: Apache-2.0
import { serve } from "./playtrace-sdk.mjs";
import { newGame, update, screen, objective, tickRate, width } from "./game.mjs";

await serve({
  hello: {
    game: "Signal Crossing", game_version: "1", tick_rate: tickRate, screen: { w: width, h: 4 },
    buttons: ["left", "right", "jump"], continuous_starts: ["default"],
    event_kinds: [
      { kind: "fall", description: "fell into the water", standard: "fail", fields: {} },
      { kind: "collected", description: "picked up the lantern", fields: {} },
      { kind: "lit", description: "lit the beacon", standard: "success", fields: { challenge: "completed objective" } },
    ],
  },
  reset: ({ seed }) => newGame(seed),
  frame(state, held, previous, emit) {
    const event = update(state, held, previous);
    if (event) emit(event, event === "lit" ? { challenge: "light the beacon" } : {});
  },
  observe(state) {
    return { lines: screen(state).split("\n").map(text => ({ source: "game", text })),
      ui: { objective: objective(state), sources: { objective: "game" } } };
  },
});
