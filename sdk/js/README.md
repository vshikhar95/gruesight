# JavaScript game adapter

Use Node 18 or later and a game with a deterministic logic frame that can run without a browser. The starter ships inside the Gruesight binary. Install it from the game directory with `gruesight init-js .`. It adds a config, a vendored SDK and an editable adapter. Existing files with different contents cause a refusal before installation. Commit the adapter and SDK alongside the game and ignore the run directory (`/runs/` by default).

Bind the following hooks in `gruesight-adapter.mjs`. The example binds all four in 23 lines.

| Hook | Game author's part |
| --- | --- |
| `hello` | Name the build, screen size, tick rate, buttons and observable events. Map completion to a game event emitted by the victory condition. |
| `reset(request, emit)` | Construct and return fresh state from the start, settings and game seed. Include the state of any RNG. Optionally emit opening events. |
| `frame(state, held, previous, emit)` | Advance the actual game one tick. The two sets contain controller buttons now and last tick. Treat them as read-only. Emit game events with `emit(kind, data)` at the moment they occur. |
| `observe(state, mode)` | Return the actual rendered screen text, or a perception object with individually sourced `lines`, HUD, visible entities and sounds. Keep this hook pure. |

The SDK runs the stdio protocol, timestamps events, maintains input edges across requests and hashes the tick, held buttons and canonical game state. The default state representation is a JSON tree of plain objects, arrays, finite numbers, booleans, strings and null. For classes, typed arrays, cyclic engine objects or non-enumerable state, provide `snapshot(state)` returning a complete plain-data simulation snapshot. A JS object can also have symbol keys or private state. Include those explicitly in the snapshot if they affect gameplay. For a rich visual game, provide `layout(state)` to enable sprite and text layout checks. Keep module initialization quiet on stdout before calling `serve`. Runtime game diagnostics go to stderr.

Run `gruesight lint .`, then `gruesight lint . --stress`. Let a fresh player use `look`, `help` and the controller on a blind, strict run. Score the resulting game event with `gruesight score RUN --goal won`. A playtester's report can also cite the tick of a problem in `gruesight project RUN gameplay`.

## Signal Crossing

`gruesight init-js /tmp/signal-crossing --example` installs a complete platformer. A person can play by running `python3 -m http.server --bind 127.0.0.1 --directory /tmp/signal-crossing 8024` and opening [the game](http://127.0.0.1:8024/?seed=17). Use the arrow keys and Space. For the agent, run `gruesight session /tmp/signal-crossing --seed 17 --strict`. Both call the same `update`, sample the same buttons at 8 Hz and show the same `screen`. The human HUD includes water bounds, relative directions, the lantern state and the fall count.

Each layout has a beacon, a lantern and a water crossing. A fall resets the player and drops the lantern. Collecting it is an intermediate event. Returning it lights the beacon and completes the game. The game selects orientation, water position and gap width from the seed at reset. It uses no runtime RNG, audio, assets or saved state. The adapter omits layout and individual sprite boxes. This example exercises controller timing and completion. Its traces support gameplay checks and scoring. Visual staging, sprite geometry, occlusion and audio quality need richer adapters.

[Planner and executor experiment](https://github.com/vshikhar95/gruesight-experiments/tree/main/experiments/controller-practice)
