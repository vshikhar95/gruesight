# Playtest review

`judges/playtest.py` reads several recorded runs of one game and writes a list of the game's problems, each with the picture that shows it. Reviewers in different roles (`judges/playtest_roles.toml`: game director, game and level designer, interface designer, and one that looks for signs of fun) look at the same runs. It works for any game with an adapter and `[renderer] frames`.

```bash
PLAYTRACE=target/release/playtrace OPENROUTER_API_KEY=... python3 judges/playtest.py brogue.toml out/
```

The output is `review.html` (read this), `review.json`, `runs.md` (what the reviewers read) and `pictures/`. The head of `judges/playtest.py` lists every setting:

```toml
game = "../games/brogue"
goal = "Find the stairs down on level 1 and arrive on level 2 alive."
not_playable = "Items can be picked up but not used."   # what the adapter leaves out
[[runs]]
dir = "../games/brogue/runs/20261229T163203Z-s500"
player = "person"
[[runs]]
dir = "../games/brogue/runs/20261229T154042Z-s500"
player = "AI model, given text"
limit = "30 steps"
[reviewer]
url = "https://openrouter.ai/api/v1"
key_env = "OPENROUTER_API_KEY"
model = "a model that takes images"
[checker]
url = "https://openrouter.ai/api/v1"
key_env = "OPENROUTER_API_KEY"
model = "another one"
```

To ask Claude Code on your own machine instead, with the login it already has, write `cli = "claude"` and `model = "sonnet"` in place of `url`, `key_env` and `model`. It gets no tools and none of your settings.

## How it works

1. **Replay.** Each run is replayed on the game as it is now and compared with its recorded hashes. If one differs, the review stops, because its pictures would show another game.
2. **What happened.** The buttons, the events and each new line of the game's own text, at every change of input. Text by the adapter's author is left out, and so is the player's reasoning.
3. **Pictures.** The game's real screen at the start, the end, each new place, and each failure with the two moments before it. Then each reviewer names more moments that it wants to see. A review covers the picture even when the player only got text.
4. **Findings.** Each one names the pictures that show it and puts the problem with the game, the adapter or the player. A finding that names no picture the reviewer saw is dropped, and the report says how many were.
5. **Check.** The checker sees one finding, its pictures, the text a player got there and the whole log of those runs, and tries to disprove it. Rejected findings stay in the report, at the end.

Use runs of the same start, with a person and with models. What happens to every player says something about the game; what happens to one may only say something about that player.

## What it can't tell

- The reviewers are models and nobody has measured how often they are right. Treat the list as places to look.
- The fun reviewer looks for signs of fun (real choices, tension, relief). A model feels none of it, so it gives no score.
- They see still pictures: not movement, not how the controls feel, and no sound.
- A handful of runs shows what can happen, not how often.
- A finished game may do on purpose what a reviewer calls a problem. Each finding says how it may be deliberate.
- The pictures are sent to the model's provider.

`playtrace judge` is something else: it scores one run on one aspect from 1 to 5.
