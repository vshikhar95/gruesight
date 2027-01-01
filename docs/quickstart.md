# Quickstart

You need Rust 1.97.1 or newer and git, on macOS or Linux.

```bash
cargo build --release
```

`target/release/gruesight doctor` lists what your machine has and lacks for each game adapter and optional tool, and how to fix it. It changes nothing.

**1. A complete example game locally.** With Node 18+ installed, generate the bundled JavaScript example game, verify its adapter, and play a run:

```bash
target/release/gruesight init-js /tmp/signal-crossing --example
target/release/gruesight lint /tmp/signal-crossing
target/release/gruesight new /tmp/signal-crossing --seed 17
```

Use the run directory printed by `new` to play a step yourself, or hand the run to an [Ollama](https://ollama.com) model or a free OpenRouter model (with `OPENROUTER_API_KEY` set):

```bash
target/release/gruesight act <run-dir> hold right 5
target/release/gruesight play --run <run-dir> --provider local --model qwen3-coder:30b --max-acts 20
target/release/gruesight play --run <run-dir> --provider openrouter --model nvidia/nemotron-3.5-lightning:free --max-acts 20
target/release/gruesight replay <run-dir>
target/release/gruesight view <run-dir>
```

You can also connect Claude Code, Codex, or any MCP client to the same run via `gruesight mcp --run <run-dir>`.

**API keys.** `gruesight play` reads API keys from process environment variables only (`OPENROUTER_API_KEY`, `NVIDIA_API_KEY`, `OPENAI_API_KEY`, `ANTHROPIC_API_KEY`, `GEMINI_API_KEY`, or a custom uppercase name via `--api-key-env VAR`) and does not auto-load `.env` files. Export the key in your shell (`export OPENROUTER_API_KEY=...`), or inject it from your OS keychain / secret manager (for example `op run -- gruesight play ...` or `OPENROUTER_API_KEY=$(security find-generic-password -w -s openrouter) gruesight play ...`) to avoid putting keys in shell history.

**2. A real game.** SDLPoP is an open-source port of Prince of Persia. It needs a C compiler, `pkg-config`, SDL2 and SDL2_image (`brew install pkg-config sdl2 sdl2_image`, or the Ubuntu packages in [adapters/README.md](../adapters/README.md)).

```bash
target/release/gruesight adapter fetch sdlpop       # clones the game at a fixed commit into games/sdlpop, adds our adapter, builds it
target/release/gruesight lint games/sdlpop          # checks the adapter and replays its known-good moves
target/release/gruesight new games/sdlpop --seed 1  # prints `run <dir>` and what the player sees
```

Play it yourself with the run directory that `new` printed, or hand the run to a model:

```bash
target/release/gruesight act <run-dir> hold right 24
target/release/gruesight play --run <run-dir> --provider local --model qwen3-coder:30b --max-acts 20
target/release/gruesight replay <run-dir>           # plays the recording again and checks every state hash
target/release/gruesight view <run-dir>             # opens the run as a page
```

The other games are in [adapters/README.md](../adapters/README.md). Multi-run comparative studies, preregistration, and relay tooling live in the separate `gruesight-experiments` companion repository.

**Known limitation.** The text a player gets should hold only what the screen shows, but three of the five included game adapters still add a few facts in text (and four in JSON) that aren't on screen, such as the distance to a flagpole far off to the right in Mari0. [adapters/README.md](../adapters/README.md#facts-that-are-not-on-screen) lists them. Keep that in mind when you compare these runs with players that see screenshots.
