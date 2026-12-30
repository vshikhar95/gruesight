# Overview: how playtrace works

playtrace lets a language model play a real game as text, records every step, and can play the recording again to prove it is what happened. On top of that it runs experiments, such as "which of these two models gets further?".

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
  db -- "replay, view, score" --> check["Checked replay,<br/>web page, results"]
```

1. The **player** sees the screen as text and answers with a controller input, such as `hold right 24`.
2. The **adapter** presses those buttons in the real game for 24 **ticks** (game frames) and describes the new screen. The game stands still while the player thinks, so a slow model is not punished.
3. playtrace stores the step with a **state hash**, a fingerprint of the game's state. `playtrace replay` presses the same buttons again and compares the fingerprints. If one differs, the recording is not trusted.

## One experiment

```mermaid
flowchart LR
  plan["Manifest<br/>the plan: groups to compare,<br/>number of runs, model"]
  freeze["Freeze<br/>plan and code are locked"]
  relay["Relay<br/>starts one isolated player per run"]
  ledger["Ledger<br/>one checked row per run"]
  seal["Seal<br/>results are locked"]
  out["Analysis, results page, MLflow"]
  plan --> freeze --> relay --> ledger --> seal --> out
  ledger -- "next run" --> relay
```

- Each group in the comparison is an **arm**, for example one model and another. Optional extras can be compared the same way, such as letting a player keep notes from one run to the next; they are off unless the plan turns them on.
- Every run starts from the same **checkpoint**, a saved point in the game.
- After each run the relay checks its replay and what the player did. A player that used anything but the game tools gets an invalid row.
- An **exploratory** experiment skips the freeze. It can be sealed, but it is never analysed as a result.

## Where things are

| You want to | Look at |
|---|---|
| Try it in a few minutes | [the quickstart](quickstart.md), and `playtrace doctor` if something is missing |
| Play or fetch a real game | [adapters/README.md](../adapters/README.md) |
| Connect your own game | [PROTOCOL.md](../PROTOCOL.md), the kits in `sdk/`, and the skill in `skills/write-playtrace-adapter/` |
| Look up a command | [reference.md](reference.md) |
| Plan an experiment | [experiment-howto.md](experiment-howto.md) |
| Look up a word | [GLOSSARY.md](../GLOSSARY.md) |
| Know why it is built this way | [base-layer-design.md](base-layer-design.md) section 12 and [base-layer-rulings.md](base-layer-rulings.md) |
| See how the text compares with screenshots | [the Brogue report](../reports/brogue-text-vs-screenshot-2026-12-29/README.md) |
| Know the research question | [memory-ladder.md](memory-ladder.md) |

In the code: `src/` is the `playtrace` program (Rust). `scripts/stage_c/` is the experiment layer: the relay is a shell script, the rest is Python. `players/` starts each kind of player with nothing but the game tools. `adapters/` holds our files for each game, never the game itself. The other files in `docs/` are dated design notes, kept for their reasons; some describe plans that changed.
