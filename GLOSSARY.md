# playtrace

A reproducible test rig where general LLM agents play games through text, and experiments measure whether they get better from their own play. Terms follow MLflow (tracking) and RL (play) vocabulary.

## Experiments

**Experiment**:
A pre-registered comparison of arms on a fixed game state, with its plan and freeze kept in git.
_Avoid_: Study, trial

**Arm**:
One condition being compared within an experiment, such as no notes, reflection notes or lmgame-style notes.
_Avoid_: Treatment, group, cell

**Planned run**:
One row of an experiment's plan: which arm, chain, role and position a run should fill.
_Avoid_: Slot, trial

**Run**:
One execution of a planned run by one model: the whole recorded play from its starting state to its end, holding one or more episodes; a retry is another run of the same planned run.
_Avoid_: Session, attempt, trial

**Freeze**:
Locking an experiment's plan and code versions before any of its runs are played, so the analysis can't be chosen after seeing the data.

**Seal**:
Locking an experiment's results once its runs are done and checked, so its numbers can't change; reopening it (unseal) leaves a recorded reason.

**Game seed**:
The game's own random seed, set at the start of a run (Gymnasium's `reset(seed)`); optional, since not every game has one.
_Avoid_: Seed (bare)

**Order seed**:
The experiment setting that fixes the order planned runs are played in.

**Analysis seed**:
The experiment setting that fixes the random shuffles of the statistical test.

**Start-state seed**:
The experiment setting that assigns runs to different starting states, when an experiment uses more than one.

## Memory

**Note method**:
How notes get written after or during play, such as reflection, lmgame-style or free mid-play notes.
_Avoid_: Writer type, memory mode

**Chain**:
A sequence of writer runs that build one notebook in turn.

**Notebook**:
The notes a chain built, which reader runs in that arm see.

## Play

**Episode**:
One life within a run: from the run's start or a restart until it is terminated (death, level complete) or truncated (the step budget runs out).
_Avoid_: Life, attempt, playthrough

**Terminated**:
An episode ended by the game itself, such as a death or completing the level.

**Truncated**:
An episode cut off from outside, by the step budget or a time limit.

**Death**:
An episode that terminated because the player died; counted by the harness, never taken from the model.

**Turn**:
One model round-trip, whether or not it touches the game (a help or notes call is a turn with no step).

**Step**:
One call that sends an action to the game and returns an observation; the player's tool is also named `step`.
_Avoid_: Act, move

**Action**:
What one step sends: one or more inputs.

**Input**:
One controller instruction held for some ticks, written like `hold right 10`.
_Avoid_: Command, keypress

**Observation**:
What the player sees after a step.
_Avoid_: Perception, view (except the `view` format)

**Tick**:
One game frame.

**Step budget**:
The number of steps a run is allowed.
_Avoid_: Action budget, act limit, max acts

**Turn cap**:
A hidden limit on a run's turns, well above its step budget, that stops a player stuck calling tools without stepping.

## Agents

**Agent**:
The planner, if any, plus the policy, plus the notebook it reads; model weights stay frozen.

**Policy**:
Whatever picks the actions: an LLM in the tool loop, a small local model, or a button classifier.
_Avoid_: Executor, System 1 (in docs)

**Planner**:
The optional part of the agent that sets goals for the policy; its turns produce no steps.
_Avoid_: System 2 (in docs)

**Goal**:
A planner's instruction to the policy, which the policy's steps serve until a trigger sets the next one.
_Avoid_: Option, plan

**Interval**:
In autoplay, the fixed game time between policy steps.

**Reaction**:
In autoplay, how stale the observation the policy sees is.

**Trigger**:
What makes the planner set a new goal: a scene change, an objective, being stuck, or a timer.

## Review

**Judge**:
A model or a person who assesses evidence against a rubric.

**Rubric**:
What a review assesses and how, such as difficulty, pacing or note correctness.

**Review**:
One judge applying one rubric to some evidence (runs, episodes, replay media).
_Avoid_: Eval, rating

**Finding**:
One specific, evidence-backed claim a review makes, about the game or the player.

**Subject**:
What a review is about: the game (a playtest review) or the player.

**Playtest**:
Runs played to test a game rather than to compare players. `judges/playtest.py` reviews them (`judges/README.md`).

## Run store and gates

**Daemon**:
The process that holds a run's game engine, its run lock and its commits; the MCP connector and the command line are thin front ends that talk to it.

**Engine holder**:
Whatever process currently holds a run's game engine: the daemon, a one-shot `act`, `autoplay` or a session. It holds the run lock and is the only one that commits steps.

**Sequence**:
A run's step counter: the first committed step is sequence 1.

**Head**:
The last committed sequence of a run.

**Receipt**:
The saved outcome of one committed step: its sequence, normalised action, ticks before and after, the observation text and whether it closed the run. Sending the same step again returns the receipt instead of running it twice.

**Pending**:
The connector's word for the last receipt it sent, until it knows the player saw it.

**Projection**:
The run directory's files (`inputs.jsonl`, `trace.jsonl`, `hashes.jsonl`, `wall.jsonl`), which are rewritten from the database whenever they might differ from it. The database is the record.

**Run id sidecar**:
The one-line `run.id` file in a run directory that names its row in the database.

**Surface**:
Every piece of text a player can read from the tools: names, descriptions, instructions, help, errors and tips. `surface.json` records it.

**Probe**:
A question the harness asks a player after a run, such as the recognition question; it writes no note.

**Exploratory experiment**:
An experiment marked `exploratory`, run without a freeze to try something. It can be sealed, but it is never analysed.

**Pin set**:
The list of files and values the freeze fixes by their hashes: code, manifest, prereg, arm configs, note-method files, the binary, the schema and each checkpoint.

**Plumbing run**:
A real frozen run on the mock game with a stub player (`plumbing = true` in its manifest), played only to show that the relay, ledger, seal and `verify` work together before a real freeze.

**Blocking finding**:
A `verify` finding that makes an experiment incomplete and stops its seal.

**Flag**:
A `verify` finding that is reported but does not block the seal.

**Workspace**:
The folder `PLAYTRACE_WORKSPACE` names. It holds the database `playtrace.db`, the run locks and every experiment's folder. For a playtest without the variable, a game's runs folder is its own workspace.

**Run store**:
The workspace database's run tables: every run, step, input, event and hash. It is the record of a run; the run directory is a copy of it.

**Run lock**:
A file `<workspace>/locks/<run id>.lock`, held by whichever process is the run's engine holder, so no second process can step the same run.

**Connector**:
The MCP server (`playtrace mcp`) that gives one player its tools. It keeps the pending receipt and talks to the run's daemon; it never touches the engine.

**Transport**:
How a player sends steps: `mcp`, `cli`, `tool_loop` or `none`. Each run records one, and an experiment uses one.

**Manifest**:
The TOML file `experiment.toml` that declares an experiment: game, guards, checkpoints, arms and run settings. The plan is computed from it.

**Checkpoint**:
A finished run, with the game already past its intro, that planned runs fork at a given tick.

**Legacy run**:
A run directory with no `run.id`, recorded before the run store. It is read-only until `playtrace import` brings it into the store.

**Ledger**:
An experiment's table of ledger rows in the workspace database. Rows are append-only.

**Ledger row**:
The record of one run of an experiment: arm, role, counts, model, cost and note results. Counts come from the store, never from the player.

**Rejected row**:
A line in `rejected.jsonl`: a row the ledger refused, or a session that was paid for and has no row. Its cost counts in the spend and it blocks the seal until a person resolves it.

**Replaced row**:
A ledger row that a valid replacement row stands in for (a writer whose note method failed, played again once). It is excluded from the counts and the analysis, never kept.

**Relay**:
An external experiment runner (in `playtrace-experiments`) that plays an experiment's planned runs with isolated AI players and writes the ledger.

**Gate**:
A check that stops a step of an experiment: G1 the freeze, G2 the start gate, G3 `finish` (verify and seal), G4 the analysis, which reads only a sealed snapshot. A gate that cannot compute what it checks refuses.

**Rehearsal**:
A simulation of an experiment's whole ledger before the freeze, run on made-up rows in a scratch workspace, that shows what the plan can detect and whether its decision rule and broken variants behave.
