# Quickstart

You need Rust 1.97.1 or newer, [uv](https://docs.astral.sh/uv/) and git, on macOS or Linux.

```bash
cargo build --release
make venv
```

`target/release/playtrace doctor` lists what your machine has and lacks for each part (experiments, AI players, each game) and how to fix it. It changes nothing.

**1. A whole experiment on the mock game.** No model, key or cost, and about 15 seconds:

```bash
experiments/quickstart/quickstart.sh --out /tmp/playtrace-quickstart
```

It shows how an experiment works from start to finish. The example question is whether notes from an earlier run help (notes are an optional extra, used here because they make a small example). There are three short runs: one player without notes, one that writes notes, and one that starts with those notes. The script makes a **checkpoint** (the run every player starts from) and a **manifest** (the plan, `experiment.toml`). The **relay** then plays each run, replays it to check it, and records it in the **ledger**. At the end the experiment is **sealed**, which means complete and locked:

```text
run  arm    role    status   steps ticks deaths notes read
  1  notes  writer  ok           6    30      0          0
  2  notes  reader  ok           6    30      0          2
  3  none   reader  ok           6    30      0          0
experiment: complete
```

The last lines name the results page, which you can open in a browser. The player here is a script with fixed moves, so the numbers mean nothing yet. To let a model play the same plan (into a new folder), use an [Ollama](https://ollama.com) model that can call tools, or a free OpenRouter model with your `OPENROUTER_API_KEY` set:

```bash
experiments/quickstart/quickstart.sh --player local:qwen3-coder:30b
experiments/quickstart/quickstart.sh --player openrouter:nvidia/nemotron-3.5-lightning:free
```

If the writing model leaves fewer than two notes, the relay plays that run once more, so you may see four rows.

**2. A real game.** SDLPoP is an open-source port of Prince of Persia. It needs a C compiler, `pkg-config`, SDL2 and SDL2_image (`brew install pkg-config sdl2 sdl2_image`, or the Ubuntu packages in [adapters/README.md](../adapters/README.md)).

```bash
target/release/playtrace adapter fetch sdlpop       # clones the game at a fixed commit into games/sdlpop, adds our adapter, builds it
target/release/playtrace lint games/sdlpop          # checks the adapter and replays its known-good moves
target/release/playtrace new games/sdlpop --seed 1  # prints `run <dir>` and what the player sees
```

Play it yourself with the run directory that `new` printed, or hand the run to a model:

```bash
target/release/playtrace act <run-dir> hold right 24
target/release/playtrace play --run <run-dir> --provider local --model qwen3-coder:30b --max-acts 20
target/release/playtrace replay <run-dir>           # plays the recording again and checks every state hash
target/release/playtrace view <run-dir>             # opens the run as a page
```

The other games are in [adapters/README.md](../adapters/README.md). To plan your own experiment, read [experiment-howto.md](experiment-howto.md).

**Known limitation.** The text a player gets should hold only what the screen shows, but three of the five included game adapters still add a few facts in text (and four in JSON) that aren't on screen, such as the distance to a flagpole far off to the right in Mari0. [adapters/README.md](../adapters/README.md#facts-that-are-not-on-screen) lists them. Keep that in mind when you compare these runs with players that see screenshots.
