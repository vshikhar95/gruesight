# Gruesight adapter: Brogue CE

Drives Brogue CE through the gruesight protocol without editing or copying any of its code. Players get every command that plays the game: moving, items, aiming, looking around, auto-explore, travel to stairs, resting and the help pages.

## How it works

| Subsystem | Coupling | What the adapter does |
|---|---|---|
| Main loop | `rogueMain()` blocks and asks for a key when it wants one (`nextKeyOrMouseEvent`) | runs the game on its own thread; the two threads take strict turns, so only one ever runs |
| Input | one key per request | one tick is one key. No button held: nothing is sent and no game time passes. A held button is sent once per tick. If several are held, the first in the list counts |
| Time | animations and pauses go through `pauseForMilliseconds` | returns at once |
| Randomness | seeded generator, state private to `Math.c` | seed = run seed + 1 (0 would mean "from the clock"); the dump holds the seed and the number of draws |
| Rendering | `plotChar` and `tiles.c`, software renderer on SDL's dummy display | records each plotted glyph; a 1600x1000 picture is made only when `render.py` asks |
| Files | saves and recordings go to the working folder | a private temp folder, removed at exit; `bin/` is read from the snapshot |
| Entry point | `main()` picks the console | compiled with `-Dmain=brogue_main -DsdlConsole=pt_console` (`main.c` only) |

- The text comes from what the player knows: seen squares from the live map, the rest from the game's own memory of them (`rememberedTerrain` and so on). Messages, the sidebar and question boxes are read off the plotted screen.
- `yes` and `no` do something only while the game asks or its cursor is on the map. While it asks, moves and commands do nothing, so a stray key can't answer a question.
- `letter_a` to `letter_z` pick a line of a list or type a name. On the map they do nothing: each command has its own button.
- One key can take many turns: `explore`, `travel_down`, `travel_up` and `rest_until_better` stop by themselves when something comes into view. The first press of explore or travel only marks the way, as in the game. `explore` also fights what stands next to you.
- When the game's cursor is out (aiming, `look`, a marked route), a line of the text says where it is and what the next key does. The game's own description of the thing under it, such as a creature's chance to hit, arrives as "On screen, over the map".
- Events: `depth`, `health`, `death` and `creature_seen`. The last one comes when more creatures of a kind are in view than one key before (or than on arrival at a level); objects such as totems don't count. Creatures are counted by kind because the game gives them no lasting name.
- Left out on purpose: autopilot (it plays by itself), the seed display and easy mode, quit, save, load and new game, and the switches that only change how the picture looks. Running with Shift and the mouse are missing too; `travel`, `look` + `yes`, and holding a direction do their work.

## Playing it yourself

`python3 gruesight/record.py --seed 500`, run in the fetched game folder, opens the game in a window. When you close it, your keys become an ordinary run that `replay`, `view` and the other commands read like a model's.

- You use the game's own keys and have the same commands as a model. The mouse does nothing. One key is one tick; a model's step can hold many keys, so compare keys, not steps.
- Games recorded before 2026-12-30 had only moving, resting, searching, yes and no. Don't compare them with later ones.
- `--config FILE` gives you the goal and limits a model's run has (`[store] goal`, `lose`, `tick_budget`; not `step_budget`, a person has no steps). The window closes when the run is over, and `run_end` in the run's `trace.jsonl` says why, as for a model.
- The window mode (`run.sh --live`) sends keys to the game through the same function as a model's run. `record.py` hands each key to a `gruesight session` as you press it, runs `gruesight replay` at the end, and compares the state hashes with the live game.
- The run folder also gets `human.json` (who played) and `live.jsonl` (keys and hashes as they happened).
- `--keys LETTERS` plays without a window, for tests.

## Not supported

| Part | Reason | What would unblock it |
|---|---|---|
| Play after death or victory | the game goes to its high scores and title | nothing needed: the run is over, later ticks do nothing |
| `layout`, `entities`, contact sheets | not written; layout checks are skipped | screen boxes are easy, the map is a fixed grid |

## Checked (2026-12-29, Linux x86-64 and macOS on Apple silicon)

- `lint`, `lint --stress` and `lint --probes` pass; the move checks cover walking, searching, a question refused and accepted, changing level and, since 2026-12-30, auto-explore, a thrown dart, a scroll and travel to the stairs.
- Which squares the adapter calls blocked was compared with the game over 12 walks: 1,850 moves, no disagreement.
- Solid things that act when you walk into them (a bloodwort pod heals, a lever is pulled) are `*` on the map and are listed with their distance. Before 2026-12-30 the text called them blocked.
- The text of 8 positions and their pictures are identical on both systems. On macOS the pictures first came out at the wrong size (Homebrew's SDL2 runs on SDL3), so the adapter now refuses to save one that isn't 1600x1000 or is only partly drawn.
- A person's games of up to 483 keys, played in the window on macOS, replay with the same state hashes.
