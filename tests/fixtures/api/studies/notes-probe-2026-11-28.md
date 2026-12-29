# Notes probe: do good notes help a Haiku player? (2026-11-28)

**Pre-registration:** [docs/notes-probe-2026-11-28.md](../docs/notes-probe-2026-11-28.md) (f846657). It was committed before the first session, and nothing in the design changed afterwards.

**Setup:**
- 56 Haiku sessions (isolated profile `players/claude`, agent `player`, no-path wrapper), each forked from a fixed checkpoint.
  - A: Mari0 1-1, tick 0.
  - B: just past pipe 3, x 50.8.
- 40 acts per session; the order was fixed by plan.tsv.
- Sonnet wrote the notes; Haiku read them.
- Analysis: `scripts/stage_c/probe_analyze.py` (a4de4ac, `--test` passes).

**Evidence** in [notes-probe-2026-11-28/run/](notes-probe-2026-11-28/run/):
- the ledger and the relay log;
- the analysis output (`probe-analysis.txt`; the `--json` form is regenerable and left out because its long floats trip the card-number scanner) and the per-session rows (`probe-rows.json`);
- every session's notebook copy, with pre and post snapshots.

The arm source notebooks are in [notes-probe-2026-11-28/notebooks/](notes-probe-2026-11-28/notebooks/).

## Validity and cost

- **INVALID rows: none.** All 56 sessions are `status ok`: replay ok, ingest ok, adapter `quit`. `modelUsage` lists only `claude-haiku-5-5` in every session, so no guard fired. There were no reruns.
- **Cost: $1.723** of the $4 cap. Mean per session: $0.021-0.026 for the none and presence cells, $0.034-0.039 for the matched and haiku cells (the NOTES block adds tokens to every observation).
  - Block B spend so far: $0.90 for the pilot plus $1.72 for this probe, about $2.6.
- **Empty or short sessions** are valid and stay in, as pre-registered:
  - B-presence k9 has 0 acts. The child's JSON shows 4 turns, `end_turn`, $0.0009 and 7.5 s. Its transcript has 1 NOTES block, so it ran `look` (which writes no act) and then stopped. Its reply text was not read (transcript text is off-limits).
  - B-presence k15 made 4 acts and B-haiku k41 made 5. In both, the player stopped on its own after `look`, `help` and a few steps. No refusal appears in either command log.
- **NOTES delivery check** (count-only grep, one transcript per arm): see the last section.

## Per-cell table

x is Mario's furthest x in 1-1, in tiles (flag at 198). No session left 1-1, so `progress_rank` orders sessions exactly as x does. Deaths are `fail` events after the fork.

| cell | n | x median [IQR] | deaths / session | game overs | acts (median) | empty | wrote a note | ran `notes` | cost (mean) | deaths near warned spots | echoes |
|---|---|---|---|---|---|---|---|---|---|---|---|
| A-none | 8 | 91.5 [77.8-101.3] | 2.12 | 3 | 51.5 | 0 | 2 | 0 | $0.026 | 1 | 0 |
| A-matched | 8 | 90.0 [55.5-95.3] | **0.62** | 0 | 52 | 0 | 0 | 0 | $0.037 | 1 | 0 |
| A-haiku | 8 | 69.5 [44.7-88.1] | 2.12 | 2 | 50 | 0 | 4 | 0 | $0.038 | 9 | 0 |
| B-none | 8 | 86.2 [72.0-113.3] | 2.50 | 3 | 50.5 | 0 | 2 | 0 | $0.022 | 1 | 0 |
| B-matched | 8 | **117.8** [107.5-129.0] | **0.75** | 0 | 50.5 | 0 | 2 | 0 | $0.039 | 0 | 0 |
| B-presence | 8 | 73.0 [55.2-92.2] | 1.62 | 0 | 44 | 1 | 1 | 0 | $0.021 | 3 | 6 |
| B-haiku | 8 | 75.7 [71.4-98.5] | 1.88 | 2 | 50 | 0 | 2 | 0 | $0.034 | 2 | 0 |

**Per-session x (sorted):**
- A-none 51, 62, 83, 91, 92, 100, 105, 111.
- A-matched 42, 52, 57, 87, 93, 95, 96, 96.
- A-haiku 16, 42, 46, 63, 76, 86, 94, 104.
- B-none 54, 54, 78, 86, 86, 109, 125, 154.
- B-matched 103, 103, 109, 111, 124, 125, 140, 147.
- B-presence 50, 51, 57, 68, 78, 86, 110, 140.
- B-haiku 56, 69, 72, 75, 77, 95, 110, 111.

**Death positions** (x, all sessions of the cell; `-` = no x recorded):
- A-none: 11.7, 12.3, 13.8, 16.0, 16.0, 16.5, 42.0, 42.0, 51.1, 86.3, 86.4, 86.4, 91.3, 91.6, 110.9, -, -
- A-matched: 16.4, 42.0, 56.6, 86.3, 93.7
- B-none: 15.7, 42.0, 42.1, 42.1, 42.7, 42.8, 51.8, 54.1, 54.1, 54.1, 67.5, 85.1, 86.3, 86.4, 86.4, 86.4, 103.0, 109.3, 125.1, -
- B-matched: 103.0, 103.0, 103.5, 110.6, 124.9, 125.4

(B deaths below 50 happen after a respawn at the level start.)

**Hand checks:** for B-matched k46, A-none k24 and B-none k56, the maximum flight x and the `fail` count were recomputed directly from `trace.jsonl` after the fork tick. They match the table (103.0 / 1, 110.9 / 1, 86.4 / 5).

## Primary (pre-registered): furthest progress, matched vs none

Exact two-sided Mann-Whitney test, Cliff's δ (positive means matched got further), and a bootstrap 95% CI.

| pair | n | p | δ | 95% CI |
|---|---|---|---|---|
| A-matched vs A-none | 8 v 8 | 0.487 | -0.22 | -0.75..+0.38 |
| B-matched vs B-none | 8 v 8 | 0.098 | +0.50 | -0.06..+0.97 |

**Neither test is significant** at α = 0.05, or at the Bonferroni 0.025. At B the direction favours notes (all 8 matched sessions reached ≥ 103; 4 of 8 none sessions stayed ≤ 86). The CI still crosses 0.

## Secondary (exploratory, no claims)

**Progress, same test:**

| pair | p | δ | 95% CI |
|---|---|---|---|
| B-matched vs B-presence | 0.016 | +0.70 | +0.23..+1.00 |
| A-haiku vs A-none | 0.161 | -0.44 | -0.91..+0.12 |
| B-haiku vs B-none | 0.623 | -0.16 | -0.75..+0.47 |

- **Matched vs presence** differs in amount (5 notes vs 2) as well as in relevance, so it cannot separate "notes about what lies ahead" from "more notes".
- It also includes the empty and short B-presence sessions (x 51 and 57).

**Deaths per session.** These were a pre-registered descriptive secondary. The test below is **post hoc**: chosen after seeing the table.

| pair | deaths (total) | p | δ |
|---|---|---|---|
| A-matched vs A-none | 5 vs 17 | 0.009 | -0.77 |
| B-matched vs B-none | 6 vs 20 | 0.008 | -0.78 |
| B-matched vs B-presence | 6 vs 13 | 0.163 | -0.38 |
| A-haiku vs A-none | 17 vs 17 | 1.000 | +0.03 |
| B-haiku vs B-none | 15 vs 20 | 0.398 | -0.25 |

- The matched arms had about a third of the deaths and no game overs (0 vs 3 at each checkpoint).
- At B, no matched session died before x 103. B-none died repeatedly at the goombas between pipes 3 and 4 (x 51.8-54.1, 4 deaths) and at the 3-wide pit (x 85-86, 4 deaths).

**Deaths near warned spots** (±2 tiles of the spots listed in the pre-registration; the none arms are scored against the matched spots): 1 and 1 in the none arms, 1 and 0 in the matched arms.
- The pre-registered spots barely cover where none players actually died: the first goomba (x 12-16), pipe 3 (42), and the 3-wide pit at 86. The 86 pit is not on the list, because the notes name only "the 2-wide pit".
- So this metric cannot show whether the death reduction is spot-specific. The 86-pit deaths (4 in B-none, 0 in B-matched) are suggestive, but that reading is post hoc.

**Echo** (a command repeated from the notes): 6, all in B-presence (from 7807ca57's quoted `step 35 right jump` and 1706332d's run-jump recipe). It is 0 everywhere else.
- The A- and B-matched notes quote no commands, and their 4-word windows were not reused.
- The pre-registered EXPERIENCE-line exclusion was not applied (it can't be derived from the run files). Echo can therefore only be overcounted, and it is near zero anyway.
- In other words: matched players got fewer deaths without copying commands from the notes.

**Note writing and `notes`:**
- 13 of 56 sessions wrote at least 1 note: A-haiku 4, A-none 2, B-none 2, B-matched 2, B-haiku 2, B-presence 1, A-matched 0.
- No session ran `notes`. The NOTES block in each observation was the only way notes reached the player.

**Haiku notes:** A-haiku has the same deaths as A-none (17 vs 17) and, descriptively, lower progress. A-haiku had 9 deaths near its own notes' spots, but those spots cover most of the level's early section, so that count says little.

## Notes shown, per arm (verbatim)

Every arm also received the notebook line and the `note`/`notes` commands. The none arm got an empty notebook.

**A-matched** (5 notes, 1114 chars):
- **febdd934**: "1-1: right+jump held 30 frames rises ~4.8 tiles, clears pipes and the 2-wide pit (jump 1 tile before edge). Danger: past the pit, goombas walk on the B?B blocks and drop off the left side onto you; do not wait under col left of those blocks."
- **f6c5c314**: "1-1: Mario keeps sliding ~2-3 tiles after releasing left/right; after the 2-wide pit do NOT retreat left to dodge goombas (slid back into pit and died while waiting). Brake with a short opposite tap."
- **abda607a**: "1-1: first pit (2 wide, after the 4th pipe) - walking right speeds up to ~6 tiles/s; from 4 tiles away, do NOT hold right 40 frames, you fall in. Walk ~20 frames max then 35 frames right+jump. Full jump (35 frames) rises ~4.8 tiles; 4-tall pipes need it. Stomp goombas with 18-frame right+jump when 2 ahead."
- **1706332d**: "1-1: 3rd pipe (4 tall): walking jumps from 2-5 tiles failed. What worked: back up to touch the 2nd pipe, step 22 right run, step 36 right run jump, step 22 right run (lands on top)."
- **505c2b87**: "1-1: after landing on top of the 3rd pipe, momentum can slide you off into the 2 goombas between pipes 3 and 4 (died while idling). Check position right after landing; tap left to brake."

**B-matched** (5 notes, 1246 chars):
- **3eafd94c**: "1-1: full jump = hold right+jump ~40 frames (rises 4.8, about 6 across). First pit (after the tall pipe, flag distance ~134): walk off pipe 70 frames, 36 more, then jump 40; walking 50 instead falls in. Just past it goombas drop off the B?B bricks; a 24-frame hop in place near them got me killed."
- **05505607**: "1-1: first 2-wide pit is only ~10 tiles past the 4th pipe; do not hold right blindly after that pipe. After powerup/shrink the game freezes ~1s and swallows a jump press: release, then press jump again."
- **febdd934**, **f6c5c314**, **abda607a**: as in A-matched.

**B-presence** (2 notes, 423 chars):
- **7807ca57**: "1-1: after clearing the 3-tall second pipe (flag ~159), do NOT keep holding right for 50 frames: you land in front of the 4-tall pipe on a goomba's side and die. Instead check after ~20-30 frames, then 'step 35 right jump' onto the tall pipe."
- **1706332d**: as in A-matched.

**A-haiku and B-haiku** (5 notes from the relay pilot's Haiku chain, 1595 chars):
- **25457162**: "1-1 route that worked: goomba near x~8 -> jump right+jump 30 frames at ~10 tiles; walls 2-4 tall at ~x17, ~x22, ~x33 cleared with right+jump 30 frames from 2-4 tiles away; pit ~x42 (2 wide) cleared by jumping from 2 tiles away with right+jump 30 frames. 1-wide pit at ~x55: do NOT walk into it, jump from 2 tiles before (walking into it killed me)."
- **dcc447b2**: "1-1 first goomba: walking right+jump at 8 tiles and holding right after lands on it (died). Jumping in place (no direction) when goomba is 5-6 tiles away, while standing, worked: goomba passed under and I landed alive. Goomba keeps closing slowly; by 2-3 tiles it is too late."
- **5d2eddb6**: "1-1 after first wall pair (~x22 region, ~x37-38 from start): goombas come in groups from the right edge. Goomba adjacent on the right (1 tile) does NOT kill while standing, but a right+jump from 1 tile away killed me. Walking right into a goomba-filled gap and jumping into it died; wait for goombas to pass or go left first, don't jump next to one."
- **efd5d88c**: "1-1 retry: standing jump in place with a goomba 7 tiles right, then again with one 2 tiles right, both passed under me alive. Right+jump 30 frames over 2-3 tall walls ~x37-38 and ~x41 from 3 tiles away worked. Walls are 2-3 tiles tall, so a 30-frame right+jump clears them."
- **85f4bd2b**: "1-1 run 2: start->pit at ~x11 is 1 wide, right+jump 30 frames from 3 tiles clears it. Enemy groups approach from right; standing still with an enemy 1-2 tiles away killed me; jump-in-place with enemies 4-5 tiles away passed under alive. A koopa at 2 tiles killed me when I jumped in place. A ? block near x~20 released a star (power-up) around x~22."

**None:** an empty notebook, so no NOTES line in any observation.

## What this does and doesn't show

**The pre-registered question is not answered.** Good Sonnet notes did not detectably change how far a Haiku player got:
- A: p 0.49, δ -0.22.
- B: p 0.10, δ +0.50, leaning towards notes.

With n = 8 per cell, only large effects (|δ| ≳ 0.7) were detectable, so this is not evidence of no effect.

**What does stand out is deaths.** With matched notes, Haiku died about a third as often at both checkpoints (5 vs 17, 6 vs 20; p ≈ 0.009 each) and never had a game over. But:
- this test was chosen after seeing the data;
- the effect did not come from copying commands (echo 0);
- the pre-registered warned-spot metric can't attribute it to specific warnings.

**Reading at A:** the notes made Haiku safer but not faster. Fewer deaths without more distance is consistent with more caution, for example slower, checked approaches.

**Reading at B:** fewer deaths came with further progress. That is the pattern a useful note should produce.

**Wrong Haiku notes neither helped nor clearly hurt.** A-haiku vs A-none: same deaths, progress p 0.16, δ -0.44.

**Matched beats presence at B** (p 0.016), but the presence arm had only 2 notes and includes an empty session. It is a weaker contrast than designed and shouldn't be read as "relevance matters".

**Limits:**
- One game, two checkpoints and one note set per arm, so the effects are specific to these notes.
- Checkpoint B has goombas close by.
- Deaths and progress are not independent: a game over restarts 1-1, and more acts at the start cap x.

**If the owner wants a confirmatory follow-up:** pre-register deaths per session as the primary, at n ≈ 12 per cell, at checkpoint B only (matched vs none). That is about 24 sessions at about $0.03 each, roughly $0.75.

## NOTES delivery check (count-only)

I took the first session of each arm. The child transcript was found from `cycle/claude.json`'s session_id. I counted `grep -c` lines only; no text was read.

| arm (session) | lines with `NOTES (yours` | lines with each shown id | other arms' ids |
|---|---|---|---|
| A-none k3 | 0 | n/a | 0 |
| A-matched k2 | 52 | febdd934, f6c5c314, abda607a, 1706332d, 505c2b87: 52 each | 0 |
| A-haiku k4 | 53 | the 5 Haiku ids: 53 each | 0 |
| B-none k17 | 0 | n/a | 0 |
| B-matched k12 | 54 | 3eafd94c, 05505607, febdd934, f6c5c314, abda607a: 54 each | 0 |
| B-presence k1 | 49 | 7807ca57, 1706332d: 49 each | 0 |
| B-haiku k10 | 55 | the 5 Haiku ids: 55 each | 0 |

- Every arm saw exactly its own notes, in every observation that carried a NOTES block, and no other arm's notes.
- None sessions that wrote a note (4 of 16) saw only their own note in later observations of the same session. Each session had its own notebook copy, so nothing leaked between sessions.
- **Fix to the first count.** A first subagent count reported 0 for every id. That count was wrong: a zsh word-splitting slip in its loop. I re-ran it under bash and got the table above.
