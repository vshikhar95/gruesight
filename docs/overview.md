# Overview: how playtrace works

playtrace lets a language model play a real game as text, records every step, and can play the recording again to prove it is what happened.

## One run

```mermaid
flowchart LR
  player["Player<br/>Claude, Codex, a free or local model,<br/>or you"]
  tools["Player tools<br/>step, look, help, note tools"]
  engine["playtrace<br/>holds the run, one step at a time"]
  adapter["Adapter<br/>a small program per game"]
  game["The game<br/>unchanged"]
  db[("Database<br/>steps, events, state hashes,<br/>model turns, notes")]
  player -- "hold right 24" --> tools --> engine
  engine -- "buttons for 24 ticks" --> adapter --> game
  adapter -- "what is on screen, as text" --> engine
  engine --> db
  db -- "replay, view, score" --> check["Checked replay,<br/>web page, score"]
```

1. The **player** sees the screen as text and answers with a controller input, such as `hold right 24`.
2. The **adapter** presses those buttons in the real game for 24 **ticks** (game frames) and describes the new screen. The game stands still while the player thinks, so a slow model is not punished.
3. playtrace stores the step with a **state hash**, a fingerprint of the game's state. `playtrace replay` presses the same buttons again and compares the fingerprints. If one differs, the recording is not trusted.

## Multi-run experiments

`playtrace` focuses on single-run mechanism and verification: stepping, deterministic replay, `fork` from a shared checkpoint, per-run config enforcement, MCP and built-in API players, HTML viewing, and structured `--json` outputs (`config check`, `run-counts`, `version`, `export`). Multi-run study plans, preregistration freezes, isolated player relays, and comparative reports live in a separate companion repository (`playtrace-experiments`) that invokes `playtrace` as a CLI tool.

## Where things are

| You want to | Look at |
|---|---|
| Try it in a few minutes | [the quickstart](quickstart.md), and `playtrace doctor` if something is missing |
| Play or fetch a real game | [adapters/README.md](../adapters/README.md) |
| Connect your own game | [PROTOCOL.md](../PROTOCOL.md), the kits in `sdk/`, and the skill in `skills/write-playtrace-adapter/` |
| Look up a command | [reference.md](reference.md) |
| Look up a word | [GLOSSARY.md](../GLOSSARY.md) |
| Review a game from recorded playtests | [judges/README.md](../judges/README.md) |
| Know how the code is structured | [architecture.md](architecture.md) |

In the code: `src/` is the `playtrace` program (Rust). `adapters/` holds our files for each game, never the game itself. `sdk/` holds the JavaScript, Lua, and C adapter kits. `judges/` holds the multi-role playtest reviewer. See [architecture.md](architecture.md) for the module map and core invariants.
