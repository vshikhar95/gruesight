# Playtrace base layer: one design (draft 2, 2026-11-29)

This document settles the base layer before the next experiment. It builds on two specs that record the owner's decisions, `docs/run-data-model.md` (SQLite first) and `docs/study-gates.md` (gates G1-G5), and on `GLOSSARY.md`. It closes the four gaps their reconciliation left, picks who owns the game process, and writes a contract and a named test for every layer boundary.

**Draft 2** follows a five-lens expert review of draft 1 (§10 lists what changed).

**The five points that matter most:**

1. **A step is one committed call that sends an action.** Today three different counts go by "act" (§2, F1). The run store records steps as rows, so a step count is a row count, not the line count of a side file.
2. **The ledger row carries the run's counts** (steps, ticks, deaths, episodes), taken once from the run store. The gates and the pre-registered analysis read ledger rows only, so the sha a report cites covers the numbers it used.
3. **The daemon owns the game process, the run lock and the commit** (option A), with the completions the research left open.
4. **A lost reply is looked up, never guessed.** The player's tools become `step`, `look` and `help`. A retry cannot run a step twice, and a result the player missed is shown again before anything new runs. One window remains and is named (D7).
5. **A note method is a declaration file plus an optional command.** The harness makes the model calls, writes the notes, reads the costs and fills the ledger fields. A new note method changes no table and no analysis code.

**Status tags.** **[exists]** means main's code does this today (checked at `eda1aa5`, with the file named). **[specified]** means a spec says it and nothing is built. **[new]** means this document proposes it. Nothing in `study.py` beyond `env`, `plan`, `tsv` and `--test` exists: `rows`, `snapshot`, `verify`, `freeze`, `gate`, `finish`, `unseal`, `export`, `freeze.json` and `status.json` are all **[specified]**.

**Reason labels.** Each reason is **design** (it would hold on a clean slate) or **protects existing** (it only keeps current code or data working). A protects-existing reason decides nothing on its own.

**Redo cost.** Each decision says what it costs if it turns out wrong: hours to change, plus dollars to re-run when the change alters what a player sees. An experiment costs $2 to $4.

**Vocabulary.** Terms come from `GLOSSARY.md` and the two specs. Spec terms kept: **sequence** (a run's step counter), **head** (the last committed sequence), **expected prior sequence** (the head the caller believes the run is at), **receipt** (the saved outcome of a committed step), **seal**, **freeze**, **canonical export**, **projection**, **daemon**, **ledger row**. Two spec terms are renamed because the glossary reserves their words: the spec's "command" becomes a **step**, and its "command ID" becomes the **step ID** (D13). Words used here that the glossary lacks, each from existing code or the research notes:

- **Exposure:** how much play a death count is divided by. The analysis research uses the word; the candidates are steps and ticks.
- **Played** and **inherited:** a fork copies its parent's steps up to the checkpoint. Those are inherited. Steps the run made itself are played.
- **Step deadline:** the wall-clock limit the daemon puts on one step (D9).
- **Surface:** every piece of text a player can read from the tools: names, descriptions, server instructions, help, error and tip strings. `surface.json` records it (`src/surface.rs`).
- **Launcher:** the script and settings that start a player's model process (`players/*/run-child.sh`).
- **Pending:** the connector's word for the last receipt it sent, until it knows the player saw it (D7).
- **Probe:** a question the harness asks a player after a run that writes no note, such as the recognition question (D11).
- **Lexicon:** a run setting that renames the game's words so a player cannot recognise the game. **Told text** is authored text that says how the world responds; a strict run hides it.

## 1. Summary of recommendations

| # | Question | Recommendation |
|---|---|---|
| D1 | What is a step? | One committed call that sends an action. `look`, `help`, `note`, `notes` and `quit` are not steps. |
| D2 | Run-store records | Rows for steps, inputs, events, hashes, observations and turns. Inputs and events are keyed by tick; an input may have no step. |
| D3 | Episodes and the step budget | One Rust function derives episodes from events; nothing is stored. The step that spends the budget also closes the run. |
| D4 | How analysis gets its numbers | The ledger row stores the run's counts. Gates and analysis read ledger rows only. |
| D5 | Experiment records and hashed bytes | Tables `experiments`, `experiment_runs`, `seal_events`. The canonical export is those rows in a fixed order. |
| D6 | Seal history and `status.json` (gap 4) | Seal history is rows in the database. `status.json` is rebuilt whole each time and is advisory. |
| D7 | Step contract | Tools `step`, `look`, `help`. Derived step ID, lookup by ID, and a missed result is shown again. |
| D8 | Transport for experiment runs | The MCP connector only. The shell stub is retired for experiments. |
| D9 | Ownership | Option A: whoever holds the engine holds the lock and commits. |
| D10 | MLflow (gap 1) | Sealed experiments only, read from the canonical export and `status.json`. Episodes are metrics, not child runs. |
| D11 | Note methods | A declaration file and an optional `cmd <input.json> <output.json>`. The harness makes the model calls. |
| D12 | Reviews and findings | One shape for both subjects, in the workspace database, with no dependency on experiments. |
| D13 | Renames | Glossary names for every new table, field and tool. Old data keeps its old names behind two readers. |
| D14 | Experiment directory (gap 2) | A complete file list. No `plan.jsonl`. The directory moves under the workspace (challenge). |
| D15 | One handle (gap 3) | Every experiment command takes `MANIFEST`. |
| D16 | Enforcing layer boundaries | SQLite's authorizer in tests, per layer. |

## 2. What the code does today

These facts were read from main at `eda1aa5`. Each one changes a decision below. "None found" claims were checked with a script that asserts the file's line count before searching. A reviewer re-checked every fact against the code; corrections are applied.

- **F1. Three counts go by "act".** The ledger's `acts` is the line count of `wall.jsonl` (`scripts/stage_c/relay.sh:286`). `Run::step_until` writes one line per applied input (`src/run.rs:404-437`). So a `;` batch of three inputs counts as 3, and one `tap` counts once per press, per release and per paced wait (`src/main.rs:1150-1190`). `playtrace play` counts successful `act` tool calls instead, including `look` and `help` (`src/play.rs:228-232`). The glossary says a step is one call that sends an action. The deaths-per-act figures of `sdlpop-memory-1` use the first count.
- **F2. Relay runs have no enforced step budget.** The prompt says "Play about $ACTS act commands" (`relay.sh:202-204`) and the child gets `--max-turns ACTS+15` (`relay.sh:221`). Only `playtrace play` enforces `max_acts` (`src/play.rs:236`).
- **F3. The analysis opens run files itself.** `run_metrics` reads `trace.jsonl`, `wall.jsonl` and `inputs.jsonl`, and computes deaths, progress, restarts and acts to the first death in Python (`scripts/stage_c/study_analyze.py:108-139`).
- **F4. Note methods are wired into three places.** The relay branches on `reflect-self` and `reflect-writer` (`relay.sh:186-189`, `233-270`). The ledger has `reflect_*` and `writer_*` fields, and `relay_lib.py total` names four cost fields. The analysis hard-codes the arm ids `none`, `reflect` and `lmgame` (`study_analyze.py:16`).
- **F5. The run lock does not cover the engine.** The `act` client takes `run.lock` (`src/main.rs:887`). The daemon takes no run lock (`src/daemon.rs`). The connector kills the client at its timeout while the daemon keeps stepping (`src/player.rs:501-529`). `autoplay` takes no run lock. `playtrace play` spawns `act` children, which take it.
- **F6. The connector assumes run directories.** It refuses a run with no `trace.jsonl` (`src/player.rs:164-165`), reads the tick by summing `inputs.jsonl` (`player.rs:268`), and answers a second call that arrives while one is in flight with `act_busy`, "nothing ran" (`player.rs:282`). It never reads the request's cancellation token (`src/mcp.rs`).
- **F7. `plan.jsonl` is written beside the manifest, inside the git work tree** (`study.py` `write_plan`), on every relay start. Its rows hold absolute paths (`reports/sdlpop-memory-1/plan.jsonl`, line 1). So a plan's sha depends on where the checkout and the game live.
- **F8. The real experiment directory** of `sdlpop-memory-1` holds `bin/`, `ledger.jsonl`, `notebooks/`, `play/`, `roots/` and `scratch/`. The relay also writes `too_little.txt` for a short replacement chain. Neither spec lists `roots/`, `scratch/` or `too_little.txt`.
- **F9. The relay does not use the MCP connector.** `relay.sh` has no `mcp` in its 453 lines. The player types `playtrace act ...` in a shell, through a stub that starts a fresh process per call (`scripts/stage_c/relay_wrap.py`). A `players/claude-mcp` profile exists, is unused by the relay, and still tells the player never to resend (`players/claude-mcp/.claude/agents/player.md`).
- **F10. Observations are not stored.** The text a player saw is kept only under a lexicon, in `view.log` (`lexicon::tee`, called at `src/main.rs:1390-1391`).
- **F11. Steps are joined to model calls by wall-clock tolerance** (`scripts/stage_c/metrics.py` `attribute_acts`).
- **F12. Autoplay makes two `Run::step` calls per policy decision** (`src/autoplay.rs:731`, `742`), records the decision and the planner's goal as core events (`autoplay.rs:706`, `601`), and presses through dialogue itself with no decision (`autoplay.rs:412-434`).
- **F13. The player-visible text contradicts itself on note length.** The `note` description says "about 500 characters" (`player.rs:133`), the connector refuses above 1,500 bytes (`player.rs:419`), and a notebook line may be 2,048 bytes (`src/notebook.rs:21`).
- **F14. The daemon serves one connection at a time** (`src/daemon.rs:281-282`). A status request waits behind a running step. The adapter shares the daemon's process group (`src/adapter.rs` sets none), and adapter reads have no timeout.

## 3. Decisions

Each decision gives the question, the options, the recommendation, the labelled reasons, the dropped alternatives and the redo cost.

### D1. What is a step?

A **step** is one committed call that sends an **action** to the game and returns an **observation**. This is the glossary's definition and Gymnasium's (one `step()` call, however many frames it spans). The run store counts it directly.

| Option | A step is | Today |
|---|---|---|
| 1 | one applied input | the ledger's `acts` (F1) |
| 2 | one successful tool call, reads included | `playtrace play` (F1) |
| 3 | one committed call that sends an action | the glossary |

**Recommendation: option 3.** The rules:

- An action is one or more **inputs**, separated by `;`. The whole action is one step.
- `wait`, `wait-until` and `tap` are inputs, so a call made of them is one step.
- The `step` tool accepts inputs only. `look`, `help`, `hash`, `layout` and `quit` inside an action are refused as a usage error before anything runs.
- `look`, `help`, `note` and `notes` never make a step. They are **turns** with no step.
- `quit` closes the run. It is not a step and gets no sequence (D7).
- A refused call makes no step. If the adapter fails part-way through an action, no step is committed and the run closes with end reason `adapter_failed`.
- A step that advances zero ticks (a `wait-until` already satisfied) is a step. It writes no input row.
- In autoplay, one policy decision is one step. A human run has no steps.

**What this does not decide.** The store records both `steps` and `ticks` for every run. Which one a death rate is divided by is the next plan's choice, as is any cap on ticks per step. A player can pack many inputs into one step, so steps and ticks are different exposures; the base layer's job is that each has one meaning. One cap exists today: no single input may run longer than 600 seconds of game time (`src/main.rs` `HELP`).

Reasons:
- **design:** under option 1 the same play gives different counts depending on phrasing: `hold right 20` is one, `hold right 10; hold right 10` is two.
- **design:** under option 2 a player that looks more has more "steps" for the same play.
- **design:** with option 3 the number that guards retries (the sequence) and the number the analysis counts are the same rows.
- **protects existing (rejected):** option 1 keeps new numbers comparable with `sdlpop-memory-1`. Old runs keep their old count behind the legacy reader (D13).

Dropped: options 1 and 2, for the reasons above. `press` (one button for one tick) is dropped from the grammar; `hold <button> 1` says the same.

Redo cost: about 1 hour and no re-run for new runs, because inputs are stored per step and either other count can be recomputed. Legacy runs cannot be converted; they never recorded call boundaries.

### D2. Which records does the run store hold?

The run store holds one row per step, input, event, state hash, observation and turn. Inputs and events are keyed by run and tick. An input points at a step when a step caused it. That is what leaves room for human runs.

| Option | Shape |
|---|---|
| 1 | The spec today: one `commands` row with events, hashes and wall stamps as JSON columns, plus `input_steps` keyed by command (data model §4, decision (i)) |
| 2 | Glossary-shaped rows: `steps`, `inputs`, `events`, `hashes`, `observations`, `turns` |
| 3 | One generic log table where everything is a row with a kind |

**Recommendation: option 2.** This revises data model §4 and its decision (i). The tables are sketched in §4.

What a run played by an LLM in the tool loop writes: one step per `step` call; one input per applied input, with its step; events and hashes by tick; one observation per step and per `look`; one turn per model round-trip when a source reports them.

**Room for the unsettled kinds of run.** Nothing below is decided or built now; it only shows no column has to change meaning.

- A human run writes inputs with no step, at the tick where each took effect, plus events and hashes. It writes no steps.
- An autoplay run writes one step per policy decision. Its two `Run::step` calls (F12) become two inputs of that step. Presses the harness makes itself (F12) are inputs with no step. A planner's **goal** stays an event of core kind `goal`.
- Still open for them: the unit a real-time capture commits in (data model §4.6), and whether a decision needs fields beyond the step row.

Other rules:
- **Fork.** A fork copies its parent's steps, inputs, events and hashes up to the checkpoint (data model §3). The child records `fork_seq`, the number of inherited steps, and `parent_tick`. Played steps are those with a sequence above `fork_seq`; played ticks are those at or after `parent_tick`. If the checkpoint falls inside a parent step, the partial step is the spec's synthetic step and counts as inherited. A fork never inherits its parent's closed state, end reason or step budget. Observations and turns are not copied.
- **Zero ticks and keys.** A step of zero ticks writes no input row. A state hash at a tick that already has one must equal it. The writer assigns each event's ordinal within its tick.
- **Observation.** The row stores the text the player received. A step's receipt is its step row plus its observation row. The text includes any notes shown below the game text, which are model output: it is stored under the same data-policy rule as the notebook it came from, and no export sends it anywhere (D10). A `look` writes its observation in its own short transaction, inside the daemon, which serialises it with steps.
- **Turn.** A step never requires a turn. The connector sees tool calls but not model round-trips, so turns come from whichever source reports them: the built-in tool loop live, or `agent-ingest` after a run played by a CLI agent. The gates do not use turns.
- **A closed run is immutable.** A trigger refuses a step, input, event or hash for a closed run.

Reasons:
- **design:** a human run has inputs and events and no steps. A JSON column on a step row gives those records nowhere to live.
- **design:** decision (i) said to split events out "when a query needs one event". Counting deaths is such a query (D3).
- **design:** the observation has to be stored anyway, because a retried step must return the same text.
- **protects existing (not deciding):** option 1 matches Codex's `src/workspace.sql`. That code is not on main and must be reworked for the daemon in any case.

Dropped: option 1 (shuts out human runs, hides events from queries). Option 3 (a generic table cannot carry the constraints that make the store trustworthy: unique sequence, inputs that tile the ticks).

Redo cost: 2 to 4 hours before any data exists. Afterwards, moving between options 1 and 2 is one `INSERT ... SELECT` over `json_each`, about 2 hours, no re-run.

### D3. Who decides where an episode ends, and what enforces the step budget?

One Rust function in the run store derives **episodes** from a run's events. No episode rows are stored. The step that spends the **step budget** also closes the run, in the same transaction.

| Option | Episodes are |
|---|---|
| 1 | derived by each reader from events (today: Python in `study_analyze.py`, Rust in `recap`) |
| 2 | rows written by the harness when it commits the step |
| 3 | an SQL view over events |
| 4 | derived by one function in the run store, which every reader calls through `run_counts` (D4) |

**Recommendation: option 4.** Draft 1 chose option 2; the review showed its only reader was `run_counts` and its only guard was a test that it equalled a fresh derivation. The rules the function applies:

- Episode 1 starts at the run's first played tick. For a fork that is the checkpoint tick.
- An episode is **terminated** at the tick of the first event whose standard kind is `fail` (outcome: a **death**) or `success`. The next episode starts at that tick.
- When the run closes, the open episode is **truncated** and takes the run's end reason. An episode with no played ticks is not reported, so a death on the last step gives a terminated episode and nothing after it.
- This follows Gymnasium, where terminated and truncated are separate and a time limit truncates.

The step budget:

- A run has `step_budget` set at creation, or none. Inside the transaction that commits a step, if the played step count has reached the budget, the same transaction closes the run with end reason `step_budget`.
- Order of checks on any `step` request: first look up the step ID and return a saved receipt, even if the run is closed; then refuse a closed run with `run_closed`; then check the head. So a retry of the last step still gets its receipt.
- A restarted daemon reads `closed` from the run row. It never re-derives it.
- `look` on a closed run returns the stored last observation.
- Run end reasons: `step_budget`, `quit`, `closed_by_harness`, `adapter_failed`. A run that ends another way (the model stops early, the turn limit) is closed by the relay with `closed_by_harness`, as the relay's `quit` does today.

**Assumptions for the adapter spec, not decided here:** an adapter that declares no `fail` or `success` standard kind gives one episode per run, and `retry` events do not bound episodes.

Reasons:
- **design:** the glossary says a death is "counted by the harness, never taken from the model". Today two programs count deaths separately (F3).
- **design:** "truncated" needs a fact the harness records. Today the budget is a sentence in the prompt (F2).
- **design (against option 2):** a stored copy of something derivable needs a test to prove it has not drifted, and nothing but the deriving function read it.
- **design (against option 3):** a view needs the adapter's mapping of event kinds to standard kinds, which lives in the run's header JSON.

Dropped: options 1, 2 and 3, for the reasons above.

**Notes after the budget closes the run.** With `during_play = "free"` (D11), the player's `note` tool keeps working on a closed run for the rest of its session, as the reflect role's does today. Only `step` is refused.

Redo cost: 2 hours to change the function, no re-run, since events are stored. Removing budget enforcement would change what a player experiences: 1 hour plus a re-run.

**Model-visible effect.** The last step's observation ends the run. Whether the player is told its budget, or how much is left, is a setting each pre-registration fixes.

### D4. How do the gates and the analysis get their numbers?

The ledger row stores the run's counts, written once at the end of the run. The gates and the pre-registered analysis read ledger rows and never open a run.

| Option | The analysis |
|---|---|
| 1 | opens run files itself and recounts (today, F3) |
| 2 | reads counts stored in the ledger row, which the experiment layer got from one run-store function |
| 3 | queries the run tables with its own SQL |

**Recommendation: option 2.** The run store offers one function, `run_counts(run_id)`, as a CLI call that prints JSON:

```json
{"steps": 40, "ticks": 2210, "deaths": 2, "end_reason": "step_budget",
 "step_grain": "call", "first_death_step": 14,
 "episodes": [{"steps": 14, "ticks": 610, "end": "terminated", "outcome": "death"},
              {"steps": 19, "ticks": 1105, "end": "terminated", "outcome": "death"},
              {"steps": 7, "ticks": 495, "end": "truncated", "outcome": null}],
 "measures": {},
 "run_sha256": "..."}
```

Rules:

- All counts use played steps and played ticks only.
- It runs on a closed run, in one read transaction, so the counts and the sha describe the same rows.
- `step_grain` is `call` for a new run and `input` for an imported legacy run (D13). `verify` fails an experiment that mixes grains.
- **`measures` is the extension point.** Today's analysis also reads progress and restarts (F3). A plan that pre-registers such a measure adds a named measure to the run store. The manifest lists the names, the function is covered by the binary pin, and its value lands in `measures`. Anything not listed is exploratory.
- **`run_sha256`** is the sha256 of the run export's bytes: `header`, `inputs.jsonl`, `trace.jsonl`, `hashes.jsonl` and a new `steps.jsonl` (sequence, step ID, action, ticks before and after), in that order, each written in key order (inputs by tick, events by tick and ordinal, hashes by tick, steps by sequence). The same Rust code computes the sha and writes the export. `steps.jsonl` is there because the older files hold no call boundaries (F1). The sha does not cover observation text.

This revises two spec lines. Data model §5's `trace_sha256` and `wall_sha256` become `run_sha256`. Gates §7's rehearsal no longer writes "runs in the trace format `study_analyze.py` reads": it writes ledger rows (§5, C6).

Reasons:
- **design:** `records_sha256` then covers the numbers the primary analysis used. Today the row pins files by sha and a second program recounts from them.
- **design:** dependencies stay one way. The analysis needs no knowledge of the run store's tables.
- **design:** the dress rehearsal simulates ledger rows from plan rows. To simulate clustering it needs each planned run's chain, which the plan row has for chain arms and transfer arms, and a place to write counts.

An exploratory analysis that needs more reads the run through the run store's reader and cites `run_sha256`.

Dropped: option 1 (two counters). Option 3 (the analysis would depend on the run schema, and the rehearsal would have to fabricate run rows).

Redo cost: about 2 hours, no re-run.

### D5. What are the experiment records, and exactly which bytes does a freeze pin?

The experiment record is three tables. The canonical export is their rows in a fixed order, and `records_sha256` is the sha256 of those bytes. Git pins that sha when the report is committed.

Settled by the specs and kept: one database per workspace, the plan not stored in the database, one ledger row at the end of each run in one transaction, JSON-type checks, `rejected.jsonl`, the seal, and `snapshot() -> (rows, records_sha256)` from one read transaction with `rows()` as its first element.

What this design adds:

**(a) Table names.** `experiments` (the spec's `studies`), `experiment_runs` (the spec's `attempts`; one row is a ledger row) and `seal_events` (D6). See D13.

**(b) Plan rows hold no absolute path, and carry what the plan fixes.** A plan row names its checkpoint by id, its config by a path relative to the manifest, its notebooks by name, and its `step_budget`. Reason, **design:** `plan_sha256` in `freeze.json` must be the same on any checkout (F7).

**(c) Type checks cover every indexed field.** A generated column takes its declared type and would quietly turn the string `"3"` into 3. So each field that has a generated column gets a `CHECK` on `json_type(row_json, ...)`, not only the costs. `row_no` order is commit order.

**(d) The hashed bytes.**

| Option | The canonical export holds |
|---|---|
| 1 | the experiment's fixed row, then its ledger rows (data model §6.2) |
| 2 | option 1, plus a format number and the seal history |
| 3 | option 2, plus every run's exported bytes inline |

**Recommendation: option 2.** The file `records.jsonl`, in this order:

1. `{"table":"export","row":{"format":1}}`
2. `{"table":"experiments","row":{...}}`: the experiment ID, `manifest_sha256`, `plan_sha256`, `freeze_sha` (the first freeze; each ledger row carries the freeze it ran under), `git_commit`, `schema_version`.
3. One `{"table":"experiment_runs","row":<row_json parsed>}` per ledger row, `ORDER BY row_no`.
4. One `{"table":"seal_events","row":{...}}` per seal event with `n` below the seal being computed or checked, `ORDER BY n`.

Every line is serialised exactly as data model §6.2 says: `json.dumps(obj, sort_keys=True, separators=(",", ":"), ensure_ascii=False, allow_nan=False)` plus `"\n"`, UTF-8, no Unicode normalisation, one Python implementation.

**A consequence, stated on purpose:** an unseal followed by a seal changes the sha even if no ledger row changed, because the history grew. A report must then cite the new sha. Checking an older seal uses the events below that seal's `n`. While an experiment is unsealed, `snapshot` returns the sha of the bytes as they would be sealed now.

**Not in the hashed bytes, and why that is safe:** run contents are pinned through each row's `run_sha256`; the freeze through `freeze_sha`; `status.json` is derived; `rejected.jsonl` must be empty before a seal.

Reasons:
- **design:** a format number makes a later change of layout visible in the bytes.
- **design:** a report should not be able to hide that an experiment was reopened.
- **design (against option 3):** inlining runs would put observation text, which includes model output, into a file meant to be shareable.

Dropped: option 1 (no format number, and an unseal leaves no trace in the bytes). Option 3 (above).

Redo cost: 1 to 2 hours, plus re-sealing (seconds).

### D6. Where does seal history live, and what is `status.json`? (gap 4)

Seal history is append-only rows in the database. `status.json` is a derived, advisory file, rebuilt whole each time. Nothing appends to it and nothing trusts it as a record.

| Option | Seal history | `status.json` |
|---|---|---|
| 1 | The specs: `unseal` deletes the `seals` row and appends the reason to `status.json` | written by `finish`, appended to by `unseal` |
| 2 | `seal_events` rows: `seal` and `unseal`, each with a time, and a sha or a reason | rebuilt whole from one `snapshot` |
| 3 | rows only | no file |

**Recommendation: option 2.**

- An experiment is sealed when its latest seal event is a `seal`. Triggers on `experiments` and `experiment_runs` refuse any insert, update or delete while that holds.
- `seal_events` itself refuses every update and delete, and accepts an insert only with `n` one above the current highest. The connection sets `recursive_triggers = ON`, so an `INSERT OR REPLACE` cannot slip past a delete trigger.
- The seal is computed and inserted in one `BEGIN IMMEDIATE`.
- `unseal MANIFEST --reason "<line>"` inserts an `unseal` event. It deletes nothing.
- As data model decision (d) says, triggers stop accidents. Someone who drops a trigger is caught only by the sha in git.

`status.json` is written by `finish` and `unseal` from one `snapshot` call: build the object, write a temporary file in the same directory, `fsync`, `os.replace`. Its schema:

```json
{"schema": 1,
 "experiment": "sdlpop/sdlpop-memory-2",
 "written_at": "2026-12-02T10:11:12Z",
 "state": "complete",
 "verify": {"passed": true, "failures": [], "counts": {"<arm>": {"reader": 24, "writer": 18, "excluded": 1}}},
 "rows": 120, "planned": 120, "rejected": 0,
 "spend_usd": 2.14, "cap_usd": 4.0,
 "short_chains": [],
 "sealed": true, "records_sha256": "...", "ledger_sha256": null, "freeze_sha": "...",
 "seal_events": [{"n": 1, "event": "seal", "at": "...", "records_sha256": "..."}]}
```

- `state` is `incomplete`, `complete`, `stopped_at_cap` or `verify_failed`. After an `unseal` it is `incomplete` and `sealed` is false.
- `short_chains` lists replacement chains that ended with fewer than two notes. It replaces `too_little.txt` (F8).
- Before the experiment tables exist (gates rollout step 2), the same schema is written with `sealed: false`, `records_sha256: null` and `ledger_sha256` set, so a report cannot cite the wrong kind.
- **Who may rely on it.** The commit hook (G5) uses `state` to skip finished experiments, which only decides whether an early warning runs. G2, G3 and G4 read the database. A crash between the database commit and the file write leaves a stale file; the next `finish` or `unseal` rewrites it.

**G5 and a missing directory.** Gates §8 lets the hook pass when the experiment directory is missing. With the directory under the workspace (D14), a hook that cannot find the workspace would skip every check. So: if the workspace cannot be resolved, the hook runs the `pre` tests for every frozen experiment. It skips one only when it finds a `status.json` that says done.

Reasons:
- **design:** the specs call `status.json` "a copy for people" and also make it the only home of the unseal reason.
- **design:** a JSON object cannot be appended to. Rebuilding it whole removes the question.
- **design:** the file stays because the hook must answer "is this experiment done?" in seconds without the database.

Dropped: option 1 (the reason lives only in a copy). Option 3 (the hook would need the database).

Redo cost: 1 to 2 hours.

### D7. What is the MCP step contract?

A retried step is never applied twice. After a lost reply the connector looks the step up by its ID. If the player may have missed a result, the next call shows it again before anything new runs.

**(a) Which tools?**

| Option | Tools |
|---|---|
| 1 | one tool, renamed `step`, whose text may also be `look` or `help` |
| 2 | `step` sends an action; `look` and `help` are separate tools that change nothing; `note` and `notes` as today |
| 3 | one tool per button |

**Recommendation: option 2.** Reasons:
- **design:** the glossary says a step sends an action and a `look` is a turn with no step. With separate tools, "safe to repeat" is a property of the tool. Today it is a sentence in the server instructions (`src/mcp.rs:12-14`).
- **design:** the step count equals the number of `step` calls that succeeded, so a player can count its own budget.
- **design (a cost):** two more tool definitions in every prompt, roughly 100 tokens.

Dropped: option 1 (a tool named `step` that sometimes is not a step). Option 3 (button names in tool definitions break lexicon runs; `docs/playtrace-ui/agent-ux.md` §4.2).

**(b) How is a retry applied at most once?** As data model §4.2 and §4.4 specify, with additions marked **[new]**:

- The connector derives the **step ID**: `sha256(run_id, expected prior sequence, normalised action text)`. The model never supplies it.
- The daemon looks up `(run_id, step_id)`. Found with the same action text: it returns the saved receipt. Found with different text: it refuses (a bug, not a retry). Not found: it checks the run is open and the head equals the expected prior sequence, steps the engine, commits the step with its inputs, events, hashes and observation in one transaction, and only then replies.
- **[new]** A request with the same step ID that arrives while the original is in flight waits for it and gets the same receipt. A different `step` that arrives in flight is refused with `step_busy`. Today both get `act_busy` (F6). This needs the daemon to read requests on one thread while the engine works on another (D9).
- **[new]** If a commit returns an error, the daemon reads the step row back before it decides whether the step landed.
- **The expected prior sequence** is the connector's remembered head. It is the sequence of the last receipt the connector holds, whether or not the player has seen it. A normal step sends it and, on success, the remembered head becomes the new sequence. A retry of the same action sends the same value, because the remembered head moves only when a receipt arrives. A new connector reads the head from the store once, at start. If the daemon refuses a step because the store's head differs from the value sent, another session has stepped the run: the connector reads the head again and answers `run_changed`.

**(c) When has the player seen a result?** The connector cannot know that a reply reached the model. rmcp can drop a reply the handler already returned if a cancellation arrives first (`rmcp-3.12.0/src/service.rs:1571-1575`). So the rule is conservative:

- The connector keeps the last receipt as **pending**. It counts as seen only when the player's next call arrives and no cancellation has named the pending request. The connector learns of a cancellation through rmcp's `on_cancelled` handler, which **[exists]** (`rmcp-3.12.0/src/handler/server.rs:652`). The author read that handler and the drop of a cancelled reply; that the handler also fires for a request that has already returned is not confirmed, and `late_cancel_marks_unseen` (§5) tests it.
- A new connector for a run that already has played steps (a restart, or a resumed session) starts with the run's last receipt pending and unseen.
- When the pending receipt is unseen and the next call is:
  - the same action: it has the same step ID and gets the saved receipt;
  - a different `step`: it is answered with `error[unseen_result]` plus the receipt's text, and nothing new runs;
  - a `look`: it returns the receipt's text and then the current view.
- Each of those replies becomes the new pending receipt. Showing a result twice is harmless.

**(d) Where a reply can be lost.**

| Where | What happens |
|---|---|
| Between daemon and connector (a timeout or a broken socket) | The connector asks the daemon about the same step ID. The answer is the receipt, "in flight" (keep waiting, up to the step deadline), or "unknown" (send it once more). If the daemon is gone, the connector starts one, which rebuilds the engine from the committed steps, and asks again. |
| Between connector and MCP client, with a cancellation | Rule (c): the result is shown again. |
| The connector restarts, or a session is resumed | Rule (c): the last result is shown again. |
| The client drops the reply and sends no cancellation | Not detectable. The result counts as seen. A different next action runs on a state the player did not see; the same action runs a second time. |

| Option | Mechanism |
|---|---|
| 1 | never resend; report `result_lost` and let the player work it out (today) |
| 2 | derived step ID; the connector resends once (data model §4.4) |
| 3 | derived step ID; lookup by ID; a missed result is shown again |
| 4 | the player passes the sequence it last saw on every step |

**Recommendation: option 3, with one check before the next freeze.** The last row of the table decides how much option 3 is worth. A reviewer found Claude Code's documentation says the MCP tool timeout defaults to about 28 hours, that a per-server `timeout` overrides it, and that a call still running after 2 minutes moves to the background; it does not say whether a timeout sends a cancellation. None of that was verified here. The check: against the pinned Claude Code version, force a tool timeout and see whether the server receives a cancellation. If it does not, add option 4's optional parameter (about 2 hours and one wording change), since it is the only mechanism that closes the last row.

Reasons:
- **design:** a player should not choose an action from a state it has not seen. Option 2 covers a resend of the same action but not a different action after a missed result.
- **design:** a lookup cannot apply anything, so asking twice is always safe.
- **design:** `result_lost` asks the model to reason about ticks. The harness can answer that itself.
- **design (against option 4 as the default):** it costs tokens on every call and makes the model do bookkeeping the harness can mostly do.

Dropped: option 1 (the player guesses). Option 2 (no answer when the player sends a different action after a missed result). Option 4 as the default (above); it stays the fallback.

`quit`, where a role may call it (§7), closes the run at the current head. Closing a closed run answers "closed", so it needs no step ID.

**Timeouts must nest, with numbers in the launcher profile:** the step deadline is below the connector's wait, which is below the client's per-server tool timeout. Today the last two are both 600 seconds (`src/player.rs:47`, `players/claude-mcp/run-child.sh`). Rebuilding an engine by replay has its own, longer budget.

**Model-visible errors after this change:** `step_busy`, `unseen_result`, `run_closed`, `run_failed` (the game cannot be restarted), `run_changed` (the head moved because another session stepped this run; look before acting), and the usage errors. `result_lost` and `act_busy` are removed.

Redo cost: falling back to option 2 is deleting code, about 1 hour. Moving to option 4 is about 2 hours. Either changes the surface, so an experiment run under the wrong choice is re-run ($2 to $4).

### D8. Which transport carries steps in an experiment?

Experiment runs go through the MCP connector only.

| Option | Transports for experiment runs |
|---|---|
| 1 | the MCP connector and the shell stub |
| 2 | the MCP connector only; the CLI stays for operators and tests |
| 3 | the shell stub only (today, F9) |

**Recommendation: option 2.** Reasons:
- **design:** the stub is a fresh process per call. It has no memory, so data model §4.4 gives it a head file, and it cannot see a cancellation at all.
- **design:** one transport means one retry contract and one surface to hash and pin.
- **design:** a player with a shell can try to read files; isolation then rests on the launcher's settings. A player with three tools cannot.
- **protects existing (rejected):** `sdlpop-memory-1` ran on the stub. The tool rename changes the surface in any case.

**Work this implies**, found by checking `players/claude-mcp` and `relay.sh`:

- The profile's agent prompt still says never to resend (F9). It, the allow lists and `--tools` name `act`; all change to `step`, `look`, `help`.
- The relay starts children with an empty environment, so it must pass the connector its run, game, notebook and role.
- The launcher sha in the ledger covers only `players/claude/` today. It must cover the profile actually used.
- The leak check scans the stub's text today. It must scan the surface instead.
- `agent-ingest` matches shell calls to steps by wall clock (F11). With steps as rows, the connector records each step's wall time itself; the match to model calls is only needed for turns.
- Note methods need model calls through the same launcher (D11).

The change is model-visible, so it is turned on at a freeze, as data model §4.4 requires.

Dropped: option 1 (two contracts and two surfaces). Option 3 (it cannot meet D7).

Redo cost: 3 to 4 hours to build the stub's head file after all, plus a re-run of anything played on the wrong transport ($2 to $4).

### D9. Who owns the game process, the run lock and the database writer?

**Option A.** One rule covers every kind of run: *the process that holds the engine holds the run's lock for as long as it holds the engine, and is the only process that commits that run's steps.*

For a run played through tools, that process is the **daemon**. `autoplay` and `session` hold the engine themselves (F5), so they take the same lock and call the same commit function, which keeps autoplay from being shut out.

| Option | Engine between steps | Lock holder | Writers on the database |
|---|---|---|---|
| A | kept, per run | the engine's process, for its life | one per live run |
| B | rebuilt per step by replay | each call | one per call |
| C | kept, all runs in one server | the server | one |

Why A:
- **design:** engine, lock and writer die together, so a crash cannot leave a lock without an engine or an engine ahead of the database.
- **design:** a killed client changes nothing. The daemon still commits and the retry reads the receipt.
- **design (against B):** B replays the whole run on every step. The research notes relay chains reach 15,000 to 30,000 ticks.
- **design (against C):** an experiment pins its binary in the freeze. One server per workspace would be a different build from the pinned one, so the freeze would no longer cover the code that steps the game. One server per pinned binary is option A with a new protocol on top. C also needs something to start and stop it, which does not exist.
- **design (against C):** C's two benefits are small here. A single writer matters little when commits take milliseconds and one relay runs at a time. A place to remember the head for memoryless clients is not needed after D8.
- **protects existing (not deciding):** A reuses `src/daemon.rs` and the relay's `daemon start`, `status` and `stop`.

The research left facts open under A, and the review found more. Each is settled here as **[new]**, with a test in §5.

1. **No client takes the run lock.** `note` takes the notebook's lock. `fork` reads its parent in one read transaction. The `act` CLI takes the lock only when it holds the engine itself, which after this design is the test-only one-shot path. `lock_if_run`, which skips the lock when there is no `trace.jsonl` (`src/run.rs:716`), is removed: a database run has no such file.
2. **`playtrace play` becomes a client of the daemon.** Today it spawns `act` children that may replay per call (F5).
3. **The lock settles the start race.** A starting daemon tries the lock without waiting, before it rebuilds the engine. If the lock is held, it exits saying the run is already served. Its starter then waits for the holder to become ready, up to the start timeout, because the holder binds its socket only after its replay.
4. **Requests are read on their own thread.** One thread reads requests and answers status and lookups from a table of in-flight step IDs. One thread owns the engine. Today the loop is serial (F14), so "in flight" and `step_busy` could not be answered.
5. **A step deadline.** A watcher thread kills the adapter when one step exceeds its wall-clock deadline. The daemon then commits nothing of that step and closes the run with `adapter_failed`. The adapter is started in its own process group so the kill cannot take the daemon with it (F14). The deadline must exceed the longest legitimate input.
6. **The socket stays in a private per-user directory, under a hashed name**, keyed by the workspace's real path and the run ID with a stable hash. The mechanism **[exists]** (`src/daemon.rs` `socket_path`), keyed by the run directory with a hash Rust does not keep stable across versions. This revises data model §4.1, whose path can exceed macOS's 104-byte limit and is reachable by anyone who can reach the workspace directory.
7. **The adapter child must not inherit the lock's file descriptor.** Rust's standard library opens files close-on-exec, so it should not. Not tested yet.

The Python experiment layer is a second writer process on the same file, in short transactions. That is allowed under A. Each connection sets its own `synchronous`, `fullfsync`, `busy_timeout`, `foreign_keys` and `recursive_triggers`, since only WAL mode persists in the file; a test asserts each opener does. `snapshot` is a read transaction and holds no write lock. A checkpoint that finds the database busy is retried, not treated as an error.

Dropped: options B and C, for the reasons above. Option D of the research (the client commits) was already ruled out there.

Redo cost: A to B is 3 to 4 hours. A to C is 2 to 3 days. Neither changes the surface, so no re-run.

### D10. What does MLflow read, and how do records map onto it? (gap 1)

MLflow reads sealed experiments only, from two files in the experiment directory. It is a one-way index: its whole store is one SQLite file that can be deleted and rebuilt.

**(a) What may MLflow read?**

| Option | MLflow holds |
|---|---|
| 1 | sealed experiments only, read from `records.jsonl` and `status.json` (data model §6.1) |
| 2 | any experiment whose last `verify` passed, sealed or not, tagged with its state (gates §10) |
| 3 | each run as it finishes |

**Recommendation: option 1.** The two spec lines differ in two cases, and this decides both. An experiment that passes `verify` as **incomplete** is not sealed, so it does not reach MLflow. Before the experiment tables exist nothing is sealed, so nothing reaches MLflow, `sdlpop-memory-1` included. Playtest runs and ad hoc runs never reach MLflow, because they belong to no experiment.

Reasons:
- **design:** the exporter then depends on the export layer alone, with no database and no gate code.
- **design:** an index that holds unsealed rows shows numbers that can still change, which gives two answers to one question.
- **design (a cost):** a running experiment, a pilot that was never sealed and legacy experiments cannot be searched in MLflow.

That cost touches how the owner wants to work, so the choice is also listed in §7.

Dropped: option 2 (the exporter would need the database and the gate code, and would show numbers that can change). Option 3 (rows nobody has checked).

Redo cost: about 2 hours to add option 2's unsealed mode with a read-only database lookup. No re-run.

**How the exporter knows the file is sealed.** `records.jsonl` cannot prove it, because the seal being made is not in its own bytes. The exporter reads `status.json` beside it and refuses unless `sealed` is true and its `records_sha256` equals the sha256 of the file.

**(b) The mapping.**

| Playtrace | MLflow | Notes |
|---|---|---|
| one sealed state of an experiment | an MLflow experiment named `<experiment id>@<first 12 hex of records_sha256>` | a re-seal makes a new one |
| one ledger row (one run) | an MLflow run named `<arm>-<role>-<idx>` | |
| an episode | metrics on that run | see (c) |
| a chain | a param on each run | not a parent run |
| `freeze.json`, `status.json`, the rehearsal table, the report | artifacts | |

A **param** is something the plan fixed before the run. A **tag** is identity, provenance or status. A **metric** is a measured number.

| Kind | Fields |
|---|---|
| Experiment tags | `playtrace.experiment`, `records_sha256`, `freeze_sha`, `manifest_sha256`, `plan_sha256`, `git_commit`, `schema_version`, `export_format`, `state`, `export_complete` |
| Run params | `idx`, `arm`, `role`, `chain`, `seq`, `checkpoint`, `note_method`, `model`, `note_model`, `step_budget`, `config_sha256` |
| Run tags | `run_id`, `chain_try`, `replaces`, `status`, `end_reason`, `step_grain`, `freeze_sha`, `binary_sha256`, `launcher_sha256`, `surface_sha256`, `run_sha256`, `nb_read`, and `mlflow.source.git.commit` |
| Run metrics | `steps`, `ticks`, `deaths`, `episodes` (the count), `cost`, `note_cost`, `probe_cost`, `notes_written` |
| Per-episode metrics | `episode_steps`, `episode_ticks`, `episode_death` (1 or 0), logged with MLflow's `step` argument set to the episode number |

Never sent: observation text, notes, finding text, turns. Ledger rows hold no model-visible text (data model §5), so the data-policy filter has nothing to remove; a test asserts it. MLflow holds counts, never a statistic the analysis defines.

**(c) Episodes: child runs or metrics?**

| Option | An episode is |
|---|---|
| 1 | a nested child run of its run |
| 2 | metrics on its run, indexed by episode number |

**Recommendation: option 2.** Reasons, both **design:** an episode has no params of its own, so a child run would be an empty shell around three numbers. And child runs multiply the rows in every comparison view. Two cautions: MLflow calls the metric index "step", which here is the episode number, hence the `episode_` prefix; and a run summary shows only the last value, so the series is read through the metric history.

**The store.** The exporter takes the store's path as an argument and always names it explicitly; the usual value is `sqlite:///<workspace>/mlflow.db`. Rebuilding means deleting that file and exporting again. That sidesteps MLflow's soft delete, which keeps a deleted experiment's name reserved. Each param is written once.

**Checked against MLflow's docs:** `log_metric` takes a `step`; param keys may be up to 250 characters and values up to 6,000. **From secondary sources only** (a GitHub issue, an example's output): a param cannot be re-logged with a different value, and `delete_experiment` is a soft delete that keeps the name reserved. **Not verified:** tag length limits, and which release made SQLite the default store. The exporter is built so that none of these matter: it writes each param once, never deletes, and names its store.

Redo cost for the mapping: under 1 hour, because the index is rebuilt from the export.

### D11. What is the note-method plug-in contract?

A **note method** is a declaration file and, optionally, one command the harness runs after a run closes. The harness makes every model call, writes the notes, reads the cost and fills the ledger fields. The plug-in never sees the database, and the analysis never sees the plug-in.

| Option | A note method is |
|---|---|
| 1 | code inside the relay, with its own ledger fields and its own arm id in the analysis (today, F4) |
| 2 | a declaration file plus an optional command with fixed JSON in and out; the ledger has only generic note fields |
| 3 | a new variant inside the Rust core for each method |
| 4 | declarations only, covering today's two methods, with no command until a third method exists |

**Recommendation: option 2.** Option 4 is not enough even today: reflection resumes the player's session, and the lmgame-style method makes one fresh call on a recap and cuts the reply. Those are two different procedures, so the command already has two users.

**The declaration**, `note-methods/<id>.toml`:

```toml
id = "reflection"
during_play = "off"          # "off" or "free": whether the player has the `note` tool while it plays
after_run = ["python3", "note-methods/reflection.py"]   # absent = nothing runs after the run
files = ["players/claude/reflect-a.txt"]                # prompts and templates the command reads
model = "haiku"
ceiling_usd = 0.10
```

The freeze's pin set (gates §5) is computed by walking Python imports from three scripts, which would not reach these files. **[new]** The pin set also takes every note-method declaration an arm names, its `after_run` script, its `files`, the launcher profile, and the surface.

**The after-run call** follows the convention autoplay plug-ins already use: `cmd... <input.json> <output.json>` (**[exists]**, `plugins/README.md`). The working directory is an empty scratch directory. The environment carries no workspace path.

Input:

```json
{"run_id": "...", "notebook": "<name>", "note_budget": 500,
 "tools": {"recap": ["..."], "notes": ["..."], "note": ["..."],
           "ask": ["..."], "resume": ["..."]}}
```

Each entry of `tools` is a ready-made command line the harness built, bound to this run and this notebook:

- `recap` reads the closed run as a player may see it (free of told text and mapped through the lexicon, **[exists]**).
- `notes` lists the notebook.
- `note` writes one note. It accepts the arguments the player's `note` tool accepts: `replaces`, `retract`, `claim` and `at`.
- `ask <prompt-file> <out.json>` makes one fresh model call through the pinned launcher, with no tools.
- `resume <prompt-file> <out.json>` continues the player's own session through the pinned launcher, with the reflect role, whose only tools are `note` and `notes`.

Output:

```json
{"ok": true, "failure": "none"}
```

`failure` is one of `none`, `recap_failed`, `no_note`, `truncated`.

**What the harness does, so the plug-in cannot:**
- It runs every model call. `ask` and `resume` write the model CLI's own JSON as a run file, and the harness reads the cost and the models from that file, as the relay does today (`relay.sh:257-270`). The plug-in reports neither.
- The core's `note` path stamps every note with the run, tick, source (the note method's id) and model, and enforces the note length budget.
- It counts the notes written by their stamp (this run, this source), not by the notebook's length and not from the plug-in.
- It checks the models and the cost against the manifest's `guards`, which stay the single source `verify` uses (gates §8). The declaration's `model` and `ceiling_usd` must agree with the guards, or the freeze refuses. An unknown cost is a failure.
- It writes the ledger fields, the same for every method: `note_method`, `note_method_sha256`, `note_launched`, `note_ok`, `note_failure`, `note_cost`, `notes_written`, `note_ids`.
- The plug-in's output and logs are kept as run files. Only their shas reach the ledger row, so no model text does.

**A probe** is a question asked after the run that writes no note, such as the recognition question. It uses the same contract with a `probes/<id>.toml` declaration, and fills `probe`, `probe_ok` and `probe_cost`.

**Costs become three generic fields:** `cost` (the play), `note_cost` and `probe_cost`. This revises data model §5, which types four costs, two named after note methods.

**How today's methods fit.** No notes: no declaration. Reflection: the command calls `resume` with its prompt. lmgame-style: the command calls `recap`, then `ask`, cuts the reply to 100 words, reads the previous note's id from `notes`, and calls `note` with `replaces`. Free notes during play: `during_play = "free"` and no command.

**The rule that replaces a failed writer run** keys on `note_ok`, with `note_launched` telling "never ran" from "ran and failed", as `writer_launched` does today.

Reasons:
- **design:** adding a note method today means editing the runner, the ledger's cost checks and the analysis (F4). Each is a place where a written claim and the code can drift apart.
- **design:** the harness derives what it can (counts, stamps, costs, models), which is the owner's standing rule. A cost the plug-in reported would be a number checked against itself.
- **design:** a plug-in with no database path and no say over ledger fields cannot change the store's schema. An analysis that receives only rows cannot branch on a plug-in. Tests hold both lines (§5, C5).
- **protects existing (rejected):** the reflect and writer blocks in `relay.sh` are tested by `test_relay.sh`. They become two plug-in scripts.

Dropped: option 1 (above). Option 3 (every new method would need a core release and a new binary pin). Option 4 (above).

Redo cost: 4 to 6 hours, plus re-running the arms that used a changed method ($1 to $3).

### D12. How are reviews and findings recorded, for both subjects?

A **review** is one **judge** applying one **rubric** to some evidence. A **finding** is one evidence-backed claim a review makes. Both subjects, the game and the player, use the same three tables. Reviews depend on the run store only, so a **playtest** needs no experiment.

| Option | Shape |
|---|---|
| 1 | files, as today: one review JSON per judge call (`schema/review.json`, `src/judge.rs`) and the note judge's own batch and result files (`scripts/stage_c/note_judge.py`) |
| 2 | `reviews`, `review_evidence` and `findings` in the workspace database, with a `subject` column |
| 3 | separate tables per subject |

**Recommendation: option 2.** The tables are in §4. The rules:

- `subject` is `game` (a playtest review) or `player`.
- Evidence rows name a run, and optionally an episode number, a tick range, a notebook entry or an artifact. A finding points at one evidence row.
- A finding has a kind: `defect`, `strength`, or `label` with a key and a value. The note judge's output fits as two `label` findings on one note: its kind and its correctness.
- Reviews are append-only. Judging again makes a new review.
- A judge is a model or a person. Whether a model judge can be trusted is an analysis question: compare its reviews with a person's reviews of the same evidence under the same rubric. The store holds no "calibrated" flag, because a stored conclusion goes stale. Until that comparison passes, a model judge's reviews are advisory, which is the owner's standing rule.
- A review's summary and its findings' text are the judge's output and may quote the player. They are stored under the judge model's data-policy permission and never go to MLflow.

**Not built now: linking reviews into an experiment's record.** When an experiment pre-registers a review as an outcome, it will need a link table and a line kind in the canonical export that pins each review by sha. That raises the export's format number. The next memory experiment's primary outcome needs no review, so this waits for a named reader. Until then the experiment layer touches no review table.

Reasons:
- **design:** both subjects share a judge, a rubric, evidence and findings. They differ only in what the conclusion is about. That is a column.
- **design:** blinding a judge to the arm is a property of what the judge is shown. It does not need a separate storage format with a key file kept apart.
- **design:** a playtest tests a game, not players, so review records must not sit above the experiment layer.
- **protects existing (not deciding):** `judge` and `review-report` read review files today. They read a projection until they move (data model §7, stage 7).

Dropped: option 1 (two formats, neither queryable with runs). Option 3 (two copies of the same columns).

Redo cost: 3 to 4 hours.

### D13. What is the rename plan?

Every new table, field and tool takes its glossary name now, while nothing is built. Old data keeps its old names and is read by two readers that already have to exist.

**New names** (left: today or the specs; right: this design):

| Where | Old | New |
|---|---|---|
| Player tool | `act` | `step`, plus `look` and `help` (D7) |
| Input text | `step 20 right` | `hold right 20` (the glossary's form) |
| Player text | "frames" | "ticks" |
| Prompt | "Play about N act commands" | "You have N steps" (shown only if the pre-registration says so, D3) |
| Run setting | `max_acts`, `ACTS` | `step_budget` |
| Errors | `act_busy`, `result_lost` | `step_busy`; `result_lost` removed (D7) |
| Tables | `commands`, `input_steps` | `steps`, `inputs` |
| Tables | `studies`, `attempts`, `seals` | `experiments`, `experiment_runs`, `seal_events` |
| Spec terms | command, command ID, attempt | step, step ID, ledger row |
| Ledger fields | `acts`, `study`, `run` (a path) | `steps`, `experiment`, `run_id` |
| Ledger fields | `reflect_cost`, `writer_cost`; `recognition_cost` | `note_cost`; `probe_cost` |
| Ledger fields | `reflect_ok`, `writer_ok`; `reflect_launched`, `writer_launched` | `note_ok`; `note_launched` |
| Code names | `study.py`, `studydir`, `relay.sh --study` | `experiment.py`, `expdir`, `--experiment` |
| Glossary | Episode and Truncated: "the action budget" | "the step budget" (the glossary's own Avoid list forbids "action budget") |

The code-name row is a **challenge** to a line both specs record: "In code names, `study` means an experiment." See §6. The directory `scripts/stage_c/` keeps its name; the glossary has nothing against it.

**The input grammar.** Every duration is in ticks, so one unit serves all inputs. `help` states the game's ticks per second.

```
hold <button> [<button>...] <ticks>     at least one button; the last word is the tick count
wait <ticks>                            no buttons
wait-until <kind>[key=value] [--max <ticks>]
tap <button> [--until <kind>[key=value]] [--max <taps>]
```

`wait` took seconds before; changing it removes a factor-of-tick-rate trap between `hold` and `wait`.

**Readers for old names in old data.** There are two, and no alias layer:

1. **Legacy run directories** keep their files and their words (`act` events, `frames`, `wall.jsonl`). The readers that read run directories today keep reading them. A new run's export is written in that same format plus `steps.jsonl` (D4), so one replay verifier reads both. When `workspace import` brings a legacy directory into the database, each `act` event becomes one step with one input, and the run is marked `step_grain = 'input'`. Call boundaries were never recorded, so they are not guessed.
2. **Legacy ledgers** are read only by `rows(legacy=True)`, which returns each row with its old field names. Only that experiment's own analysis, at its own commit, reads them.

Reasons:
- **design:** two vocabularies are how a spec comes to claim what the code does not do. The tables do not exist yet, so the right names cost nothing today and a migration later.
- **design:** the freeze pins whole files by path, so a file rename has to happen before a freeze.
- **design:** the run export keeps its old words so that one replay verifier covers old and new runs.
- **protects existing (not deciding):** the viewer and `bundle` keep reading the export unchanged.

Dropped: an alias layer that maps old field names to new ones on read. Nothing needs to compare a legacy ledger with a new one.

Redo cost: the table and field names are free now. The code-name rename is about 3 to 4 hours with its tests, before a freeze. Tool and input names are part of the surface: changing them after an experiment means that experiment's numbers are not comparable with the next one's, and a re-run costs $2 to $4.

**Model-visible text.** These are drafts. The exact wording is pinned by each experiment's freeze through `surface.json`. **[new]** `surface.json` must cover every string a player can read, not only tool definitions: `help`, the idle tip, error texts and fix lines (`src/main.rs`, `src/player.rs`). Button names are placeholders so the text is the same under a lexicon (§7, call 4).

- `step`: "Send one action to the game and get what you see next. The game is frozen between steps. `action` is one input, or several separated by ';' (up to 2000 characters), for example `hold <button> 10` or `hold <button> 10; hold <button> <button> 5`. All inputs are checked before any runs, and you see the game after the last one. Call `help` once for the inputs and this game's buttons. Returns plain text: the tick, the events, and what you see now. Send one step at a time and wait for its result. If a call fails, its text says whether anything ran."
- `look`: "See the game as it is now. Changes nothing, so it is always safe to repeat."
- `help`: "List the inputs and this game's buttons. Changes nothing."
- Server instructions: "You play one game run with `step`. The run is fixed for this session. If a result does not arrive, send the same step again: it will not run twice."

### D14. What is in the experiment directory, and where is it? (gap 2)

The experiment directory holds the files below and nothing else. No `plan.jsonl` is written anywhere. The directory moves under the workspace, which is a **challenge** to data model §12.1.

**(a) Contents.** Data model §5.3 and gates §8 each give a partial list, and neither matches what the relay writes (F8). The one list:

| Path | What it is | Kind |
|---|---|---|
| `bin/` | the pinned binary, its sha and commit | pinned input; its sha is in `freeze.json` |
| `freeze.json` | a copy made at the first start; every later start refuses a difference (G2) | copy of the git record |
| `status.json` | D6 | derived, advisory |
| `rejected.jsonl` | ledger rows the database refused | counted in spend; must be empty to seal |
| `records.jsonl` | the canonical export, written on demand | derived |
| `play/`, `scratch/` | per-run links and child scratch files, **[exists]** | scratch; safe to delete after the seal |
| `roots/` | pointers to the runs that chains fork from, **[exists]** | needed while forks and replays of those chains are wanted; gone once runs are in the database |
| `notebooks/` | notebook files and their before, after and first-try copies, until notebooks move into the database (stage 4) | record until stage 4; each ledger row pins the bytes it read by sha |
| `ledger.jsonl` | legacy experiments only | legacy record |

Files under `reports/<experiment>/` in the repo (the manifest, arm configs, pre-registration, `freeze.json`, the report) are the git side and are unchanged.

The alternatives were the two partial lists in the specs; both are dropped because neither matches what is written. Redo cost: under 1 hour, since the list is documentation plus one test of the directory's contents.

**(b) `plan.jsonl`.**

| Option | The plan file |
|---|---|
| 1 | written beside the manifest on every start (today, F7) |
| 2 | written into the experiment directory on every start (gates §8) |
| 3 | not written; the relay gets the plan from `build` at each start, and `experiment.py plan MANIFEST` prints it for review |

**Recommendation: option 3.** Reasons, both **design:** a file every start rewrites is neither a record nor safe to pin, and gates §8 already forbids `verify` from reading it. `freeze.json` pins the plan by `plan_sha256`. Redo cost: under 1 hour.

**(c) Location.**

| Option | The directory is |
|---|---|
| 1 | `<game runs_dir>/studies/<name>/` (data model §12.1, today) |
| 2 | `<workspace>/experiments/<game id>/<name>/` |

**Recommendation: option 2.**
- **design:** one root then holds everything a backup or a wipe must cover: the database, `runs/`, `files/` and `experiments/`.
- **design:** the path is a function of the workspace and the experiment ID, so no pointer is needed in either direction (D15), and the synced-folder refusal is checked once.
- **protects existing (weak):** the read API looks under `<runs_dir>/studies` today (`src/api/studies.rs`).

If the owner keeps §12.1, nothing else in this design changes. Redo cost: 1 hour either way.

### D15. How does every experiment command find its experiment? (gap 3)

Every experiment command takes `MANIFEST`: `plan`, `freeze`, `gate`, `verify`, `finish`, `unseal`, `export` and `snapshot`.

| Option | The handle is |
|---|---|
| 1 | the manifest path, for every command |
| 2 | the experiment directory, with a pointer file back to the manifest |
| 3 | the experiment ID, looked up in the database |

**Recommendation: option 1.** `study.load()` already derives the experiment directory from the manifest: **[exists]** (`study.py`, `load` returns `studydir`). The experiment ID is `<game id>/<name>`, both read from the manifest. In the library, `rows(exp)` and `snapshot(exp)` take the loaded experiment, where the specs wrote `rows(studydir)`. A legacy experiment is reached only by `verify --legacy LEDGERDIR`, which never derives a directory from a manifest.

Reasons:
- **design:** the manifest is the frozen, git-tracked identity of an experiment. A directory is a place on one machine.
- **design:** a directory-first handle needs a pointer back to the manifest, and a pointer can go stale. Today no such pointer exists.
- **design (against option 3):** the database would have to store a manifest path, which is machine-specific.

Dropped: options 2 and 3, for the reasons above.

Redo cost: 1 hour.

### D16. What enforces the layer boundaries?

SQLite's authorizer, switched on in tests, lets each layer touch only its own tables.

| Option | Enforcement |
|---|---|
| 1 | convention and review |
| 2 | an authorizer callback per layer in tests |
| 3 | one database file per layer |

**Recommendation: option 2.** Python's `sqlite3.Connection.set_authorizer` is in the standard library, and `rusqlite` offers the same behind its `hooks` feature, which data model §9 already needs for its crash tests (both checked against their docs by the review). Each layer's test fixture installs a callback, for the connection's whole life, that denies any table outside the layer's list, `ATTACH`, and schema changes. Each fixture also includes one deliberate out-of-layer read that must be denied, to prove the callback fires.

Reasons:
- **design:** a boundary that only a reviewer checks is the kind of written claim the gates exist to turn into tests.
- **design (against option 3):** it contradicts the one-database decision, which lets a ledger row be inserted and a run be read in one consistent view.

Dropped: option 1 (nothing fails when a boundary is crossed). Option 3 (above).

Redo cost: 2 hours.

## 4. Schema sketch

Tables and key columns only. Types, indexes and most checks are left to the build. One file, `schema/workspace.sql`, as data model §4.5 says.

**Run store**

```
games(id PK, name)                      game_builds(id PK, game_id, fingerprint_json)

runs(id PK,                 -- 32 hex, random
     build_id, label, header_json,
     clock,                 -- 'stepped' | 'realtime'
     parent_run, parent_tick,
     fork_seq,              -- steps inherited from the parent; 0 if not a fork
     step_budget,           -- NULL = none
     step_grain,            -- 'call' | 'input' (imported legacy run)
     head_seq, tick,
     closed, end_reason)    -- step_budget | quit | closed_by_harness | adapter_failed

steps(run_id, seq,          -- PK; seq is 1..head_seq with no gaps
      step_id,              -- UNIQUE(run_id, step_id); sha256(run, expected prior seq, action)
      action,               -- normalised text as requested
      tick_before, tick_after,
      wall_start, wall_end)

inputs(run_id, start_tick,  -- PK; inputs tile [0, runs.tick) with no gap or overlap; ticks > 0
       ticks, buttons_json,
       step_seq)            -- NULL when no step caused it (a human run, a harness press)

events(run_id, tick, ordinal,   -- PK; the writer assigns ordinal within a tick
       kind, standard_kind, span, data_json)

hashes(run_id, tick, hash)  -- PK(run_id, tick); a second hash at a tick must equal the first

observations(run_id, n,     -- PK
             step_seq,      -- NULL for a `look`
             tick, text, sha256, view_format)

turns(run_id, n,            -- PK
      source,               -- 'tool_loop' | 'ingest'
      model, wall_start, input_tokens, output_tokens, cost_usd,
      step_seq)             -- NULL: a turn with no step

run_files(run_id, name, sha256)         artifacts(sha256 PK, format, location, policy)
notebook_entries(name, seq, ...)        -- stage 4 of the data model, unchanged
```

There is no `episodes` table (D3). Triggers refuse new steps, inputs, events and hashes for a closed run.

**Experiment layer**

```
experiments(id PK,          -- '<game id>/<name>'
            manifest_sha256, plan_sha256, freeze_sha, git_commit, schema_version)

experiment_runs(row_no PK AUTOINCREMENT,        -- commit order
                experiment, row_json,           -- one ledger row; CHECK json_valid
                -- generated from row_json and indexed, each with a json_type CHECK:
                idx, arm, role, chain, seq, chain_try, replaces, run_id, status,
                steps, deaths, cost, note_cost, probe_cost,
                UNIQUE(experiment, idx))

seal_events(experiment, n,  -- PK; append-only, n gapless
            event,          -- 'seal' | 'unseal'
            records_sha256, reason, at)
```

A ledger row's fields, grouped. `verify`'s dict of expected types (gates §8) lists every one.

- **Place in the plan:** `idx`, `arm`, `role`, `chain`, `seq`, `chain_try`, `replaces`, `checkpoint`, `step_budget`, `nb_src` (the name of the notebook the plan says to read).
- **Pins:** `run_id`, `run_sha256`, `freeze_sha`, `manifest_sha256`, `config_sha256`, `binary_sha256`, `launcher_sha256`, `surface_sha256`.
- **Counts from the run store (D4):** `steps`, `ticks`, `deaths`, `episodes` (the list), `first_death_step`, `end_reason`, `step_grain`, `measures`.
- **Notebook:** `nb_read` (the notebook's name, the chain try, how many entries the reader saw, and the sha of those bytes), `nb_pre_seq`, `nb_post_seq`.
- **Note method and probe (D11):** `note_method`, `note_method_sha256`, `note_launched`, `note_ok`, `note_failure`, `notes_written`, `note_ids`; `probe`, `probe_ok`.
- **Costs:** `cost`, `note_cost`, `probe_cost`.
- **Outcome of the run as a run:** `status`, `leak_hits`, `model`, `note_model`, `wall_start`, `wall_end`.

**Reviews**

```
reviews(id PK, subject,     -- 'game' | 'player'
        rubric, rubric_version, rubric_sha256,
        judge_kind,         -- 'model' | 'person'
        judge_name, judge_model,
        score,              -- 1..5, NULL = not assessable
        verdict, summary, capped, created)

review_evidence(review_id, n,   -- PK
                run_id, episode_n, tick_from, tick_to, notebook, note_id, artifact_sha256)

findings(review_id, n,      -- PK
         kind,              -- 'defect' | 'strength' | 'label'
         severity, label_key, label_value, description, quote, evidence_n)
```

## 5. Layer contracts and their tests

Dependencies point one way: run store ← experiment layer ← gates and analysis ← exports. Note methods and reviews plug in beside them and depend on the run store only. Each contract names what a layer promises, what it may touch, and the tests that hold it. Rust tests live in `tests/`; Python tests run under pytest, as the gates spec decided. None of these tests exists yet.

### C1. Run store (Rust)

**Owns:** `games`, `game_builds`, `runs`, `steps`, `inputs`, `events`, `hashes`, `observations`, `turns`, `run_files`, `artifacts`, `notebook_entries`.
**Offers to the layers above:** `run_counts(run_id)` as JSON (D4), the run export, and a projection. Nothing above it writes its tables or reads them with its own SQL.

| Promise | Test (`tests/run_store.rs`) |
|---|---|
| A step is committed whole or not at all | `step_is_all_or_nothing` (abort from a commit hook) |
| The same step ID returns the saved receipt and the head does not move | `retry_returns_saved_receipt` (abort after the commit, before the reply) |
| The same step ID with different action text is refused | `same_id_other_text_is_refused` |
| Two callers with one step ID: the loser gets the winner's receipt | `same_id_race_returns_one_receipt` |
| A stale expected prior sequence is refused and nothing is stored | `stale_sequence_is_refused` |
| Sequences have no gaps; inputs tile the ticks | `sequence_and_ticks_are_contiguous` |
| A step of zero ticks commits, with no input row and no key clash | `zero_tick_step_commits` |
| A `;` action, a `tap` and a `wait` are each one step; `look` or `quit` inside an action is refused | `one_call_is_one_step` |
| `look` and `help` never move the head | `reads_make_no_step` |
| The step that spends the budget closes the run | `budget_step_closes_run` |
| A retry of that last step still gets its receipt | `retry_of_budget_step_returns_receipt` |
| A restarted daemon keeps a closed run closed | `restart_keeps_run_closed` |
| A closed run refuses new rows | `closed_run_is_immutable` |
| Episode rules: a death ends one; a death on the last step leaves no empty episode; a fork's first episode starts at the checkpoint | `episode_rules` |
| A fork's counts use played steps and ticks only, and it inherits no closed state | `fork_counts_only_played_steps` |
| `run_counts` equals a count over the run export, and `run_sha256` equals the sha of the written export files | `counts_and_sha_match_export` |
| The run export replays | `export_replays` |
| An input is accepted with no step | `input_needs_no_step` |
| A legacy directory imports with one step per input | `legacy_import_keeps_input_grain` (`tests/import.rs`) |

### C2. Step contract (connector and daemon)

**Promise:** a retry never applies an action twice, and a result the player may have missed is shown again before anything new runs (D7).

| Promise | Test (`tests/mcp.rs`) |
|---|---|
| A reply lost between daemon and connector is recovered by lookup; the step ran once | `lost_reply_applies_once` |
| A cancelled call followed by the same action applies once | `cancelled_then_same_action_applies_once` |
| A cancelled call followed by a different action gets `unseen_result` and nothing new runs | `cancelled_then_other_action_gets_unseen_result` |
| A cancellation that arrives after the handler returned still marks the result unseen | `late_cancel_marks_unseen` |
| A new connector on a run with played steps shows the last result first | `new_connector_shows_last_result` |
| After a missed step, `look` returns that step's text and then the view | `look_after_missed_step_shows_it` |
| The same step ID arriving in flight waits and gets the same receipt | `same_id_in_flight_waits` |
| A different step arriving in flight gets `step_busy` | `other_step_in_flight_is_busy` |
| Every player-readable string is in `surface.json` | `surface_covers_all_player_text` (`tests/surface.rs`) |

### C3. Ownership (D9)

| Promise | Test (`tests/daemon.rs`) |
|---|---|
| Whoever holds the engine holds the lock, autoplay included | `engine_holder_holds_lock` |
| A second daemon for a served run exits, and its starter waits for the first and becomes a client | `second_daemon_becomes_client` |
| A wedged adapter closes the run within the step deadline; nothing of the step is stored; the daemon survives the kill | `wedged_adapter_closes_run` |
| A status request is answered while a step runs | `status_answers_during_step` |
| The lock is free after a daemon is killed while its adapter lives | `lock_free_after_daemon_kill` |
| `note`, `fork` and the `act` client take no run lock | `clients_take_no_run_lock` |
| Every opener sets the per-connection settings | `openers_set_pragmas` (Rust and Python) |

### C4. Experiment layer (Python)

**Owns:** `experiments`, `experiment_runs`, `seal_events`.
**May read from the run store:** `run_counts` only.
**Offers:** `snapshot(exp) -> (rows, records_sha256)` and `rows(exp)`.

| Promise | Test (`test_experiment_layer.py`) |
|---|---|
| A ledger row is inserted in one transaction, with its `idx` | `test_row_insert_is_one_transaction` |
| A cost or an index field stored as a string is refused | `test_string_fields_are_refused` |
| A refused row goes to `rejected.jsonl` and blocks the seal | `test_rejected_row_blocks_seal` |
| A sealed experiment refuses inserts, updates, deletes and `INSERT OR REPLACE` | `test_sealed_experiment_refuses_writes` |
| `seal_events` refuses updates, deletes and a stale `n` | `test_seal_events_are_append_only` |
| An unseal adds an event and deletes nothing; the next seal has a new sha | `test_unseal_keeps_history` |
| An older seal can still be checked after later events | `test_old_seal_recomputes` |
| The layer touches only its own tables | `test_experiment_layer_touches_only_its_tables` (authorizer, D16) |
| The plan's bytes do not depend on where the checkout is | `test_plan_bytes_do_not_depend_on_location` |

### C5. Note methods and probes (beside the layers)

| Promise | Test (`test_note_method.py`) |
|---|---|
| A third, made-up method runs end to end and the schema is unchanged | `test_new_method_changes_no_schema` (the sha of `sqlite_master` before equals after) |
| The plug-in's environment has no workspace path | `test_plugin_has_no_workspace_access` |
| Cost and models come from the model CLI's JSON, not from the plug-in | `test_note_cost_comes_from_cli_json` |
| The harness counts notes by their stamp | `test_notes_are_counted_by_the_harness` |
| A cost over the ceiling, or unknown, fails closed | `test_cost_over_ceiling_fails_closed` |
| The freeze pins a note method's declaration, script and files | `test_pin_set_includes_note_methods` |
| Renaming every note method changes no analysis output | `test_analysis_ignores_note_method_names` |

### C6. Gates and analysis (Python)

**May read:** the experiment record through `rows(exp)` or `snapshot(exp)` only; the plan through `build`; nothing else for a pre-registered measure.

| Promise | Test (`test_gates.py`) |
|---|---|
| One reader: any other database or ledger access during `verify` or `analyse` raises | `test_one_reader` |
| A failing check blocks the runner | `test_failing_check_blocks` (from gates §3) |
| The rehearsal's simulated rows pass the real insert and the real type checks | `test_rehearsal_rows_pass_the_real_insert` |
| The rehearsal draws one effect per chain from the plan rows, for a chain arm, a transfer arm and an arm with no chains, in every world | `test_rehearsal_clusters_by_plan_chain` |
| `analyse` refuses an unsealed experiment | `test_analysis_refuses_unsealed` |
| `verify` fails a row whose steps exceed its budget, and an experiment that mixes step grains | `test_verify_checks_budget_and_grain` |
| The commit hook does not skip checks when the workspace cannot be found | `test_hook_fails_closed_without_workspace` |

### C7. Exports

**May read:** `snapshot(exp)` for the canonical export and `status.json`; those two files alone for MLflow.

| Promise | Test (`test_exports.py`) |
|---|---|
| The canonical bytes are pinned for a fixture | `test_canonical_bytes` (from data model §6.2, extended to the four line kinds of D5) |
| The sha from `snapshot` equals the sha of the written file | `test_snapshot_sha_equals_file_sha` |
| `status.json` is rebuilt whole, and a crash mid-write leaves the old file | `test_status_json_is_replaced_not_appended` |
| MLflow export works with no workspace set | `test_mlflow_reads_only_two_files` |
| MLflow export refuses when `status.json` is unsealed or its sha differs from the file's | `test_mlflow_refuses_unsealed` |
| No string longer than a path or a sha reaches MLflow | `test_mlflow_sends_no_text` |

### C8. Reviews (beside the layers)

| Promise | Test (`tests/reviews.rs`) |
|---|---|
| A review is never updated | `review_is_append_only` |
| A game review and a player review use the same tables | `both_subjects_share_one_shape` |
| A review can exist with no experiment | `review_needs_no_experiment` |

### C9. Legacy readers

| Promise | Test |
|---|---|
| `rows(legacy=True)` returns old field names unchanged and is the only reader of `ledger.jsonl` | `test_legacy_rows_keep_old_names` |
| A legacy run directory still replays with today's verifier | covered by the existing replay tests |

## 6. Where this design changes a spec, and where it challenges a recorded decision

**Challenges** (a recorded decision this design thinks is a flaw):

1. **Experiment directories under each game's `runs_dir`** (data model §12.1). Recommended: under the workspace (D14). The flaw is two roots for one experiment's state. It is small, and the rest of the design does not depend on it.
2. **"In code names, `study` means an experiment"** (both specs, §2). Recommended: rename files, flags and tables to `experiment` before the next freeze (D13). The flaw is that the glossary says to avoid "study" while every new name would use it.

**Revisions** (spec detail this design replaces, with the reason given in the decision):

| Spec line | Becomes | Decision |
|---|---|---|
| Data model §4 and decision (i): events, hashes and wall stamps as JSON columns on a command row | rows keyed by tick | D2 |
| Data model §2, §4: "command", "command ID", tables `commands`, `input_steps` | step, step ID, `steps`, `inputs` | D13 |
| Data model §4: `quit` and reads sharing the command path | `quit` has no sequence; the `step` tool refuses anything but inputs | D1, D7 |
| Data model §4.1: socket at `<workspace>/runs/<run id>/daemon.sock` | hashed name in a private directory | D9 |
| Data model §4.4: head file for the shell stub; the connector resends once | no stub in experiments; lookup by step ID; a missed result is shown again | D7, D8 |
| Data model §5: four typed costs; `trace_sha256`, `wall_sha256` | three generic costs; `run_sha256` | D11, D4 |
| Data model §5: JSON-type checks on the four costs | on every field with a generated column | D5 |
| Data model §5.1, gates §8: `unseal` deletes the seal and appends to `status.json` | `seal_events`; `status.json` rebuilt | D6 |
| Data model §5.3 and gates §8: experiment directory contents; `plan.jsonl` | one list; no plan file | D14 |
| Data model §6.2: export holds one experiment row and the ledger rows | plus a format number and seal history | D5 |
| Data model §8: observation and review records deferred | observations built with the run store; reviews beside it | D2, D12 |
| Gates §5: pin set from Python imports, manifest, configs, pre-registration | plus note-method files, launcher profile, surface | D11 |
| Gates §7: the rehearsal writes runs in the trace format | it writes ledger rows | D4 |
| Gates §8 (G5): a missing experiment directory passes | only a `status.json` that says done skips | D6 |
| Gates §8, data model §5.1: `verify MANIFEST` but `unseal STUDYDIR`; `rows(studydir)` | `MANIFEST` everywhere; `rows(exp)` | D15 |
| Gates §10: MLflow reads "after G3 passes" | sealed experiments only | D10 |

Everything else in the two specs is treated as settled.

## 7. For the owner

Only the calls that are yours to make. Each says what it changes in the design.

**Tool text** (the six calls the hand-off names)

1. **The `unseen_result` wording.** `result_lost` is removed (D7), so the question moves to its replacement. Draft: "error[unseen_result]: your previous step did run, and its result is below. Nothing new ran. Read it, then send your next action."
2. **The note length budget.** Today's text says about 500 characters, the connector allows 1,500 bytes and the notebook 2,048 (F13). The design needs one number and one unit. It is recorded on the run and enforced in the core's `note` path, for players and note methods alike (D11).
3. **Whether to tell players their claims are checked.** The `notes` description says so today. Checking is a core feature either way. The design treats the sentence as treatment text that each pre-registration fixes; your call is the default.
4. **Real button names in tool examples.** The drafts in D13 use `<button>`, because tool definitions must read the same under a lexicon. Real names would live in `help`, which is already mapped. Say if you want real names in the definitions for runs without a lexicon; that makes definitions differ per game.
5. **Whether a player may `quit`.** The design supports both. If yes, `quit` is a fourth tool, a quit run ends with a truncated episode and end reason `quit`, and players end up with different amounts of play by their own choice. My default: no in experiments, where the step budget ends the run (D3); yes in playtests.
6. **The adapter-smoke `hint:` line.** The smoke brief tells the player to "Read every `hint:` line" (`skills/write-playtrace-adapter/SKILL.md:293`). Strict runs hide hints, so the line is false there. Keep it or drop it. It has no effect on the base layer.

**How you want to work**

7. **MLflow shows sealed experiments only** (D10). You would not see a running experiment, an unsealed pilot or `sdlpop-memory-1` there. If you want those searchable, option 2 costs about 2 hours.
8. **`wait` counts ticks, not seconds** (D13). It removes a unit trap and changes a habit.

**Approvals**

9. **The two challenges in §6:** the experiment directory under the workspace, and renaming `study` to `experiment` in code names.
10. **Experiments move to the MCP connector** (D8), and **the harness ends a run at its step budget** (D3). Both change what every player experiences, and new step counts are not comparable with `sdlpop-memory-1`'s `acts` (D1).

## 8. Assumptions and things not verified

- **The 14-item tool-description review was not found.** `git grep` over all 15 refs of the repo found only the hand-off line that names the six owner calls (`docs/handoff-2026-11-28-night.md:27` (not published)). If the review lists design-relevant items beyond those six, they are not covered.
- **"Adapter-smoke `hint:` line"** is taken to mean the sentence in the adapter skill's smoke brief (§7, call 6).
- **Claude Code's behaviour on a tool timeout** was not verified: whether it sends an MCP cancellation, its default timeout, and its move of long calls to the background. D7 names the check to run before the next freeze and the fallback if it fails.
- **The adapter child does not inherit the lock's file descriptor:** expected, not tested (D9, `lock_free_after_daemon_kill`).
- **MLflow:** tag length limits and the release that changed the default store were not verified. The exporter depends on neither (D10).
- **Episode boundaries** assume adapters declare the `fail` and `success` standard kinds (D3).
- **Found by a reviewer reading the code and not re-read by the author:** the second half of F9 (the MCP profile's prompt), F14's process-group point, and that Rust's default hasher is not stable across versions (D9, item 6). The 600-second client timeout in `players/claude-mcp/run-child.sh` was re-read.

## 9. What must exist before the next memory experiment, and how its plan would use these contracts

**Build order.** The next experiment needs steps as rows, so it cannot run on stage 1 of the data model alone. It needs the experiment tables and gates (stage 1 with the gates' rollout), the run store with the daemon as owner (stage 2), the connector's step contract (stage 3) and notebooks in the database (stage 4). Nothing here reorders those stages.

**One change to stage 1.** The data model calls stage 1 Python only, with ledger rows pointing at run directories. `run_counts` is Rust, so stage 1 gains one small Rust command: `run_counts` over a run directory. It reports `step_grain = 'input'`, and the ledger row's `run_id` holds the spec's `dir:<path>` reference until stage 2. Nothing sealed in stage 1 can be mixed with later runs, because `verify` refuses mixed grains.

**A cost to plan for.** The pilot's base rate is deaths per `act` under the old count (F1). Old runs never recorded call boundaries, so that rate cannot be converted. The next plan's Model section needs a short pilot under the new step, at roughly $1.

**The plan in MIDA, using only these contracts:**

- **Model.** Base deaths per step or per tick, chain SD and the rates of zero-step, invalid and failed-note runs go in the manifest's `[rehearsal]` table. The rehearsal draws one effect per chain from the plan rows and writes ledger rows through the real insert (C6).
- **Inquiry.** Any quantity built from `steps`, `ticks`, `deaths`, `episodes` and `first_death_step` per run, by arm and chain. Those are ledger fields (D4). A further measure is added by name (D4, `measures`).
- **Data strategy.** Arms name a note method by its declaration file (D11). Each planned run has an arm, role, chain, position and step budget, which the harness enforces (D3). Exclusions are ledger fields: `status`, `leak_hits`, `steps = 0`. Readers record which notebook entries they saw (`nb_read`). Players use `step`, `look` and `help` through the connector, with the surface pinned by `surface_sha256` (D7, D8).
- **Answer strategy.** The analysis reads `rows(exp)` and nothing else (C6). Whatever test the plan picks gets its exposure as `steps` or `ticks` and its clusters as `chain`. For an arm with no chains, the plan says how readers are grouped, using the **analysis seed**; the base layer does not decide that, and no contract here provides it.
- **Diagnosis.** The rehearsal's table, as gates §7 says.
- **Report.** It cites `records_sha256` from a sealed experiment (D5, D6). MLflow is filled from that export and `status.json` (D10).

## 10. Review record

Draft 1 was reviewed on 2026-11-29 by five lenses: SQLite durability, research provenance and gates, step contract and daemon mechanics, why-auditor, prior art. The brief said experiments cost a few dollars and can be re-run, and that a reason which only protects existing code is weak. Draft 2 applied the findings; it has not been re-reviewed. Changes:

- **Episodes are derived, not stored.** The stored table had one reader and needed a test to prove it matched its own derivation (D3).
- **The retry order on a closed run, zero-tick steps, hash and event keys, and a closed run's immutability** were unspecified (D2, D3).
- **`run_sha256` did not cover call boundaries.** The run export gains `steps.jsonl` (D4).
- **The connector cannot know a reply was delivered.** rmcp can drop a reply after the handler returns. A result now counts as seen only when the next call arrives uncancelled, and a new connector shows the last result first (D7).
- **The daemon needs a second thread** for lookups and status; the step deadline must not kill the daemon; the `act` client and `play` must stop taking the lock or replaying (D9).
- **A plug-in must not report its own cost or models, and cannot resume a session by itself.** The harness now supplies `ask` and `resume` and reads the cost from the model CLI's output (D11). The pin set gained note-method files.
- **Reviews are no longer linked into the experiment record** until an experiment needs it; the link broke the experiment layer's own boundary (D12, C4).
- **The MLflow exporter could not prove a file was sealed** from the file alone; it now reads `status.json` too, and writes to its own SQLite file (D10).
- **The commit hook could skip every check** once the directory moved; fixed (D6).
- **`step` must refuse non-inputs; `wait` and `hold` used different units; the surface hash must cover runtime strings** (D1, D13).
- **Ledger fields** gained `checkpoint`, `step_budget`, `nb_src`, `step_grain`, `first_death_step`, `measures`, `note_launched`, `note_failure`, `note_ids` and the probe fields (§4).
- **Scope:** autoplay and human-run columns and tests were cut back to what keeps them possible; exposure in steps or ticks is left to the plan; the directory rename was dropped; redo costs now include re-runs.
- **Facts F1, F5, F6, F9 and F10 were corrected**, and F14 added.

Left open by the review and not changed: a reviewer suggested a cap on ticks per step as a run setting. That is a data-strategy choice for the next plan; the store already records ticks per step.


## 11. Owner session outcome (2026-11-30, wayfinder "Base-layer decisions with the owner")

This section overrides the sections above wherever they disagree.

**About "recorded decisions".** The owner set the intent: what the tool is for, cheap re-runs, keeping old runs, and the vocabulary. Technical choices that earlier specs label "owner decided" (folder layout, the code name `study`, and the like) were agent recommendations the owner accepted in bulk. Treat them as defaults that any design may change with reasons. They are not owner commitments. So §6's "challenges" are ordinary design changes.

**Player experience (owner answered)**
- D1 accepted: one step = one action call.
- D8 changed: the no-double-step guarantees live in the daemon. The MCP connector and a CLI are both thin front ends over it. Each run records its `transport`, and an experiment pins one. MCP vs CLI, including context cost, can then be tested as an arm. The CLI front end gets built when the first experiment wants it (about 3–4 h for its head file). Ideas taken from CLI-Anything: `--json` on every command, a cheap `status` command that answers "did my last step run?", and a short skill file for discovery.
- D3 accepted, with additions:
  - The step budget is enforced by the harness. Whether the player sees it is a plan setting (`hidden` / `told at start` / `shown every step`), default `hidden`.
  - Each run has a turn cap of about 3× its step budget. It is never shown to the player. A run that hits it ends with `turn_cap`, and `verify` flags it. The dollar ceiling stays as a separate backstop.
  - `verify` flags any run that ended below its budget for a reason other than death or quit (dispute 5).
- Dispute 6: a death stops the step. The remaining inputs are dropped, the result tells the player so, and the step belongs to the episode it started in.
- Quit: not allowed in experiments, allowed in playtests.

**Taken as recommended (internal; the owner saw no issue)**
- D2, D3 (episodes derived), D4 without `measures` (dispute 8), D5.
- D6 with dispute 2 fixed: the MLflow exporter checks the last `seal_events` row in the database, not `status.json`.
- Dispute 4 fixed: the commit hook runs an experiment's `pre` tests only when files under its `reports/<experiment>/` are staged, and passes if the workspace isn't found.
- D14 (experiment folder under the workspace, no `plan.jsonl`), D15, D16.
- D7 with dispute 3 adopted (look up the step at `prior+1` and compare action text; no `step_id` column), which also fixes dispute 1. Dispute 9 is closed: the next call yields before reading the cancellation flag.
- D9 option A, with dispute 7 adopted (no reader thread or in-flight table; keep the step-deadline watcher).
- D10 with dispute 12 adopted (one MLflow experiment per ID, the sha as a tag, and the store path always given as an argument).
- D11 with dispute 11's wording (the plug-in boundary is a convention, not a sandbox).
- D12 kept as the agreed shape, built when the judge first writes reviews (dispute 10).
- D13, including `study` → `experiment` in code names and `wait` in ticks.

**Tool text (§7):**
- `unseen_result`: the draft wording.
- Note limit: 500 characters, recorded on each run and enforced; a plan may change it.
- Telling players their claims are checked: a plan setting, default not told.
- Tool descriptions use `<button>`, and real button names appear in `help`.
- The smoke brief keeps its `hint:` line.
- MLflow shows sealed experiments only.

**Playtest report (what a game developer gets):**
1. A short verdict.
2. A prioritised list of findings (bug, difficulty spike, confusing moment, strength). Each says how many players hit it and links to the exact moment: episode, tick and replay clip.
3. A progress funnel: how far players got, with time and steps per level.
4. A map of where players died or got stuck.
5. Short quotes of the player's reasoning at those moments.
6. A top-three list of fixes.
7. A banner saying the model judge's findings are advisory until checked against a person's reviews.

D12's records carry all of this. The report format is built with the judge.


## 12. Build outcome (2026-12-01)

This section records what the build changed or completed. Where it disagrees with sections 1-10, it wins; section 11 (the owner's decisions) still wins over this section.

The decision record of the whole build, numbered, with a why and an if-wrong for each ruling, is `docs/base-layer-rulings.md`. Correction to section 3 (the socket): it lives in `<workspace>/sockets`, or in `/tmp/playtrace-sockets-<uid>` when the workspace path is too long for a socket name, not in a "per-user directory" (ruling 112).

**Where the work is.** The build ran on two branches that were merged. `claude/base-layer` holds the Rust run store, the daemon and the legacy import (last commit `d033741`). `claude/base-layer-exp` holds the experiment layer, the gates, the note-method runner, the MCP step tools and the relay, and since the merge commit `808e197` it is the one complete tree. The relay on MCP (Task 4.1) is commits `de6707e`, `046c6c8`, `9db6ce5` and `4a5617c`; its fix round is `22d4d3b`, `0abe241`, `b663634`, `1eef6c7` and `d284492`; the two Phase 2 fix rounds are `692995f` and `2e6f357`. The unified tree is `claude/base-layer-exp`; its last commit is the one that brought this section up to date, after the last fix wave and the structural pass. Nothing is pushed or merged into `main`; that is the owner's call. `.superpowers/` (the controller's ledger and task reports) is scratch and is not committed. Section "Known limits and what is still owed" at the end lists what is not done.

**How to read the entries.** Each entry says what was decided, why, and what it costs if wrong. "Cost if wrong" says whether a player-visible surface changes. If it does, an experiment run under the wrong choice must be re-run (design: $2 to $4). Hours are given only where the record gives them. Otherwise the entry says "a code change" and names what it touches.

### Summary: what matters most for the next experiment

1. **The run directory is a copy, the database is the record.** The directory stays where the game finds it and is rebuilt from the database. A step is appended to the files, then committed, then answered; one recovery action rebuilds the files. The design and the plan said "commit first". The code cannot do that, because the player's text is built from the files the step just wrote (D9 entries).
2. **Three player-visible defaults changed.** With `claims_told = false` (the default) a player sees notes with no status tags, so it no longer sees that claims are checked. This follows the owner's decision in section 11 ("default not told"), but it differs from earlier runs, which always showed the tags. With `budget_shown = hidden` the player's prompt no longer names a step count and the result no longer says why a run closed. A death stops the step for every kind of step, and the result says so. An experiment that wants the old behaviour must say so in its plan, and an experiment compared with `sdlpop-memory-1` is not comparing like with like on these three.
3. **Experiment records can never be edited.** Rows are append-only by trigger. Each seal records the last row it covers, so every seal can be checked again later. The analysis reads one call, `sealed_snapshot`. `freeze_sha` is written when the experiment row is inserted, so a changed freeze needs a new experiment name. A botched start is a new name, not a reset.
4. **The gates fail closed.** A check counts only if its tests report PASSED. A freeze needs the rehearsal record and the pin set must be fully computable. A crashed relay never seals.
5. **Note methods are run by the harness and counted by stamp.** The harness makes the model calls and reads cost and models from the CLI's own output. A note counts for a method only if the harness stamped its source. The plug-in boundary is a convention, not a sandbox (section 11).
6. **The whole path has run end to end on the mock game and never against a real model.** The relay on MCP (Task 4.1) is built, reviewed and fixed. `scripts/stage_c/test_relay.sh` passes 10 cases: gate, start, fork, play through MCP with a stub player, note method, ledger row, finish and seal, the plumbing case, and the crash and signal paths. Two real-data checks were made (`docs/base-layer-checks.md`, checks 2 and 3). The paid pilot (Task 4.3) was not run: it needs the owner's approval to spend, and the real base rate is still owed before the next freeze.
7. **Suites at the last full run (`d284492`).** `cargo test` 601 passed, pytest 283 passed (about 3.5 to 6 minutes), `test_relay.sh` 10 cases ok. A last fix wave was in progress when this was written: a narrow window in which a lost session could be counted twice, a guard against two relays on one experiment, and structural clean-ups that change no behaviour. Use `docs/experiment-howto.md` to run an experiment.

### D2. Run-store records

**The store holds every trace row, including core rows and sources.** Decided: `events` gains a nullable `sources_json`. The core rows `act`, `decision` and `goal` are stored as event rows, ordered by append order within a tick. `steps.invocation_json` keeps the wall-clock `command` and `agent_session` that `wall.jsonl` carries. `check_failed` is an accepted kind. Why (a fact in the code): strict-mode output depends on `sources`, and the live files must equal an export byte for byte, which is only true if the store holds everything the files carry. Cost if wrong: a schema edit before the first real experiment (done in place; see "Schema" below). No player-visible change.

**`run_end` is derived, not stored.** Decided: the projection writes `run_end` from `runs.closed` and `end_reason`. The reasons are `step_budget`, `closed_by_harness`, `turn_cap`, `quit` and `adapter_failed`; the last is written to the file as the old `adapter_error`, so the replayer still treats that tail as not hash-verified. Why (design): one fact lives in one place, and the schema already forces closed to agree with an end reason. Cost if wrong: a code change in the writer and the reader. No player-visible change.

**Every committed step carries the state hash at its last tick.** Decided: the engine holder fetches the hash before the commit. A fork stores the hash at the cut tick after replaying the child. Why (design): a run closed by the budget, the turn cap or the harness can then be replayed with no unhashed tail, and closing a run needs no engine. Cost if wrong: replay of such a run fails or is excused; a code change in the commit path.

**Fork rules.** Decided: a fork copies steps, inputs, events and hashes up to the cut, and no observations (this was already D2). Inherited steps are not the run's "last result": `head` and every `run_closed` reply answer `last: null` until the run has played a step of its own, and a lookup never returns an inherited sequence as a saved step. Why (a fact found in review): without this, a new connector on a forked run held the parent's last step as unseen and answered the first action with `unseen_result`. Every experiment run is a fork, so every run would have hit it. A cut step copied from a parent keeps `dropped_inputs = 0`. Cost if wrong: players see a spurious `unseen_result` on the first step; a code change plus a re-run.

**Legacy import never touches the original.** Decided: `playtrace import DIR` replays the legacy directory with the existing verifier, stores it as one step per input in one transaction (`step_grain = 'input'`), and writes a new directory. One legacy run is one stored run: a second import never creates a second row. An interrupted import is completed by running it again, into a directory whose name equals the stored label. The legacy directory is only read. A legacy run that was itself a fork child is imported as a plain run, with one line on stderr. Why (design): a closed run's rows cannot be deleted, so a half-done import could not be redone any other way. Cost if wrong: a code change in `src/store/import.rs`; no player-visible change.

### D3. Episodes, the step budget, the death rule

**A death stops the step for every kind of step.** Decided: the rule applies to a player's step and to autoplay's, so what a step is means one thing everywhere. The remaining inputs are dropped and the result says so. Section 11 required this for players; the build extended it to autoplay. A lone input cut short by a death also says so (draft text: "You died. The rest of this input was not run."). When later inputs were dropped the existing line stays ("You died. N later input(s) in this step were not run."). Why: section 11 ("the result tells the player so") and design (one rule). Cost if wrong: autoplay's decision cadence moves back; the two lines are draft player text, so changing them changes the surface and means a re-run.

**One death rule for counts and for notes.** Decided: `recap` and the notebook's `death:N` stamp use the store's episode derivation. Before this, `recap` counted every fail event as a death (two at one tick were two deaths). Why (design): a note's stamp and a ledger row's `deaths` must not disagree. A directory with no `run.id` keeps the old rule. Cost if wrong: a code change; old analyses are unaffected because they never read the store.

**The tick cap applies to a whole action.** Decided: the sum of the ticks of all inputs in one action may not exceed the cap (the number that used to apply per input: 600 seconds of game time). A larger action is refused before anything runs, with a usage error that says so. Why (a fact in the code): the step deadline covers the whole call, so a per-input cap let one call hold several long inputs and outrun any deadline. Now "the longest legitimate step" is a number. Cost if wrong: the cap message is draft player text, so a change means a re-run; the number itself is a setting in code.

**The budget-closing step's receipt is the reply.** Decided: if the step that spends the budget commits and the daemon's later finish fails, the player still gets that step's receipt, and the failure goes to `daemon.log` and the daemon's exit status. Why (design): the step and the close are one committed transaction; a failure reply would say the opposite of what the store holds. Cost if wrong: a code change in the daemon.

**The word `closed` is rendered from the receipt's `closed` flag.** Decided: it is never stored in the observation text. Why (design): a resend of the budget step must print exactly what the first reply printed. Cost if wrong: a code change.

**Closing a run from outside.** Decided: a new command `playtrace close RUN --reason turn_cap|closed_by_harness|quit`. It goes through the daemon when one serves the run. A commit error the lookup cannot resolve still closes the run `adapter_failed` (D9). Why (design): the relay needs to end a run that hit the turn cap or stopped early without guessing a turn count. Cost if wrong: a code change.

### D4. How the analysis gets its numbers (`verify`)

**Findings are blocking or flags.** Decided: each `verify` finding has a severity. Blocking findings make the verdict `incomplete` and stop a seal. Flags are reported and do not. `invalid` is always excluded, whatever the manifest's `exclude` list says. The ledger `status` is an enumerated set. A row that a valid replacement replaced does not block; a flag can never stand in for a blocking finding, and only a replacement that added no finding marks a row replaced. A planned row that names `replaces` blocks. Why (a fact found in review): a first version could call an experiment `complete` with a planned row that had no run, and a replaced row's flag could hide a blocking one. Cost if wrong: a code change in `exp_verify.py`; no player-visible change.

**What `verify` checks.** Twelve checks: types, plan, replacement, chain try, pins, leak, ending, budget, counts (against `run-counts` now), uniformity, rejected rows, seal. It compares `steps`, `ticks`, `deaths`, `end_reason`, `transport`, `step_grain`, `first_death_step`, `episodes` and `run_sha256` with what the store says today. A run that ended below its budget for any reason but death is a finding (section 11, dispute 5). The manifest's `exclude` list (default `invalid`, `leak`, `zero_act`) is part of the manifest and so pinned by its sha. Cost if wrong: a code change; a check added later does not alter sealed rows.

**Two checks were added in the fix round:** `replacement` (a try-2 row over a chain that has two or more notes is blocking, besides `chain_try`) and `plumbing` (a plumbing manifest's row without the flag, or a stray flag, is blocking).

**`verify` reads one snapshot.** Decided: it takes all database state from `snapshot_state` (one read transaction) and makes no read of its own; a test proves it with an audit hook. When the latest event is a seal, the rows are that seal's, so tampering shows. Cost if wrong: a code change.

### D5. Experiment records and what a freeze pins

**Experiment records are append-only always.** Decided: the `experiments` row and every ledger row are append-only by trigger, whether or not the experiment is sealed. Each seal event records `last_row_no`, so every seal's sha can be recomputed forever with `snapshot(exp, below_n=n)`. The design (D5) left old seals uncheckable after an unseal followed by an insert. Why (design): a record that can be recomputed beats one that is trusted. Cost if wrong: an experiment can never be reset. A botched start needs a new experiment name. A schema edit if the rule is ever relaxed.

**`sealed_snapshot` is the one call the analysis uses.** Decided: analysis and export read `sealed_snapshot(exp)` (rows, bytes, sha of the current seal) and nothing else. `analyse` refuses an exploratory experiment and any verdict but `complete` (`stopped_at_cap` too). The old `experiment_analyze.py` read of run files and `ledger.jsonl` was deleted; the legacy readers that still mention `ledger.jsonl` are an allow-list in a test, and a new reader fails it. Why (design): the sha a report cites then covers the numbers it used. Cost if wrong: a code change.

**`freeze_sha` is written when the experiment row is inserted.** Decided: `start` writes it (NULL for an exploratory experiment). Because the row is immutable, a freeze that changes after `start` means a new experiment name. `start` refuses a frozen experiment with no record and a row that already exists under another freeze. A caller can never supply `freeze_sha` or `exploratory` on a row; the layer derives them. Why (design): same as above. Cost if wrong: a new experiment name and a re-run of what was played; no schema change.

**Freeze pins.** Decided (G1): the pin set is computed, never typed. See "New, not in the design" below for what it holds.

### D6. Seal history and `status.json`

**`finish` and what it does at each exit.** Decided: `experiment.py finish` runs at every `--experiment` exit. A complete or `stopped_at_cap` verdict seals (once; a sealed unchanged record is not sealed again). An incomplete verdict, a blocking finding, or a seal the store refuses writes `status.json` and does not seal, and exits 7. A relay that exits 0 but did not seal becomes exit 7. Relay exits 2 to 6 are kept. `status.json` is rewritten whole with an atomic write, and `unseal` records a reason. Why (design): D6 already said `status.json` is advisory and the database holds the history; the exit codes make "not sealed" impossible to miss. Cost if wrong: a code change in `relay.sh` and `exp_finish.py`.

**A crashed relay never seals.** Decided: when the relay exits non-zero, `finish --no-seal` runs, the exit trap is installed before the pin check, and `finish`'s stderr is kept. Why (design): a half-played experiment must not look finished. Cost if wrong: a code change. These shell paths are now run by `test_relay.sh` (cases 1 to 10).

**`seal(exp, expect_sha)` refuses a record that moved.** Decided: inside its write transaction, `seal` refuses if the record is no longer the one that was verified. Why (design): closes the window between verify and seal. Cost if wrong: a code change.

### D7. The MCP step contract, as built

**The tools.** `step`, `look` and `help`, then `note` and `notes` per role (a reflect role has only those two). The connector talks to the daemon's socket directly and no longer spawns `playtrace act`. Descriptions follow D13's drafts; any wording no rule forces is marked draft in the code. Task 2.5 (the optional `seen` parameter) is not built, because Task 0.1 found the client sends a cancellation (see "Facts about the real client").

**The connector's state.** Decided: `head`, the pending receipt, an `unseen` flag, and the last 64 cancelled request ids. A re-shown receipt becomes the new pending one. A second call while one runs gets `step_busy`. `on_cancelled` takes only a state lock and does no I/O. If the socket breaks or times out, the connector starts a daemon if none answers and re-sends the same request once; only then does it say `daemon_unreachable`. A `run_closed` reply from the daemon is shown as `run_failed` when the end reason is `adapter_failed`. A re-shown same-action receipt carries no "did not run again" line: a known limit that is documented, kept from the plan. Cost if wrong: a connector change; the texts are player-visible, so a re-run.

**Timeouts nest, and are computed in one place.** Decided: `step_deadline + rebuild budget < the connector's wait for a daemon reply < the client's tool timeout`. One Rust function computes them from the run's settings. `playtrace mcp-timeouts RUN [--json]` prints the client's value. `players/claude-mcp/run-child.sh` and the Codex launcher read it instead of a literal; the Claude launcher refuses a preset `MCP_TOOL_TIMEOUT` below it. Why (a fact in the code): the connector waited 600 s while the defaults added up to 900 s. Cost if wrong: a code change; a wrong nesting is a silent lost-reply bug, so a test asserts it for the defaults and for a changed deadline.

### D9. Who owns the game process, the lock and the database writer

**The run directory stays under the game's runs folder and is a projection.** Decided: the directory stays at `<runs folder>/<name>`, with today's `run <path>` first line. It is linked to its row by a one-line `run.id` file (a **run id sidecar**), and the row keeps the directory name as its `label`. The plan said `<workspace>/runs/<run_id>/`. Why (a fact in the code): the game lookup, notebook and lexicon confinement, notebook evidence names and the read API all resolve through the game's runs folder, and no contract carries the directory path. `run.id` is written last when a run is created or imported, so a crash leaves no half-linked directory. A directory with no `run.id` is a legacy run: `act`, `daemon`, `autoplay` and `fork` refuse it and name `playtrace import`. A `run.id` that is not in the resolved database is refused, naming the workspace searched. Read-only tools (`replay`, `recap`, the read API, `bundle`, `judge`) keep working on any directory. Cost if wrong: one function decides the path, so moving it later is mechanical.

**One function resolves the workspace.** Decided: `store::workspace_for(game)` returns `PLAYTRACE_WORKSPACE` if set, else the game's runs folder. Every Rust opener goes through it. The relay, the experiment layer and the gates require the variable and have no fallback. Why (design): a runs folder is a complete workspace for a playtest, and a shared workspace is opt-in. Two processes can only disagree if one has the variable, and the `run.id` refusal turns that into an error, never a second copy of a run. Cost if wrong: a code change.

**Append, then commit, then reply, with one recovery action.** Decided: the engine holder takes the run lock, steps the engine, lets the existing writers append to `inputs.jsonl`, `trace.jsonl`, `hashes.jsonl` and `wall.jsonl`, builds the observation from those files, commits the step in one transaction, and only then replies. The design and the plan said "commit first, then project". Why (a fact in the code): the observation shown to the player is built by reading the files the step just appended. The recovery action is `Run::rebuild_projection`: it rewrites the four files whole from the database, one file at a time through a temporary file and a rename, with the writer `playtrace export` uses. It runs whenever anything takes the engine and after any step that did not commit. Records appended but never committed are a hard error (a panic in tests), never a silent loss. The invariants a reviewer checks: the database is the record; a step is applied at most once; no reply before the commit; the directory equals the database after recovery; whoever holds the engine holds the lock and is the only committer; reads write nothing. Cost if wrong: a redesign of the step path (days, not hours); the tests `live_files_equal_export`, `kill_between_append_and_commit_leaves_head` and `commit_error_rebuilds_projection` guard it.

**Reads write nothing.** Decided: `look`, `help`, `hash` and `layout` append nothing to the files. A `look` is recorded only through the store's own call. Before this, both step paths appended a hash row after a `look`. Cost if wrong: the live files stop equalling an export.

**One acquire function; the lock is keyed by run id.** Decided: the daemon, the one-shot `act`, `autoplay` and `session` all take the engine through one function (`Run::acquire`): lock, re-read the row, rebuild the projection, check closed, replay, check the hashed tail and tick. The lock is `<workspace>/locks/<run_id>.lock`, taken with `flock` on a descriptor that is never closed while the engine is held. Why (a fact in the code): the relay symlinks run directories, and a copied directory must not give a second engine holder. Cost if wrong: a code change.

**The daemon's fixed order of checks.** Decided: for a `step` request the daemon checks lookup of `prior_seq + 1` first, then closed, then head, then parses, then runs and commits. So re-sending the same step with the same `prior_seq` always returns the saved receipt and never runs twice. Other ops: `look`, `head`, `close`, `ping`, `stop`. The daemon is serial. A daemon on a closed run holds the lock and no engine and still answers `head`, `look` (as `run_closed`) and a resend of the last step. Reply shapes are in `PROTOCOL.md`. Cost if wrong: a daemon change; this order is what the review of Task 1.5 checked against double steps.

**The step deadline.** Decided: the daemon puts the adapter in its own process group and arms a per-call wall-clock watcher (default 300 s, `step_deadline_secs`). A commit fence decides between a commit and a kill, so a step that landed is never killed and a killed step never commits. A kill closes the run `adapter_failed` and rolls back a partial action. A rebuild has its own budget (default 600 s, `rebuild_secs`); a rebuild timeout kills the adapter's group before the daemon exits. The deadline is per call and the tick cap is per call, so the deadline must exceed the wall time the slowest game needs for the cap; a plan for a slow game raises `step_deadline_secs`. Only one adapter can be watched, and the watcher's liveness is checked on every arm. Why (a fact in the code): adapter reads had no timeout and the adapter shared the daemon's group (F14). Cost if wrong: a code change; a deadline set too low closes healthy runs.

**A stable socket name.** Decided: `pt-<first 16 hex of sha256(realpath(workspace) + run_id)>.sock` in `<workspace>/sockets` (mode 0700, owned by us), with `/tmp/playtrace-sockets-<uid>` only when that path would pass 100 bytes; no environment variable is read, so the relay and a player's scrubbed connector agree (a fixed `/tmp` directory alone could be created first by another local user, which blocks the daemon). Why (design): a restarted daemon and every client find the same socket with no file to read, and a successor's socket is never unlinked by its predecessor. Cost if wrong: a code change; tests cover the name and a long path.

**Replies tell the truth about a failed close.** Decided: if the store refuses a close, the daemon answers `failed`, not `run_closed`. If the close succeeded and only the directory rebuild failed, it says closed and logs the rebuild failure. A `quit` or `close` sent to an engine-less daemon on a closed run returns `already: true`, and the client reports `run_closed`. Cost if wrong: players or the relay would be told a run is closed when it is not, or the reverse.

**Orphans.** Decided: `playtrace workspace check --close-orphans` closes open rows with no live holder, but re-checks `run.id` and the row after taking the lock and skips rows younger than a few minutes (`runs.created_at`, set by the store; a fork's `created` is its parent's, so the header cannot be used). Why (a fact found in review): the check could close a run that was being created right now. Cost if wrong: a live run closed by mistake.

**Starting a daemon.** Decided: `daemon start` shares one wait budget across attempts, appends to `daemon.log`, and passes `--ready-secs` to `serve` so its own rebuild timer agrees. A starter whose holder let go serves itself. Cost if wrong: a code change.

### D11. Note methods

**Declaration keys as built.** Decided: `id`, `after_run`, `files`, `model`, `ceiling_usd`, plus `tools` (a subset of `ask` and `resume`; D11 had no such key) and `writes_notes` (default true). `during_play` was removed because nothing reads it; it is an unknown key until the connector reads it. A new note method changes no table and no analysis code (a test inserts a ledger row from a method's fields and compares the schema). Cost if wrong: a declaration change and a pin change.

**Guards follow the tools a declaration declares.** Decided: a method that declares only `resume` answers to the player guard (`guards.model`, reflect ceiling). A method that declares only `ask` answers to the writer guard (`writer_model`, writer ceiling). A method that declares both must satisfy both. The harness hands the command only the declared tools and logs and refuses an undeclared call. Why (design): cost and model limits should match what the method can actually call. Cost if wrong: a guard change; a wrong mapping lets overspend through or fails honest runs.

**Cost and model verdicts win over the command's own failure.** Decided: the harness computes cost, ceiling and model from its own call log, outside the command's reach. The order is `cost_over_ceiling`, `model_mismatch`, `launcher_failed`, `cost_unknown`, `notes_unstamped`, then the command's own failure (kept as `command_failure` in `harness-result.json`), then `no_note`. Probes follow the same rule. A resume's total is cumulative, so its cost is the step from the previous total. An unknown cost is `note_cost = None` and fails closed. Why (design): a plug-in must not report its own cost (D11). Cost if wrong: a code change.

**Notes are counted by source, and unstamped notes fail closed.** Decided: `count_notes` counts notebook entries whose evidence names the run and whose `source` equals the method id. Entries for the run with another source fail the method as `notes_unstamped`. A method with a command that says `writes_notes` and writes none fails as `no_note`. The source is set by the harness and, for a player on MCP, pinned by the connector: it reads `PLAYTRACE_NOTE_SOURCE` once at start-up and hands it to the note path in-process. `playtrace note --source ID` is refused under a player role, and the CLI under a player role never reads the environment variable, so a player cannot stamp its own notes. On the shell transport a player controls its own environment, so the source is protected there against accident only; experiments use MCP. Why (design): section 11's "harness-set" rule. Cost if wrong: a code change; the source field is not in a player-visible text.

**Neutral environment; a convention, not a sandbox.** Decided: the command runs in an empty scratch directory with `HOME` and `TMPDIR` set to a fresh temporary directory outside the workspace, and a short allow-list of environment variables. The harness's context and call-log files sit beside the scratch directory and are protected against accidents, not against a hostile command. Why: section 11 (dispute 11). Cost if wrong: a hostile or careless command could read or change harness files; fixing it means a real sandbox.

**New ledger fields.** `note_out_sha256` and `probe_out_sha256` (sha over every file in scratch). Cost if wrong: a schema edit.

### D13. Renames, and the player surface

**The grammar.** Decided: `hold <button>... <ticks>`, `wait <ticks>`, `wait-until`, `tap`. `press` and `step N` are gone. `tap --wait-max` and its default are in ticks (the help says every duration is in ticks). `look`, `help`, `hash`, `layout` and `quit` inside an action are usage errors. This was its own commit before the wiring, so a red suite afterwards belongs to the wiring. Cost if wrong: player-visible; a re-run.

**One table of player text.** Decided: `src/player_text.rs` defines every piece of player-visible text outside tool definitions, instructions, help and prompts. `surface.json` records it. Tool-call outputs and errors are built from a type that cannot be made from a bare string outside that module. Two named doors remain for words the table cannot own: the game's own words (`PlayerText::game`) and an error chain already built from table entries. Why (design): D13 required the surface hash to cover runtime strings. Cost if wrong: new text outside the table is caught only by the exact-text tests for the cases they provoke, not by the compiler.

**What a player may see under each setting.** These are run settings in the `[store]` table of the run config:

| Setting | Default | Shown to the player |
|---|---|---|
| `budget_shown = hidden` | yes | no step count anywhere: not in the prompt, not in results, and the result envelope's `end_reason` is null (`closed` stays true) |
| `budget_shown = start` | | server instructions say "You have N steps; the run ends after the last one." `playtrace play` adds the same sentence to its system prompt |
| `budget_shown = every_step` | | each result ends "Steps left: K." (inherited steps of a fork are not counted) |
| `claims_told = false` | yes | the NOTES block, the `notes` tool and the `note` echo show notes with no status tags; `notes --json` has status null |
| `claims_told = true` | | tags show as before (`[checked: ok]`, `[contradicted: saw X]`, `[unchecked]`, `[old build]`), and the `notes` description says claims are checked |
| `note_limit` | 500 | the `note` description names the limit; the core enforces it in Unicode scalar values of the trimmed text; the maximum is 4000 (settings refusal and a schema check) |

The harness checks claims and records the result in both cases; only what the player sees changes. The turn cap is never shown under any setting. The operator's `playtrace notes` shows tags either way. **This changes what a player sees by default compared with earlier runs, and it follows the owner's decision in section 11** ("telling players their claims are checked is a plan setting, default not told"). Cost if wrong: player-visible, so a re-run of any experiment played under the other default.

**Prompt template ids.** `player-1` is the Bash wording (`playtrace act`); it refuses mcp and api. `player-2` is the `step`/`look`/`help` wording and the default for mcp and api, used by `playtrace play`; its user prompt is "Play as far as you can." under `hidden` and "Play about N steps; the session ends after the last one." otherwise. `relay-0` stays byte-exact for old experiments. `player-1` and `relay-0` still name a count whatever `budget_shown` says: not changed. One id, one text. Cost if wrong: player-visible.

**The note text and size.** The size limit is measured against the escaped text. The `note` description, the core check and the CLI agree. A database error reading the run's limit is an error, not a silent 500.

**The deaths, the cap and the quit lines are draft.** The two death lines, the whole-action cap text, "`quit` is not an input; nothing ran" (a player cannot end an experiment run) and the read-as-step wording ("call the `look` tool to see the game, or the `help` tool for the inputs") are all marked draft in the code. Cost if wrong: player-visible; a re-run.

### D14. The experiment directory

**Where the pieces live (built in the relay).** The one experiment directory is `<workspace>/experiments/<game>/<name>`, built by the relay. It holds `bin/` (the pinned binary with its `sha256` and `commit`), `notebooks/`, `scratch/`, `calls/` (the harness's log of every paid note-method and probe call), `rejected.jsonl`, `status.json` and `records.jsonl`. `freeze.json`, `rehearsal.json` and `plumbing.json` sit beside the manifest (in git). `status.json` is in the experiment directory, not beside the manifest. Cost if wrong: a path change in the pin set and the relay.

### D16. What enforces the layer boundaries

**As built.** The run store test uses SQLite's authorizer to prove it touches only its tables (`run_store_touches_only_its_tables`; the real message names the table, which also shows the authorizer is live). A test with an audit hook proves `verify` reads no database of its own and that the analysis opens only the sealed snapshot. Another test scans every module `experiment_analyze` and `exp_verify` import and fails on a note-method name. A repo-wide test fails on a new reader of `ledger.jsonl`. Cost if wrong: a boundary can be crossed unnoticed.

### Rulings made in Task 4.1 and its fix round

- **A ledger row's `model` is the player's model for every role.** The writer guard (`writer_model`, `writer_ceiling_usd`) applies to the note method's call (`note_model`, `note_cost`), through the tools the declaration lists. `verify` expects `model == guards.model` on every row. Cost if wrong: a gate change.
- **A validly replaced row is excluded, never kept.** A new exclusion `replaced`, applied after `invalid`, removes a row that a valid replacement stands in for from the counts and the analysis. A second-try writer row replaces a first-try row only when the chain's first-try writers wrote fewer than two notes. The findings of a replaced row are flags. Before, a replaced `ok` row stayed kept and was counted twice.
- **`transport` and `step_grain` are uniform across the whole experiment; the surface is one per arm and role.** `verify` blocks a mixture, across all kept rows. Writers and readers of one arm may differ in surface (they have different tools).
- **A plumbing experiment's rows are marked and it is never analysed or exported.** The layer stamps `plumbing: true` on each row of a `plumbing = true` manifest (a caller cannot pass it) and `verify` checks the flag. `analyse` and `export` refuse such an experiment.
- **Models are pinned from the manifest before any spend.** The relay sets `PLAYTRACE_MODEL` from `guards.model` and `run-child.sh` passes it as `--model`; with no model it refuses. A note method's call gets the declaration's model. The gate runs the real launcher against a fake `claude` and refuses unless the manifest's model reaches `claude`. The profile's agent file no longer has a `model:` or `maxTurns:` line, so the manifest is the one decider.
- **A session's cost is recorded as a rejected line whenever the relay leaves a session without a row.** The exit trap (`lost_session`) writes one line to `rejected.jsonl` through the layer's own path: plan index, run id, the player's cost from its result JSON, and the paid note-method and probe calls from the harness's call log. A cost that cannot be read is left out, so `total` fails closed. A relay killed with SIGKILL leaves a run directory that the next start turns into the same line (`recover_leftovers`).
- **A refused command writes nothing into the directory it refuses.** Found in check 3: a refused `act` on a legacy directory had written its error into `private/view.log`. A test now compares a recursive listing of the directory before and after each refused command.
- **The experiment directory under the workspace is built in the relay** (D14 above), the pinned binary is `bin/playtrace` there, and a notebook may live under the workspace (the Rust notebook roots are the runs folder and `PLAYTRACE_WORKSPACE`).
- **A fresh writer call has no tools.** A note method's `ask` call runs with `RUN_MODE=writer`: no MCP config, an empty tool list and an environment with no `PLAYTRACE_*` run, role or notebook variable. A `resume` gets the player's environment.
- **The note source is pinned by the connector** (D11 above).
- **A workspace that makes confinement vacuous is refused:** `/`, the home folder or a folder that contains it.
- **A note method and a probe of one run have their own scratch directory.** Found by the relay probe case: they shared one, so the probe could never run after a note method.
- **The relay reads the end of a run from the player's own result JSON,** not from its exit status: `error_max_turns` closes a run open with `turn_cap`, any other early stop with `closed_by_harness`, and a run the budget closed needs nothing. `cycle_status.py` treats every end reason the store writes except `adapter_failed` as normal.

**What a player sees under each setting, as finally built.** Beyond the table in D13: under `budget_shown = hidden` the prompt (`playtrace prompt --transport mcp --acts N --run RUN --part user`, which the relay uses) says "Play as far as you can." with no count, no result says why a run closed, and the envelope's `end_reason` is null; `start` puts the count in the server instructions, `every_step` ends each result with "Steps left: K." (inherited steps of a fork are not counted). With `claims_told = false`, notes carry no status tags and `notes --check` shows a player nothing about contradicted claims. No player text shows a path (the closed-run error, the `--replaces` error, `help`, a notebook refusal); the operator gets the detail on stderr or in `daemon.log`. Every other string comes from one typed table; named doors (listed in `PROTOCOL.md`) let in the game's own words and errors already built from table entries. `quit` is not an input for a player. The turn cap is never shown. `player-1` and `relay-0` still name a count whatever the setting says.

### Schema (section 4)

**Edited in place, no version bump.** Decided: until the first real experiment writes data, `schema/workspace.sql` is edited in place. Why: no data exists. Cost if wrong: after the first real experiment, any edit needs a migration. Changes made: `events.sources_json`; `steps.invocation_json`; `steps.dropped_inputs`; `runs.budget_shown`, `claims_told`, `note_limit` (CHECK between 1 and 4000), `transport`, `created_at` (a schema default); a whole closed-run row frozen by trigger; seal events must alternate by trigger; closed if and only if an end reason is set; `experiments` and ledger rows append-only by trigger; `seal_events.last_row_no`; durability pragmas set before the schema transaction so the first commit is durable. `step_budget` is a new manifest key. The schema's sha is pinned by the freeze through `playtrace schema-sha`, and the binary's must equal the sha of the file. The store opener refuses a symlinked database and a build fingerprint that changes.

### Contract tests (section 5)

**Names moved or added.** `sigkill_after_engine_step_leaves_head` and `export_replays` moved from Tasks 1.2 and 1.3 to Task 1.5, because they need the daemon committing. In their place the first red tests of the wiring were `live_files_equal_export` and `export_replays`; `kill_between_append_and_commit_leaves_head` is the old `sigkill_after_engine_step_leaves_head` and `projection_matches_store_after_restart` in one. `status_answers_during_step` is not built (the daemon is serial, by section 11). Named tests added: `commit_error_rebuilds_projection`, `death_stops_the_step`, `retry_of_budget_step_returns_receipt`, `restart_keeps_run_closed`, `wedged_adapter_closes_run`, `the_kill_cannot_race_a_commit_that_landed`, `rebuild_has_its_own_budget`, `a_run_with_no_played_steps_starts_with_no_pending_receipt`, `surface_covers_all_player_text`, `test_new_method_changes_no_schema`, `test_one_reader`, `test_overspend_wins_over_the_commands_own_failure`. Cost if wrong: none; they are tests.

### New, not in the design

**The pin set (G1 freeze, G2 start gate).** Decided: the freeze pins, by sha256, a computed list: every file under `scripts/stage_c`, `note-methods`, `probes`, `players/claude-mcp` and `schema`; every file a note-method declaration names in `files`, and every `after_run` argument that is a file in the repo; the manifest, the prereg, `prereg_checks.py`, every arm config and writer config; the binary; `binary-schema-sha`; every `.py` beside the manifest; the rehearsal and plumbing records and the cited base-rate file; and each checkpoint's `run_sha256` from `run-counts`. **The walk refuses what it cannot pin:** a symlinked directory, a symlink to a file outside the repo, a stray `.pyc` outside `__pycache__`, a missing declared file, a path outside the repo. A freeze also needs every repo-rooted pin tracked and unmodified in git. `freeze.json` records the Python and SQLite versions of the interpreter that ran it; they are recorded and not compared. Why (design): a pin that cannot be computed must stop the experiment, not be skipped. Cost if wrong: a refused freeze costs minutes; a pin silently skipped would cost an unverifiable result.

**A check passes only if every test PASSED.** Decided: a skipped, xfailed, xpassed, erroring or never-run test is a refusal, for the `pre` tests at freeze and gate and the `post` tests in `verify`. Pytest exit 5 (nothing collected) is a failure. Checks run in a subprocess with plugins autoload off and `PYTEST_ADDOPTS` cleared. Why (design): a skipped check must not read as a pass. Cost if wrong: a bad experiment passes the gate.

**Claim tags.** Decided: in the prereg's D and A sections every bullet and table row needs `{C:<id>}` or `{C:manual: <who>, <when>: <reason>}`; every tag needs a check and every check a tag; each test carries `pre` and/or `post`. A lone pipe line without a separator row is an untagged item. Cost if wrong: a parser change.

**The start gate.** Decided: `relay.sh` runs `experiment.py gate` before `start`; any refusal or crash is exit 6 before anything is spent. The gate checks the seal state, the freeze record, the plan, every pin, the binary's schema sha, the collected claims and the `pre` tests. Cost if wrong: a gate that is too loose lets a changed experiment start.

**The dress rehearsal and the plumbing record.** Decided: `experiment.py rehearse` simulates a whole ledger through the real insert in a scratch workspace and writes `rehearsal.json`. The freeze checks the record's content: the canaries fired, the hooks decided, the thresholds are the production ones (stored and compared), at least the production number of simulations (1000, 1000 and 400 in the three worlds), the rejection rate under each null in 3% to 7%, and the freeze names the base-rate file by sha (tests use a synthetic file). Canaries must be caught or the rehearsal fails: shuffled arm labels in the ledger, and duplicated chain rows. A DB sample must cover every simulated row shape. The next experiment supplies `rehearsal_decide(rows, manifest)` in its checks file. `zero_step_rate` applies to readers only. The simulated randomness comes only from the table's `seed`, so the same manifest gives the same rehearsal byte for byte. Cost if wrong: a rehearsal that passes too easily; a code change.

**The plumbing run is its own kind of manifest.** Decided: the freeze requires a plumbing record, and a plumbing run must be a real frozen run. That is a circle. It is broken with a manifest key `plumbing = true`: such a manifest's freeze requires everything except the rehearsal and plumbing records, `analyse` refuses it, and `experiment.py plumbing MANIFEST --from WORKSPACE RUN_MANIFEST` accepts evidence only from a manifest with `plumbing = true`. The plumbing record is accepted only from evidence that is sealed, `verify` complete, not exploratory, frozen with the freeze record beside its manifest, and has the same plan shape as the real plan (arm ids, chains, writers per chain, readers, step budget, `notebooks_from`). The plumbing run plays the whole plan on the mock game with the stub child. This is decided, and the case itself is unverified until Task 4.1 runs it. Cost if wrong: a freeze that does not prove the relay works; a code change.

**Exploratory experiments.** Decided: a manifest key `exploratory = true`. Such an experiment runs and can be sealed, its rows are marked `exploratory`, its `freeze_sha` is NULL, `freeze` refuses it, and `analyse` refuses it. A frozen experiment cannot be restarted as exploratory, or the reverse. Cost if wrong: a code change.

**Order.** Decided: the manifest key `order` is `balanced` or `shuffled` (default `shuffled`, unchanged code path). Balanced gives each arm its share of reader slots using the largest running deficit, with ties broken by the order seed. Cost if wrong: a plan change.

**Records export.** `experiment.py export` writes `records.jsonl` from the current seal, atomically, and refuses a workspace inside a git work tree. MLflow (Task 6.2) was built afterwards, see below.

**MLflow export (Task 6.2).** `scripts/mlflow_export.py RECORDS_JSONL --store sqlite:///...` (how-to section 10). It follows D10 with disputes 2 and 12, with these departures: no artifacts and no `state`/`export_complete` tags (each would mean reading a third file); `game`, `transport` and `probe` are extra params; `first_death_step`, `leak_hits` and `nb_read_entries` are extra metrics; `nb_read` is sent as its sha and entry count. It sits outside `scripts/stage_c`, so it does not change a freeze's pins. `preset`, the provider and the run settings other than `step_budget` and `step_grain` are not in the ledger row, so MLflow cannot filter on them.

**Exports by directory.** `run-counts` and `export` accept a run directory or a run id.

**The facts from `docs/base-layer-checks.md` about the real client** (Claude Code 2.1.330, Task 0.1):
- A tool timeout sends `notifications/cancelled` naming the request, when the timer fires, and so does an interrupt (within 34 ms).
- The client never re-sent a call under a new id.
- A 150 s call was not moved to the background in `-p` mode.
- Progress notifications do not extend the timeout; it is a hard wall clock.
- SIGTERM to the client sends the server SIGINT and no cancellation. That is the "client vanishes" row, covered by "the last receipt is pending and unseen after a restart".
- The client sends a `server/discover` request before `initialize`; the server must answer or reject it cleanly.
Verdict: D7 option 3 stands and Task 2.5 is off. The check must be repeated if the pinned Claude Code version changes.

### Known limits and what is still owed

- **The paid pilot (Task 4.3) was not run.** It needs the owner's OK to spend. The real base rate is owed before the next freeze; the rehearsal tests use a synthetic `base-rate.json`.
- **No real model has run any part of the relay.** The launcher's `--model` handling is tested with a fake `claude` only: that the real CLI accepts `--model haiku` and that it overrides an agent file's model (the file's `model:` line was removed so there is one decider) are unproven. The Codex launcher change is checked with `bash -n` only (it needs a real login). Check 2 used real `claude` calls but not the relay.
- **Long-run behaviour is untested on real data.** The one real checkpoint imported (check 3) has 3 inputs and 44 ticks, so rebuild time, the rebuild budget and the step deadline were never exercised on a long run.
- **Fixed (2026-12-01): no operator instructions file or project memory reaches a Claude player.** `players/claude-mcp/run-child.sh` now runs claude from a fresh copy of its own folder under `${TMPDIR:-/tmp}/playtrace-<uid>/` (mode 700; refused if a symlink or not ours), after checking that the base and all its parents hold no `CLAUDE.md` and no `.git`. A player's folder is `player-<hash of PLAYTRACE_RUN>`, so its `--resume` runs from the same path (Claude stores sessions per working directory); a writer call gets a fresh `writer.XXXXXX` folder (left behind, small). The canary `scripts/canary_player_isolation.sh` showed the old launcher did NOT load a parent-folder `CLAUDE.md`, but it did load the operator's auto-memory (`MEMORY.md`, keyed by the repo): the temp folder and `CLAUDE_CODE_DISABLE_AUTO_MEMORY=1` close that. The user-level memory file and hooks were never loaded under `--setting-sources project,local`.
- **The plumbing record for a real manifest is automated now** (`plumbing_run.sh`, see "Final wave and structural pass"). Its limits are listed there.
- **The last fix wave is done** (a session counted twice, two relays on one experiment, structural clean-ups; see "Final wave and structural pass").
- **Relay edge cases that fail closed:** a SIGKILL between the fork and the `relay.session` marker leaves a directory the next start does not recognise (it stops and names it); a SIGKILL just before the child starts records an unknown cost for a session that may have spent nothing; a SIGTERM to the relay alone waits for the child and records the session with its cost, while a signal to the whole group kills the child and leaves the cost unknown.
- **`src/api/` is unused code** (about 4,400 lines, the read API behind the owner's roadmap item "view B3"). *Since then `playtrace view` uses part of it; the owner keeps the rest as work in progress (2026-12-29).*
- **Structural follow-ups the final review proposed (all done except the lazy-import cycles and the relay money logic; see "Final wave and structural pass"):** move the step command language out of `src/main.rs` into `src/command.rs`; split `src/daemon.rs` (about 880 lines) into `daemon/{proto,client,server,ops,socket}.rs`; the store depends upward (`read_knobs`, `import.rs`); move the workspace functions out of `run_store.rs`; move dead scripts to `scripts/legacy`; remove lazy-import cycles in the Python layer; add drift tests for constants shared between Rust and Python; move the relay's money logic from `relay.sh` into Python; add one test command (a `Makefile`).
- **Not built, by decision:** Task 5.6 (G5 commit hook), Task 2.5, a CLI front end, review tables, notebooks in the database. See the plan's can-wait table.
- **The full-size rehearsal was never run on a real manifest.** Tests use reduced simulation counts that production input cannot reach (a re-review confirmed it).
- **`check_failed` rows are lost on a rebuild.** `playtrace check` rewrites `trace.jsonl` to add them; they are not in the store. `check` can be re-run.
- **There is no test that a second adapter in the daemon is an error.** The one-adapter rule is a process-wide flag with a code comment.
- **The note-method boundary is a convention, not a sandbox.** A hostile command could reach harness files. On the shell transport a player controls its own environment, so the note source is protected there against accident only.
- **A re-shown same-action receipt says nothing about not running twice.** Known and documented.
- **Player text not on the table:** `player-1` and `relay-0` name a step count whatever the setting says. The `playtrace play` start sentence has a unit test but no integration run.
- **Small open items from the reviews:** a daemon with no `status` during a step; `game_id` is the header's game name, so two games with one name in a shared workspace share a game row; readers can see a half-rebuilt directory between renames; cost generated columns are REAL (read `row_json` for exports); 25 hand-written guard triggers; `export` of an open run prints a sha that can change; `first_death_step` is silently `None` on inconsistent rows; `tick_rate = 0` panics in export; the exported header is re-serialised so unknown header fields drop out of the sha; a partial export can be left after a mid-write failure; a forked run's `config.toml` keeps relative paths (a lexicon, a notebook) that do not resolve from another folder; stale `step 30 right` examples in `docs/run-data-model.md` and `docs/playtrace-ui/agent-ux.md`.
- **The Python suite is slow** (3.5 to 6 minutes); a `slow` marker was asked for and is not in the record.

### Final wave and structural pass

The last fix wave (commits `752e858`, `54361cc`, `7e94c32`, `d32e3e6`) was reviewed. Three fixes followed (`e681634`, `bd7b72d`). A structural pass then moved code without changing what it does (commits `b84e55f`, `870caf9`, `cf3e0e4`, `93414bb`, `85fe628`, `6ed0794`, `5738198`, lint `a700a33`). At the last full `make test`: 603 Rust tests passed (1 ignored), 327 Python tests passed, 13 relay cases ok, and `cargo clippy --all-targets -- -D warnings` is clean.

**What an experiment planner must know. Each change is stated as what is now refused.**

- **Manifest settings are checked when the manifest is loaded,** so `plan`, `freeze`, `gate`, the rehearsal and the relay all refuse the same things: a `budget_shown` other than hidden, start or every_step; a `note_limit` outside 1 to 4000; a `turn_cap`, `step_deadline_secs` or `rebuild_secs` below 1; and a `turn_cap` smaller than the step budget. The keys `route`, `progress_stop_room` and `recognition` are removed (nothing read them) and are now "unknown key". Every run setting can be set at the top level of the manifest; an arm's value wins. A test compares these limits with the Rust side so they cannot drift apart.
- **Prompts:** the relay records a hash of the prompt it sent (`prompt_sha256`). `verify` refuses a ledger where one arm and role used more than one prompt. A kept row that has a run id and no hash blocks the seal, unless the experiment is exploratory or a plumbing run. The relay stops with exit 2 if the hash would be empty.
- **Transport and step grain** are compared over every row that has a run id, including excluded and replaced rows. Surface and prompt are still compared per arm and role over kept rows only.
- **A status that disagrees with the run store's end is refused:** `ok` with an end of `adapter_failed`, and `INVALID_adapter` with any other end.
- **The row's model is what the child's result lists** (all of them, sorted). For an `ok` row, `verify` refuses a row whose listed model does not contain the manifest's guard model. The check is "contains", not equality (see the limits below).
- **`run-counts` exits 3 for an open run** and 1 for any other failure. The relay closes a run only on 3; any other failure stops it with its own message.
- **One relay per experiment.** A lock on `relay.lock` in the experiment directory is held while a relay runs. A second relay is refused with exit 2 before it recovers or finishes anything. A dead holder's lock is waited for up to 5 seconds. The relay's stderr is also written to `relay.log` in the experiment directory.
- **`relay_lib lost` writes nothing** for a run that already has a ledger row or a rejected line, so one session cannot be counted twice. A note call that was refused and never ran counts as 0 cost in the logged total. A probe after a note method starts from that method's last logged total.
- **The daemon's `step_deadline_secs` and `rebuild_secs` come from the manifest** into the run's config copy (what the daemon reads). The run row has no column for them.
- **`plumbing_run.sh [--keep] MANIFEST` makes the plumbing record for a real manifest.** It builds a mock-game twin of the manifest, freezes it, runs the real `relay.sh` on it with the stub child, checks that `verify` says complete, and writes `plumbing.json` beside the real manifest. Exit 0 means the record is written, 1 a step failed, 2 a usage problem or an unusable manifest. It refuses an exploratory or plumbing manifest and a binary whose sha does not start with `binary_pin`. The shape check now compares note method, probe and every run setting as well as the arms, chains, writers and readers, so a hand-built twin that differs is refused. **Its limits:** the twin does not use the real game or a real model, does not run a disguise's leak check (there is no lexicon), and does not test the content of any answer. A large `step_budget` makes it slow, because the stub plays every step.

**Where the code lives after the structural pass.**

- `src/command.rs`: the step command language (parse, run, help text), moved out of `src/main.rs`.
- `src/daemon/`: `mod.rs` (the request and command types, the socket path), `client.rs` (calling a daemon and waiting for it), `start.rs` (starting one), `server.rs` (the serve loop with its idle timeout, and the lock holder), `ops.rs` (the step, look and close operations and replies).
- `src/workspace.rs`: finding the workspace and a run by id or directory, moved out of `src/run_store.rs`.
- `src/import.rs` is the import orchestration (reading a legacy run directory and writing it out); `src/store/import.rs` keeps the part that writes legacy rows into the database.
- `scripts/legacy/`: the note judge and the recognition coder, which published reports rely on. The old driver and cycle scripts were removed on 2026-12-29.

**Known limits and follow-ups from the last reviews.**

- **A relay killed with SIGKILL whose parent never reaps it keeps the one-relay lock until it is reaped.** It is only an inconvenience: the next relay waits or is refused, and nothing is recorded wrongly.
- **The relay creates the experiment directory and `relay.log` before it checks the workspace,** so a mistyped workspace path leaves stray files. Nothing is spent.
- **On `ok` rows the model check is "contains the guard string", not equality.** A model name that merely contains the guard passes.
- **The plumbing shape check ignores checkpoint assignment, order and exclude.** It matters only for a hand-built twin; `plumbing_run.sh` builds them correctly.
- **Three test gaps named in the review are still open.** The empty-hash refusal in `relay.sh` also has no test of its own.
- **A refused note call still gives an unknown note cost on a normal row,** so the relay stops with exit 4. This fails closed.
- **Three lazy-import cycles remain in the Python layer** (`exp_gates` and `exp_rehearsal`; `exp_rehearsal` and `experiment`). Fixing them means changing who owns the freeze and pin code, so the pass skipped it.
- **`read_knobs` now lives in `src/player_text.rs`.** A small knobs module would be a cleaner home, since it makes the text table depend on the store and the workspace.
- **How the real CLI reports cost across two resumes of one session is unverified.** The probe baseline assumes cumulative totals.
- **Whether presets that need a real game's lexicon can fork on the mock game is unverified.** If they cannot, a plumbing run fails closed.
- **`plan` does not check a preset against its checkpoint, or a reader's preset against the note rule.** A `told` or `assisted` preset on a checkpoint made without that fact or mode, and a reader whose preset writes notes, are refused only by the plumbing run and the relay (the first needs the checkpoint's header from the store, the second the binary's preset table). `plan` does check the guard ceilings against a note method's and a note method on an arm with no writers.
- **`plan` and `gate` do not resolve an arm config's `[lexicon] file` or `[memory] notebook`.** Only the binary resolves and confines them (`settings::confine`), and a second resolver in Python would be a second rule. A wrong path stops the relay at the first fork, before any player is launched, so nothing is spent. The relay rewrites both keys to absolute paths in its scratch copy of the config (`relay_lib.anchor_paths`; test case 14) so that the copy resolves them from the original config's folder; before this fix (found by the first real run attempt) every arm config with a relative lexicon failed at the first fork.
- **Any experiment frozen before the structural pass must be re-frozen,** because `scripts/stage_c` changed and the code pin no longer matches.
- **A refused binary pin uses up the experiment name.** The relay records the start (and the manifest's hash) before it compares the copied binary with `binary_pin`, so after a mismatch the corrected manifest is refused as edited and needs a new `name`. Nothing is spent. Follow-up: check the pin before the start is recorded. Seen on 2026-12-01 (`base-rate-pilot-2026-12-01`, zero rows, stays in the workspace).
- **Reading a live run's files.** While a daemon is stepping a run, its files are appended in place before each database commit, and a rebuild replaces them one file at a time. `replay`, `leak-check`, `project` and `recap` cross-check the files against each other and refuse a mixed view; `check` on an open run can miss the newest step without an error. Read a closed run, or an `export` of it (the relay does: it exports the closed run from the database and runs its checks on that copy). An autoplay goal or decision row is committed in the same transaction as the step it precedes, including the step that spends the budget; it is lost only when that step fails, and then the command returns an error and says how many records were dropped.
