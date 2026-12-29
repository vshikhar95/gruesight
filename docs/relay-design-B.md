> **Note (2026-12-01):** this is a design record the base-layer build started from. Names such as `study.py`, `--study`, `plan.jsonl`, `ledger.jsonl` and `act` are historical.
> What was built is described in `docs/base-layer-design.md` section 12, and how to use it is in `docs/experiment-howto.md`.

# Block B: long-run relay on Mari0 (design v2, not yet run)

v1 was reviewed by five lenses: experiment design and stats, harness and protocol, agent UX, why-auditor, and prior-art scout. Their findings, and what changed, are listed at the end.

## Question and claim

**Question.** Over a long task, does a notebook let separate, short, memoryless player sessions keep making progress better than sessions without one?

**The contrast is a bundle.** "Notebook" means all of the following together. The two arms differ in exactly these, and nothing else:
- the NOTES block in every observation, with status tags;
- `NOTES_HELP` in `help`;
- the one notebook line ("A notebook for this game persists across runs; read it or add to it if you want.");
- the `note` command.

It is not "notes vs nothing" in a narrower sense. The text and help are identical to Block A's XN arms, so the two blocks are comparable.

**Scope of the claim.**
- Haiku 5.5 only, on a game the model already knows (Mario).
- A null result means "no difference for Haiku on a known game". It does not mean "notebooks don't help".
- Mari0 was chosen because the harness, fork and replay are verified there across level changes, deaths and game over. NX was not checked for long chains.

## Shape

- **Chain.** One continuous Mari0 game: `new --start 1-1 --seed s --mode blind --facts experience`, from a clean pinned build (no `--allow-dirty`).
- **Session k+1.** `fork <session k run> --at <its end tick> --out <root>-<arm>-k<NN>`. Names are flat, and the parent is recorded in the ledger and in `header.parent`. Then a fresh isolated-profile player (`players/claude`, agent `player` = Haiku) gets 40 acts. Session k = 1 plays the root's first fork at tick 0.
- **Arms.**
  - **R-notes:** the bundle above, with one notebook per chain that persists across its sessions.
  - **R-none:** none of the bundle.
- **No carried-over EXPERIENCE (both arms).** EXPERIENCE lines are normally built from the whole trace, so a fork would show earlier sessions' jumps. For the relay, act gets an experience window that starts at the fork tick (`header.parent.tick`), so each session sees only its own flights. This needs a code change: an opt-in `act --experience-since-fork`, recorded in the ledger and in `prompt.txt`, with a test. Without it, R-none would carry memory and the contrast would be "notes on top of EXPERIENCE". Notebook claim checks use the evidence run's own window, which is unchanged.
- **Prompt (relay template, identical across arms except the notebook line).**
  - "The playtrace CLI is at `$PT`."
  - "The run is `$RUN`." The path is a neutral symlink name (`relay-<random>`) that shows neither arm nor seed. The R-notes binary wrapper also gets a neutral path.
  - k ≥ 2 adds: "The run is already in progress; it continues from wherever the previous session stopped."
  - "Start with: `$PT act $RUN look`."
  - "Play about 40 act commands; the session ends after the last one."

  "Past the intro" and "do not run 'new'" are gone. The system prompt is `player.md`, unchanged. There is no lives hint: lives are not shown in play, and the relay measures what players learn and keep, not what we tell them.
- **Order.** Rounds k = 1..K. Within a round all chains play once, and the arm that goes first alternates by (chain, k), with the order recorded. A cost stop therefore leaves every chain at the same k.
- **Game over** (3 lives) restarts 1-1 with score 0. The chain keeps playing, and progress is the furthest point ever reached. Game overs per chain are a secondary metric. We never rescue a chain by forking from before a game over.

## Size

Sessions within a chain are autocorrelated, so the chain is the unit. Mari0 seeds barely change 1-1 (stage C), so the analysis is **unpaired**.

- **Main run:** 8 chains per arm, K = 10 sessions, so 160 sessions and 400 acts per chain.
- **Detectable effect:** the exact 8 vs 8 Mann-Whitney test has a minimum p of 0.00016. In practice only large effects are detectable, roughly Cliff's δ ≥ 0.7.

## Primary outcome (pre-registered)

- **Metric:** per chain, the furthest progress reached by the end of round k\*, where k\* is the last round all 16 chains completed. Progress is ordered by (level index in play order 1-1, 1-2, ..., then sublevel, then max x in tiles). The level comes from `scene WORLD w-l` and `SUBLEVEL n`; x comes from flight events and the final `look`.
- **Test:** exact two-sided Mann-Whitney on the ranks, R-notes vs R-none, with Cliff's δ and a bootstrap 95% CI. Code is written and tested against full enumeration before the run.
- **Positive:** p < 0.05 and δ > 0.
- **Uninformative** (reported as that, not as a null):
  - floor: no chain in either arm leaves 1-1;
  - ceiling: every chain in both arms clears 1-4;
  - treatment not delivered: fewer than half of R-notes sessions write at least one note.
- **Otherwise:** a null for this scope.
- No interim arm comparisons. We stop on cost only.

## Secondary and descriptive (no claims)

- **Fixed-state probe.** This measures note use more directly; prior art (MemoryAgentBench, EvoMem) does this. After rounds 5 and 10, fork two standard checkpoints (a mid-1-1 state and the start of 1-2), the same for all chains. One 40-act session per R-notes chain uses that chain's notebook; 8 sessions per checkpoint use an empty notebook. That is 16 + 16 = 32 sessions. The metric is the probe delta, progress from the checkpoint with the notebook minus without.
- **Manipulation check:** notes written per R-notes session, with the act index of each `note` command, and whether `help` was run (a player that never ran `help` never saw `note`).
- **Notebook:** notes added, superseded and retracted per session; notes shown vs existing (cap 5; the selection rule is newest first, with contradicted notes last); the claim status of each shown note at session start; and the level each note was written in vs the level it is shown in.
- **Echo of notes in commands:** n-grams of 4 or more words, or quoted commands, excluding text that is in `help` or in that session's EXPERIENCE lines. The baseline is the same score for R-none commands against a matched R-notes notebook.
- **Deaths:** repeated deaths within ±2 tiles in the same level, shown against a shuffled-position chance rate within each level and the R-none rate. Deaths per act per level.
- **Game overs per chain.** Acts per session (a player `quit` is flagged). Acts spent under `controls=false` (cutscenes), as a covariate.
- **Health:** tokens (first request and median per request), cost, fork, daemon-start and replay seconds, whether the daemon was alive at the end, and status.

## Mechanics

- **Fork** at the end tick, which is an input boundary, so no record is split. The cutscene state carries over as is. All chain runs are kept: no pruning, since a fork's ancestors are needed to trace the chain.
- **Daemon.** `act` replays the whole run on every call, which is slow past about 10k ticks; chains reach about 15-30k by k = 10. Per session:
  1. fork;
  2. `daemon start --idle-secs 3600` under `env -u CLAUDE_CODE_SESSION_ID`, with an EXIT trap that runs `daemon stop`;
  3. the player;
  4. `daemon status`, logged;
  5. the final `look` and `quit`;
  6. `agent-ingest`;
  7. `replay`.

  That makes three full replays per session (fork, daemon start, replay), O(K²) per chain. The pilot measures it. If the per-session replay dominates, it moves to every 3 sessions plus the chain end; that decision is recorded.
- **Pinned binary:** `target/release/playtrace` is copied into the study dir, and its sha256 and git commit go into every ledger row. A cycle fails if the sha differs from row 1. No rebuild of the game or playtrace until the study is done.
- **Metrics per session:** the base is `header.parent.tick`, so deaths, attempts and acts are the session's own, not cumulative. Tested with a 2-level chain.
- **Status handling** (`cycle_status.py`, plus a new `INVALID_adapter` when `run_end.reason` is not `quit`, tested):
  - **INVALID_model:** aborts the whole run (as built in relay.sh; it is also the model guard). It is never continued. Any session before it stays valid.
  - **INVALID_replay or INVALID_adapter:** stop that chain. Its primary is taken at the last ok session.
  - **More than 2 tainted or stopped chains in an arm:** reported with the result.
  - The notebook is snapshotted before and after every session (`NB.k<NN>.pre` and `.post`).
- **Cost guard:**
  - the driver checks the cost cap before each session;
  - after each session it checks `modelUsage`, and any model other than Haiku aborts the whole run;
  - a per-session ceiling of $0.20 aborts the run (5x the expected cost);
  - a pre-run tool-list check of the profile (under $0.01, list only, never a call) confirms there is no advisor and no MCP.

## Budget ($10 cap) and pilot

1. **Pilot:** 1 chain per arm, K = 10 (20 sessions). It measures cost per session at k = 1..10 (growth with chain length), the replay and daemon times, game-over rate, note-writing rate under the isolated profile, the controls=false acts, and the relay-line wording. One extra k = 2 session without the relay line checks that a fresh player can read the mid-game state without it. Pilot chains are not in the primary.
2. **Gate:** pilot cost per session × (160 + 32) × 1.3 must fit under $9.5 minus the pilot cost. If not, the main run drops to 6 chains per arm (an exact 6 vs 6 test still reaches p 0.0022), then K = 8.
3. **Expected:** Block A's isolated-profile Haiku cost is $0.015-0.030 per 40-act cycle. Relay sessions add longer perceptions and the NOTES block, so plan about $0.04: pilot about $0.8, main about $7.7. The pilot sets the real number.
4. **Sonnet** only if Block A shows a clear Haiku vs Sonnet difference, as a separate smaller relay budgeted from Block A's measured Sonnet cost.

## Code changes needed before the pilot (each with a test)

- `act --experience-since-fork` (EXPERIENCE window starting at `header.parent.tick`).
- A relay driver (`scripts/stage_c/relay.sh`): flat names, chain ledger (session k, run, parent, end tick, arm order), per-session prompt template, daemon steps, NB snapshots, pinned binary check, cost and model guards.
- `cycle_status.py`: `INVALID_adapter`.
- metrics: a per-session base from `header.parent.tick`; the level-ordered progress scalar; deaths placed by level and x.
- `analyze`: the chain-level primary (unpaired exact MWU plus δ), tested against enumeration.

## Review findings and how v2 answers them

- **Stats:**
  - no primary metric: added, with one test;
  - 4 seeds can't reach p < 0.05: moved to 8 per arm at K = 10, unpaired;
  - seed pairing nominal: analysis is unpaired;
  - saturation: uninformative rule added;
  - fixed arm order: counterbalanced;
  - INVALID handling: rules written;
  - echo and deaths metrics noisy: demoted, with baselines.
- **Harness:**
  - EXPERIENCE carries over: windowed in both arms;
  - names grow and collide: flat names;
  - no chain bookkeeping: relay driver;
  - O(K²) replays: measured in the pilot;
  - cumulative metrics: per-session base;
  - adapter error read as ok: `INVALID_adapter`;
  - binary drift: pinned;
  - reproducibility: ledger fields and NB snapshots.
- **Agent UX:**
  - the help text is part of the treatment: stated as the bundle;
  - "past the intro" is false: relay template;
  - the path leaks the arm: neutral symlink;
  - notes written only at the end of a session: tracked as act index, and the prompt says the session ends after the last act (information, not an instruction to write);
  - stale cross-level notes: the level of writing vs showing is logged.
- **Why-auditor:**
  - K, seeds and the pilot were unjustified: re-sized from the stats, and the pilot is now a full K = 10 chain per arm;
  - daemon premature: kept, because the pilot measures act time and the chains pass 10k ticks;
  - single replayed state is simpler: added as the fixed-state probe, secondary;
  - why Mari0: stated in Scope.
- **Prior art:**
  - no content-vs-presence control: the probe's empty-notebook baseline covers part of it. A shuffled-notebook arm is not run (budget); this is a limitation.
  - notebook stats are not evidence of learning: they are descriptive only.
  - no published notebook-vs-none relay A/B was found (closest: Claude Plays Pokémon, qualitative). The question is novel.

## Status 2026-11-28

- **Pilot pieces built and merged** (relay.sh, `--experience-since-fork`, `INVALID_adapter`, metrics `--base=parent`, level progress), each with a test.
  - `--experience-since-fork` drops flights that took off at or before the fork tick, and gives hold unknown to presses that began before it. Verified on real recorded Mari0 stomps and on a mid-jump fork.
- **Block A finding that bears on the pilot:** with the isolated profile, Haiku wrote notes in only 2 of 10 XN cycles, against Sonnet's 10 of 10 (reports/block-a-2026-11-28.md (not published)). The pilot's note-writing rate decides whether a Haiku main run can deliver the treatment.
- **Empty sessions fixed by typing no paths** (bdf6786, after the pilot). Pilot sessions with zero acts came from `P=<path>; $P act …`, which the allow rule refuses. Now a per-session `playtrace` goes first on the child's PATH (`relay_wrap.py`). It fills in the session's run, game and notebook, drops any run path the player passes (the `<run-dir>` in player.md and NOTES_HELP), and refuses every other subcommand with one message, the same in both arms. The relay's allow rule is `Bash(playtrace:*)`; the Block A cycle scripts still pass the full path. The prompt has no paths: "The playtrace CLI is \`playtrace\`, already set to this session's run: write \`playtrace act <command>\`, with no run directory." and "Start with: playtrace act look". The prompt sha is now that of the prompt itself. Main-run sessions are not pooled with the pilot's.
  - Checks: stub-child test_relay.sh (plain act allowed; a passed path and `<run-dir>` dropped and acting on this run; new/fork/replay/help/daemon refused; note refused without a notebook); relay_wrap.py --test (19 cases). A $0.0014 Haiku probe under the real profile: `playtrace act look` and `playtrace act step 5 right` ran, while `P=playtrace; $P act look` and `cat <file>` were denied. One real R-notes k = 1 Mari0 session: 52 acts, $0.022, status ok, 0 permission denials, no command with a path or variable, `act help` run, no note written.
