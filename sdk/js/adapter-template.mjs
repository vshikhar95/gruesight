// SPDX-License-Identifier: Apache-2.0
import { serve } from "./playtrace-sdk.mjs";
import { newGame, update, screen } from "./game.mjs";

// Bind these hooks to the same simulation, controls and screen as the human game.
await serve({
  hello: {
    game: "my-game", game_version: "1", tick_rate: 60, screen: { w: 320, h: 180 },
    buttons: ["left", "right", "jump"],
    event_kinds: [{ kind: "won", standard: "success", description: "finished the game", fields: { challenge: "objective" } }],
  },
  reset: ({ seed }) => newGame(seed),
  frame(state, held, previous, emit) {
    const outcome = update(state, held, previous);
    if (outcome === "won") emit("won", { challenge: "finish" });
  },
  observe: screen,
  // For engine objects, add snapshot: state => ({ ...all simulation fields, including RNG... }).
});
