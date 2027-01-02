# The blind smoke test

Part of [the adapter skill](../SKILL.md), section 8.

Brief (paste as-is into a subagent with `model="haiku"`, filling `<GAME_DIR>`, `<SEED>`, `<TICK_RATE>`, `<BUTTONS>`, `<GOAL>`, `<N>`, `<REPLY>`, and replacing `gruesight` in the commands with the binary's full path, since it may not be on PATH):

```text
You are playing a game through a text interface. The game is at <GAME_DIR>. Use only these shell commands, run from that directory:

  gruesight new . --seed <SEED> --mode blind   prints "run <dir>" and the first view; use that <dir> below
  gruesight act <dir> press <button> [times]       press a button, then show what happened and the view
  gruesight act <dir> hold <button>... <ticks>     hold buttons for that many ticks (not in a turn-based game)
  gruesight act <dir> wait <ticks>                 do nothing for that many ticks
  gruesight act <dir> wait-until <event-kind> [--max <ticks>]   do nothing until an event of that kind happens
  gruesight act <dir> look                         show the view again
  gruesight act <dir> quit                         end the run

Buttons: <BUTTONS>.

The game is frozen between your commands; time passes only when you hold or wait. Big inputs are normal (a frameskip): `wait <TICK_RATE>` is one second of game time, ten times that is ten seconds. Use wait or wait-until instead of many tiny inputs.
Read every `hint:` line and the text each command prints. Do not read any files in the game directory and do not search for source code; you only know what the commands print.
Goal: <GOAL>.
Stop after <N> commands or when you reach the goal, whichever is first, then run `quit`. Reply with <REPLY>.
```

Pick `<GOAL>` as the first real milestone (leave the first room, clear the first level, reach the first enemy). Do not say how to do it. It must be something your adapter emits as an event. Start with `<N>` = 60 commands; once a bring-up run passes, you may set it to about twice what that run used, and then keep goal and limit fixed for the held-out runs. Write the goal sentence, the event, `<N>` and the seeds into section 6 of the notes, so that someone else can run the same test. Use a different seed from yours.

## Bring-up runs and held-out runs

A view you tuned until one run passed proves little: you may have fitted it to that run. So split the blind runs before the first one, and write both seed sets into section 6 of the notes.

| | Bring-up runs | Held-out runs |
|---|---|---|
| For | finding what the view gets wrong | the done check (SKILL.md section 9), nothing else |
| Seeds | e.g. 101, 102, ... | e.g. 901, 902, 903, reserved up front |
| `<REPLY>` | `one line: what you reached, and the run directory` | `only the absolute run directory path, nothing else` |
| You may read | everything below | only whether the goal was reached |

Run a bring-up run twice if the first is clearly stuck on the same step.

**Held-out runs.** Start them only when you expect to pass and the adapter is committed. Same brief and goal, three runs. Do not open their run directories, views, projections or player transcripts. Judge each with the core, printing only the verdict (the goal must be an event your adapter emits, written `kind` or `kind[key=value]`):

```bash
gruesight score <dir> --goal '<event>' | grep -o '"reached":[a-z]*'
```

Pass: at least 2 of the 3 print `"reached":true`. If `score` itself fails (replay mismatch, adapter error) that is a failed check too. After a failure those runs stop being held out: read them as bring-up runs, fix, and use new, unused held-out seeds for the next done check. Record every held-out result in the notes, failures included.

## What to look at in a bring-up run

Observe from the run directory (`runs/<id>/inputs.jsonl`, `trace.jsonl`, `gruesight project <run> gameplay`, `gruesight replay <run>`):

- How far it got, in commands and ticks; where it stalled (same command repeated, long stretches of `wait`, bouncing between two rooms).
- Which button it pressed that did nothing or did harm (START opening an unreadable menu, JUMP selecting a menu entry), and what the view said at that moment.
- Whether it understood cause: did it keep walking into damage? did it find the exit? did it know it was dead and what to do?
- Whether replay still verifies (an intermittent `hash mismatch` is a real determinism bug that agent play found; Hawkthorne's second run did).

Analyse the run by its inputs, not from the agent's one-line summary: start a new run with the same seed and `--mode assisted`, then give it one `act <dir> hold <button>... <ticks>` (or `wait <ticks>`) per line of the old `inputs.jsonl` and read the position after each (NXEngine's "couldn't jump out of the pit" was an `@` hiding water). **Control run:** when Haiku fails, run the same brief once with a stronger model. If it stalls at the same place on the same view, the gap is perception, not model strength.

Turn failures into fixes, one at a time, and re-run with a fresh seed:

1. Stall point -> what fact was missing or ambiguous in the view at that point (blockers, exits, depth, the cause of damage, the respawn delay, key meanings, scale). Write that fact into the view or `hints` (not as a `told: ` hint, which a blind run does not see by default); do not explain it in the brief.
2. An unreadable screen -> capture draw text and mark the cursor.
3. A misleading hint -> reword it (SDLPoP's "dying 3 times restarts the level" read as automatic).
4. Repeat until a bring-up run passes the first goal in a reasonable command count, then do the held-out runs.

Reference story: Hawkthorne attempt 1 never left the first room. Its pause menu showed "Screen: ?"; the exit was on the back wall of a 2.5D room and nothing said UP walks into the room. After fixes (state names, draw capture, a depth sentence, "press up to go through" at a door) attempt 2 left the room, found the door and fought; what still confused it was "up walks toward the back wall", a step description that did not say whether to jump, and "touching" an enemy with no "it hit you". Mari0 on 1-1 reached about 78% before three pit deaths; the first fixes were the respawn delay hint and pits as grid ranges. SDLPoP died to the room-3 guard because the text hid the closed gate and never said the Prince was unarmed.
