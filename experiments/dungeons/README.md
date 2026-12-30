# Which players find the way out of a Brogue dungeon?

Several models and a person play the same dungeons with the same goal and the same limit. The game says who got there. The runs then go to a playtest review.

**Status, 2026-12-30:** being built. Nothing is scored yet, and the rules below can change until the first scored game.

## Rules

- **Goal:** arrive on level 2 alive. The game reports the level, so no model judges it. Falling into a chasm counts, because it leads to level 2.
- **Limit:** 600 key presses, however many a player puts in one step. A script with no model (`script` below) needed 43 to 443 keys in the 11 of 12 practice dungeons it finished.
- **Dungeons:** 20000 to 20009, which nobody has looked at. Dungeon 500 is played too and reported on its own: a person's recorded game exists for it, and the rules and texts were tried out on it.
- **One game** per player and dungeon. A game the player couldn't finish because its server or program failed is played again. Any other game counts, however it ended.

| Player | How it plays | What it remembers |
|---|---|---|
| DeepSeek V4.1 Flash, Particle-1 | playtrace's built-in player; any number of keys in a step | its last 8 steps |
| Haiku 5.5 | Claude Code, started by playtrace; any number of keys in a step | the whole game |
| Nemotron 3.5 Decision 8B | `playtrace autoplay`: picks one key at a time, writes nothing | the last 4 changes on the screen |
| `script` | no model: walks to the nearest unexplored place, fights what it meets, takes the stairs once it sees them | - |
| A person | the game's own window (`adapters/brogue/playtrace/record.py`) | the whole game |

- **The person** plays 20000, 20001 and 20002, each once and without having seen it. Only first tries count. Their game in dungeon 500 was a third try and had no limit, so the results show it but don't count it.
- The person sees the game's screen and the models get our text. So this isn't a test of text against screenshots; that one is in [`../text-vs-screenshot`](../text-vs-screenshot/README.md).
- Haiku's result is for Haiku inside Claude Code, which brings its own instructions and memory. The other language models share one player, so they can be compared directly.
- With 10 dungeons, only large differences mean anything. With 3 games, the person's result is an example, not a rate.

## Run it

```bash
playtrace adapter fetch brogue
python3 experiments/dungeons/dungeons.py run games/brogue OUT --player script --seeds 500-503
NVIDIA_API_KEY=... python3 experiments/dungeons/dungeons.py run games/brogue OUT --player decide --policy nemotron --seeds 500-503
OPENROUTER_API_KEY=... python3 experiments/dungeons/dungeons.py run games/brogue OUT --player builtin --model particle-ai/particle-1:free --seeds 500-503
python3 experiments/dungeons/dungeons.py run games/brogue OUT --player claude --model haiku --seeds 500-503   # Claude Code, signed in on this machine
python3 experiments/dungeons/dungeons.py person games/brogue OUT games/brogue/runs/RUN --try 1                # after record.py
python3 experiments/dungeons/dungeons.py score OUT
python3 experiments/dungeons/dungeons.py review games/brogue OUT DEST
```

`run` keeps finished games and goes on where it stopped. A paid model also needs `--max-usd` and `--max-game-usd`. Practice uses dungeons 500 to 599.

`review` copies each run's folder to DEST and adds two files: `result.json` (goal, limit, how the game ended, the game's build) and `steps.jsonl` (each step with the player's words, its keys, what happened, and the text a model gets at that point).
