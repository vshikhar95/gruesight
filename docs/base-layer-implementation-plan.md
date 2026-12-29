# Base layer: implementation plan (2026-11-30, draft 2)

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Status (2026-12-01):** built. The last fix wave and a structural pass are done and reviewed. Every task is built and reviewed except one: the G5 commit hook (5.6) is not built, on purpose. The MLflow exporter (6.2) was built after the merge (`scripts/mlflow_export.py`, `make test-mlflow`). The paid pilot (Task 4.3) was run on 2026-12-01 (see the build record). The relay on MCP (Task 4.1) is built, reviewed and fixed, and its end-to-end test (`scripts/stage_c/test_relay.sh`, 14 cases on the mock game) passes. At the last full `make test` (the merge of `codex/agent-game-evals`, commit `795bf08`): 610 Rust tests passed (1 ignored), 332 Python tests passed, all 14 relay cases ok; `cargo clippy --all-targets -- -D warnings` is clean. A no-spend walk of the how-to on the real game, by a fresh operator, reached a passed `freeze` and `gate` (see the build record). Real Haiku players have played through the relay on the real game: one smoke run and the six-run base-rate pilot, both sealed; only the no-notes arm, so a note-writing arm has not yet run with a real model. The record of what was built, task by task, is the "Build record" section below; the reasons for every departure and what is still owed are in `docs/base-layer-design.md` section 12; how to run an experiment is `docs/experiment-howto.md`. The task text further down is what was planned, and is left as it was. Draft 2 applied a five-lens expert review of draft 1 (see the review record at the end).

**Goal:** build playtrace's base layer as `docs/base-layer-design.md` settles it: a SQLite run store owned by the daemon, the MCP step contract, the experiment layer with freeze and seal, gates that fail closed, and exports. Build it so the next memory experiment can be planned and run using only these pieces.

**Architecture:** there is one SQLite file per workspace. The Rust core creates it and owns the run tables. The daemon holds the engine, the run lock and the commit. Python owns the experiment tables, and the gates and analysis read ledger rows only. The MCP connector is a thin front end over the daemon. Note methods are a declaration file plus an optional command, and the harness runs them. Dependencies point one way: run store ← experiment layer ← gates and analysis ← exports.

**Tech stack:** Rust 2024 (`rusqlite` 0.43 with `bundled` and `hooks`; `rmcp` 3.12; `sha2` and `libc`, both already dependencies); Python 3 stdlib `sqlite3` plus `pytest`; bash for `relay.sh`.

**Spec:** `docs/base-layer-design.md`. Its **§11 overrides the rest of it.** Also read `docs/base-layer-review.md`, `docs/run-data-model.md`, `docs/study-gates.md` and `GLOSSARY.md`. Executors read the design section each task names.

## How to read this plan

- **Phases follow the layers.** Each phase ends with its own contract tests green and is committed on main before the next phase starts. A phase that goes wrong is redone without touching the phase below it.
- **Each phase opens with its contract tests**, named as in design §5. Names that §11 kills are listed as dropped, and new names are marked **[new]**.
- **"Next experiment"** marks work the next memory experiment needs (design §9, with §11). **"Can wait"** marks work that is built when something first needs it.
- **Who builds it.** **Sonnet alone** means a Sonnet subagent implements the task and runs its tests, and the orchestrator checks that the tests ran. **Sonnet + review** means a fresh reviewer reads the diff against the design before the task is closed. Any task that touches the step contract, a commit path, cost accounting, the seal or player-visible text is Sonnet + review.
- **Hours** are for the implementing agent, review included. They are rough, ±50%.
- **`test_relay.sh` is expected to fail from Task 1.5 until Task 4.1**, because the relay still reads run files until it is rewired. No experiment runs in that window. The Rust suite and pytest stay green at every phase.

### Why the layer order and not the data model's stage order

Data model §7 and design §9 put the experiment tables first. They run them on run directories through a small Rust `run_counts` bridge (`dir:` references, `step_grain = 'input'`) and switch to `id:` references later.

This plan builds the run store first. The experiment layer is then built once, against `run_counts` on real database runs. The bridge has no user, so it is dropped.

The stakes allow this. Experiments cost a few dollars and can be re-run, and old runs need only a reader (design D13), so nothing has to keep working through the switch.

```mermaid
flowchart LR
  P0[P0 checks + deps] --> P1[P1 run store + daemon]
  P1 --> S1{{smoke: 3 steps via daemon, run-counts}}
  S1 --> P2[P2 MCP step contract]
  S1 --> P3[P3 experiment layer]
  P2 --> P4[P4 relay on MCP + note methods]
  P3 --> P4
  P4 --> PILOT[about-$1 pilot experiment: new base rate]
  P4 --> P5[P5 gates + analysis]
  PILOT --> P5
  P5 --> NEXT((next memory experiment))
  P5 -.can wait.-> P6[P6 exports + MLflow]
  P1 -.can wait.-> CLI[CLI front end]
  P1 -.can wait.-> REV[review tables]
```

## Build record (2026-12-01)

This is what was built against this plan. Branches: `claude/base-layer` (Rust run store, daemon, import; last commit `d033741`) and `claude/base-layer-exp` (experiment layer, gates, note methods, MCP tools, the relay; the unified tree since merge `808e197`). Commit ids on the second branch are listed by `git log --oneline 2f6c321..claude/base-layer-exp`. Nothing is merged into `main`.

| Task | Status | Commits | How it differs from the plan's text |
|---|---|---|---|
| 0.1 tool-timeout check | done (the controller read the evidence) | `69d6bf6` | None. The client sends a cancellation, so Task 2.5 stays off. |
| 0.2 dependencies, test runners | done (Sonnet alone) | `2908bff` | None. |
| 0.3 rmcp late cancellation | done in the plan | | None. |
| 0.4 rename `study` to `experiment` | done (Sonnet alone) | `3941488` | Kept on purpose: `block_a.py`, `driver*.sh`, `cycle*.sh`, the ledger key `study` and the runs/studies directory. |
| 1.1 schema and Rust opener | done and reviewed | `69ddd0b`, `02caf91` | Durability pragmas run before the schema transaction. Schema later edited in place (see 1.4b-1). |
| 1.2 step commit path | done and reviewed | `5cf7c3d` | `sigkill_after_engine_step_leaves_head` moved to 1.5. |
| 1.3 episodes, counts, export | done and reviewed | `c37b54f`, `e5dca96` | `export_replays` moved to 1.5. Hardening from 1.2 folded in. |
| 1.4a input grammar | done and reviewed | `689baef`, `f561e1a`, `bd4209e` | Split out of Task 1.4 by the controller and landed first. `tap --wait-max` is in ticks. |
| 1.4b-1 store pieces for the run path | done and reviewed | `3c9e8bf` | New. Schema gains sources, core rows, invocation; projection writer; `run.id` sidecar; run lock by run id; fork rows. |
| 1.4b-2 run path wiring | done and reviewed | `4eeee4e`, `3eaef9a` | Replaces the plan's "commit first, then project" and `<ws>/runs/<run_id>/`: the directory stays under the game's runs folder and is rebuilt from the database. New `src/run_store.rs` and `playtrace close`. |
| 1.5 the daemon | done and reviewed (two fix rounds) | `9e1f9bf`, `315e821`, `15229e9`, `3134f0e`, `4406320`, `d033741` | Step deadline per call, tick cap per whole action, stable socket name, engine-less daemon on a closed run. The second round's scoped re-review is folded into the final review. |
| 1.6 legacy import | done and reviewed (two fix rounds) | `84f16d7`, `7bb0966`, `d033741` | One legacy run is one stored run; a retry completes an interrupted import. |
| 2.1 tools `step`, `look`, `help` | done and reviewed (two fix rounds) | `db0a095`, `484ae0e`, `7094691`, `692995f`, `2e6f357` | Built with 2.2 in one commit. Round 2 was reviewed with the Task 4.1 gates review; its findings landed in `1eef6c7`. |
| 2.2 connector on the daemon | done and reviewed (same) | same as 2.1 | The connector no longer spawns `act`. Timeouts computed in one place; `playtrace mcp-timeouts RUN`. |
| 2.3 run settings a player can feel | done and reviewed (same) | `54fe1e0`, `692995f`, `2e6f357` | `claims_told = false` hides status tags; the player-2 prompt and the result envelope follow `budget_shown`. `note --source` added here for Task 4.2. |
| 2.4 the surface covers every player string | done and reviewed (same) | `54fe1e0`, `692995f`, `2e6f357`, `1eef6c7` | One typed table of player text instead of a source scan. |
| 2.5 optional `seen` parameter | not built on purpose | | Off: Task 0.1 found the client sends a cancellation. |
| 3.2 tables, insert, snapshot, seal | done and reviewed | `e01a2d7`, `b647601` | Records append-only always; each seal records `last_row_no`; `sealed_snapshot`; `freeze_sha` written at insert. |
| 3.3 `relay_lib` on the database | done and reviewed | `01aec92`, `18bbc49` | Legacy readers kept through a named allow-list. `relay.sh` modes not yet removed (4.1). |
| 4.1 relay plays through the connector | done and reviewed (one fix round) | `de6707e`, `046c6c8`, `9db6ce5`, `4a5617c`; fix round `22d4d3b`, `0abe241`, `b663634`, `1eef6c7`, `d284492` | Adds the plumbing run (`plumbing = true`), `exp.dir/bin/playtrace`, models pinned from the manifest, a lost session recorded as a rejected line, the `replaced` exclusion. `test_relay.sh` passed 10 cases on the mock game then (13 now). A re-review of the fix round found two small items, fixed in the last fix wave. |
| 4.2 note-method and probe runner | done and reviewed | `90b8e5f`, `e0af755` | Declaration keys `tools` and `writes_notes` added, `during_play` removed; guards follow declared tools; notes counted by stamp. Follow-ups listed for 4.1. |
| 4.3 about-$1 pilot | run 2026-12-01 | `f269ae6` and the commit after it | First real model through the relay. Smoke (`reports/relay-smoke-2026-12-01` (not published)): 1 run, sealed, $0.03. Pilot (`reports/base-rate-pilot-2026-12-01b` (not published)): 6 Haiku runs at checkpoint L2, step budget 40, budget hidden, sealed, $0.12; 227 steps, 1855 ticks, 3 deaths; one run stopped by the player at 27 steps (excluded as `ended_early`, still listed). `base-rate.json` is generated by `experiment.py base-rate`. The smoke found one defect (the relay's scratch copy broke an arm's relative lexicon path), fixed in `7683a13`. |
| 5.1 `verify` | done and reviewed (two fix rounds) | `950fd39`, `86010a6`, `2694415` | Findings are blocking or flags; `invalid` always excluded. |
| 5.2 `finish`, `status.json`, G4 | done and reviewed | `54767f5`, `7a4034a` | Exit 7 when not sealed. `exploratory` manifest key added here. The shell paths are run by `test_relay.sh` since Task 4.1. |
| 5.3 balanced order | done (Sonnet alone) | `f20cef8` | None. |
| 5.4 claim tags, freeze, start gate | done and reviewed | `64a7200`, `392e3e0` | Only PASSED checks pass; the pin walk refuses what it cannot pin. |
| 5.5 rehearsal and plumbing case | done and reviewed (two fix rounds); plumbing case unverified | `40368d5`, `8612829`, `ac2e987` | The freeze checks the record's content. The plumbing case ran in 4.1 (case 8), and `plumbing = true` breaks the freeze circle. |
| 5.6 G5 commit hook | not built on purpose | | Can wait. |
| 6.1 `records.jsonl` | done (Sonnet alone) | `520b12c` | Built because the goal names exports. |
| 6.2 MLflow exporter | built | | `scripts/mlflow_export.py`; design section 12 lists the departures. |
| Last fix wave | done and reviewed | `752e858`, `54361cc`, `7e94c32`, `d32e3e6` | Not in the plan. `plumbing_run.sh MANIFEST` makes the plumbing record for a real manifest; one relay per experiment (lock file, `relay.log`); `run-counts` exits 3 for an open run; stricter manifest and ledger checks (settings validated at load, one prompt hash per arm and role, transport and step grain over every row, status must match the run store's end, the row's model is what the child's result lists); cross-language drift tests; a `Makefile`. |
| Review of the last fix wave, and its three fixes | done | `e681634`, `bd7b72d` | One important finding and eight minor ones. Fixed: the foreign-database error and `run-counts --help` no longer show a player a path or operator advice (I1); a lost-session line is not written for a run that already has a rejected line (M2); the prompt hash is of the exact string sent, an empty hash is refused, and a kept row with a run id and no prompt hash blocks the seal outside exploratory and plumbing runs (M5). The rest are parked, listed in design section 12. |
| Structural pass | done and reviewed (approved, 3 minors) | `b84e55f`, `870caf9`, `cf3e0e4`, `93414bb`, `85fe628`, `6ed0794`, `5738198`; lint `a700a33` | Not in the plan. Behaviour unchanged. Step command language to `src/command.rs`; `src/daemon.rs` split into `src/daemon/` (five files); workspace functions to `src/workspace.rs`; legacy import orchestration to `src/import.rs`; dead scripts to `scripts/legacy/`; module docs. `cargo clippy --all-targets -D warnings` clean, `make lint` added. Move 7 (lazy-import cycles in the Python layer) skipped: none was a mechanical move. |
| Real-game walk and its fixes | done and reviewed (approved with fixes; fixes applied) | `fa63a21`, `4fd5e0f`, `9e20142`, `39eba12`, `056e144`, `eae8d10`, `191fce7`, `35734d9` | Not in the plan. A fresh operator followed `docs/experiment-howto.md` on the real game with no spend. First walk: `plumbing_run.sh` passed for a real-game manifest only after workarounds, and found two defects and several how-to gaps. Fixed: the daemon's socket lives in `<workspace>/sockets` and no environment variable decides its place (a custom `TMPDIR` used to hang a run silently); a note method belongs to an arm's writers, so one arm can hold note-method writers and plain readers; `plan` reports guard ceilings that differ from a note method's; `gate` refuses a note-method arm with no writers, for an exploratory manifest too; the how-to covers git-backed game folders, checkpoint mode and facts, the experiment folder's place, commit order, the rehearsal's decision rule. Second walk: `plan`, `plumbing_run.sh` (with and without a custom `TMPDIR`), `rehearse`, `freeze` and `gate` all passed on a real-game manifest in the natural memory-study shape. The full list of decisions made during the build is `docs/base-layer-rulings.md`. |

Also done since: the mock-game end-to-end run (`test_relay.sh`: relay, ledger, seal, verify, analyse refusal); two real-data checks (`docs/base-layer-checks.md`: check 2, that an operator's own Claude setup does not reach a launched player, and check 3, a real old checkpoint imported, forked and stepped); a final whole-branch review in two lenses (structure and documentation; cross-layer contracts), whose findings are this documentation, the last fix wave and the structural pass above. Still not done: the paid pilot, the G5 hook, the MLflow exporter (built later), and everything in the design's "Known limits and what is still owed".

### Where the build departed from this plan

The reasons are in `docs/base-layer-design.md` section 12. In short:

- The run directory stays under the game's runs folder and is a projection linked by `run.id`; the order is append, then commit, then reply (Tasks 1.4 and 1.5).
- Task 1.4 became 1.4a (grammar), 1.4b-1 and 1.4b-2 (store pieces and wiring); the one-shot `act` path commits through the store as well.
- The store holds every trace row, including core rows and sources; `run_end` is derived.
- The death rule covers every kind of step; the tick cap covers a whole action; the deadline is per call.
- The daemon's reply order, the engine-less daemon on a closed run, the stable socket name and the commit fence.
- Experiment records are append-only always, and a changed freeze needs a new experiment name.
- `verify` findings are blocking or flags, and the freeze, gate and rehearsal fail closed.
- Note methods: guards follow declared tools, notes are counted by stamp, `--source` is harness-only.
- `claims_told = false` hides the status tags, and the budget settings change what the prompt and results say.
- `plumbing = true` manifests; the plumbing case and the relay rewire were built in Task 4.1.
- Task order: the experiment layer ran as a parallel track in a second worktree; Phase 3 and Tasks 5.1 to 5.5 ran before Phase 4.
- Task 4.1 fix round: models are pinned from the manifest, a lost session is a rejected line, a validly replaced row is excluded, a plumbing experiment's rows are marked, and a refused command writes nothing into the directory it refuses.

## Global constraints

**Commits and frozen material**
- **Every commit is public.** The gitleaks pre-commit hook blocks secrets and personal info. Never use `--no-verify`. Never read `.env` values. New fixtures are small and synthetic, never copied from real runs.
- **Frozen material is never rewritten.** That means `docs/sdlpop-memory-study-prereg.md` and everything under `reports/sdlpop-memory-1/`. That experiment's frozen analysis keeps running from its own commit (`e5ca699`), and renames change only current code.

**Words**
- **Use glossary words** in every new name: step, input, tick, turn, episode, experiment, ledger row, step budget, turn cap. A spec's "command" is a step, and its "attempt" is a ledger row.

**The database**
- **Only Rust creates the database.** `store::open` applies `schema/workspace.sql`. Python opens an existing file with URI `file:<path>?mode=rw` (or `mode=ro`) and refuses a missing file. Python tests build their database with a test-only fixture that runs the same schema file.
- **Connection settings, every opener, Rust and Python:**
  - `journal_mode=WAL`, set once at create *outside any transaction*, and asserted at every open;
  - `synchronous=FULL`, `fullfsync=ON` and `checkpoint_fullfsync=ON`;
  - `busy_timeout=10000`, `foreign_keys=ON` and `recursive_triggers=ON`;
  - `application_id` and `user_version` checked at every open.
- **Writes go through one helper per language.** Rust uses `store::write_tx` (`TransactionBehavior::Immediate`). Python uses `experiment.with_write` (`isolation_level=None`, an explicit `BEGIN IMMEDIATE`). Reads use a plain read transaction.
- **SQLite version:** every process refuses to write below 3.51.3, Python included. `relay.sh` and `pytest.ini` name the interpreter they use.
- **Tables are `STRICT`.** `schema/workspace.sql` is versioned with `PRAGMA user_version`, every opener refuses a version it doesn't know, and nothing migrates on open.
- **No synced folders.** Refuse a database whose realpath is under `~/Desktop`, `~/Documents`, `~/Library/Mobile Documents`, `~/Library/CloudStorage` or `~/Dropbox`. A `statfs` check refuses network filesystems only (`nfs`, `smbfs`, `afpfs`, `webdav`, `macfuse`), because cloud folders are local APFS and `statfs` cannot see them.

**Hashing**
- **Canonical JSON** has one Python implementation: `json.dumps(obj, sort_keys=True, separators=(",", ":"), ensure_ascii=False, allow_nan=False) + "\n"`, UTF-8. It is always computed from the stored JSON text, never from typed columns.

**What the player sees**
- **Model-visible text goes through `surface.json`**: every tool string, help, error and tip. The drafts are in design D13, and the `unseen_result` wording is in design §7.1 (accepted in §11). The owner has reviewed the tool text, so new player strings in this plan are kept to the ones a rule forces (the death line, `daemon_unreachable`) and are marked as drafts.
- **Run end reasons:** `step_budget`, `quit`, `closed_by_harness`, `adapter_failed`, `turn_cap`. `quit` exists for playtests only.
- **Player errors:** `step_busy`, `unseen_result`, `run_closed`, `run_failed`, `run_changed`, `daemon_unreachable`, plus usage errors. `result_lost` and `act_busy` no longer exist anywhere in the code.
- **Note limit:** 500 characters, counted as Unicode scalar values. It is recorded on each run, a plan may change it, and the core `note` path enforces it.

**Scope**
- **No migration or compatibility work for old data.** Old run directories and `ledger.jsonl` files are read by the two legacy readers only (design D13).

**Tests**
- Rust contract tests that need the database live as `#[cfg(test)]` unit tests in `src/store.rs`. The crate has no `lib.rs`, so integration tests in `tests/` can't import modules. Binary-level behaviour is tested in `tests/*.rs` through `CARGO_BIN_EXE_playtrace`.
- Python tests run with `pytest` (repo-root `pytest.ini`). A gate treats every non-zero exit as a failure, pytest's exit 5 included.

## Review focus

These are five inputs that the design implies but no §5 test covers. Each has a test, added to the task that owns the code.

1. **A resend that differs only in spacing.** It must count as the same action, or it runs twice. Button names must never be case-folded. Test `resend_with_other_spacing_applies_once` and `button_case_is_kept`, in Task 1.2.
2. **A workspace path with spaces or a symlink.** It must give one socket name and one synced-folder verdict. Test `workspace_path_is_canonical` in Task 1.1. A long path must still fit macOS's 104-byte socket limit: `long_workspace_path_socket_fits`, in Task 1.5.
3. **Restarting a long run (about 30,000 ticks).** It must not trip the step deadline or the start timeout. Test `rebuild_has_its_own_budget` in Task 1.5.
4. **Two experiments in one workspace.** Sealing or unsealing one must not block the other. Test `test_seal_is_per_experiment` in Task 3.2.
5. **A note with emoji or non-Latin text.** It must be measured in characters, not bytes. Test `note_limit_counts_characters` in Task 2.3.

## What happens to the existing branches

Main's history was rewritten on 2026-11-29. `codex/local-workflow`, `claude/player-connectors-47ba14` and `claude/backend-b1-d66170` have **no merge base with main**, so none of them can be rebased or merged. Anything taken from them is copied file by file with `git show <branch>:<path>`, in the task that needs it.

**`codex/local-workflow`**
- **b8a42b2, Codex's SQLite slice.** It holds `src/workspace.rs` (491 lines), `src/workspace.sql` (55), `tests/workspace.rs` (297) and `rusqlite 0.43 bundled`.
  - **Reuse:**
    - the `application_id` and `user_version` open check from `src/workspace.rs` l.110-146 (Task 1.1);
    - the `rusqlite` entry (Task 0.2);
    - the SIGKILL-after-engine-step test, `tests/workspace.rs` l.260-283 (Task 1.2).
  - **Drop the rest:**
    - its schema (`commands`, `input_steps`, JSON event columns, `command_id`);
    - its per-command replay;
    - its create transaction, which would swallow the WAL pragma.

  Design D2, D7 and D9 supersede all three.
- **4c0227c.** It holds a reworded `result_lost`, `act_busy` test assertions and a README "offline workflow" section. **Drop it:** the design removes `result_lost` and `act_busy`.
- **The ~12k lines of fixtures** (`tests/fixtures/api`, about 7.2k lines, plus notes-probe data). They are **already on main**, byte for byte, through the backend-b1 merge, so there is nothing to take. See follow-up 1.
- **`HANDOFF.md` and `docs/planner-executor-research.md`.** **Drop** `HANDOFF.md`, which is stale. The research note is out of scope.

**`claude/player-connectors-47ba14`**
- **6488b85 "surface-fill"** (78 lines across `src/surface.rs`, `src/main.rs`, `tests/surface.rs`, `players/codex/run-child.sh` and `players/claude-mcp/README.md`). **Port it** in Task 2.4. Everything else on the branch is already on main.

**`claude/backend-b1-d66170`**
- **Nothing to take:** all 203 of its commits are on main. **Delete** the local branch once the owner agrees.

**`codex/agent-game-evals`**
- It holds `score.rs`, `init_js.rs`, a JS SDK and controller-practice experiments. **Out of scope.** It is on main's history, so it can be its own PR later. Expect small conflicts with Task 0.4's rename.

---

## Phase 0: checks and dependencies (next experiment, about 4.5 h)

### Task 0.1: Claude Code tool-timeout and cancellation check (Sonnet + review, 2 h)

**Why first:** the result decides whether the step tool gains an optional parameter (Task 2.5). That is a surface change, and Phase 2 must know before it writes the tool text (design D7, "one check before the next freeze").

**Files:** create `docs/base-layer-checks.md`. Scratch code stays outside the repo.

- [ ] Record the Claude Code version that `players/claude-mcp/run-child.sh` resolves. Check it against `clientInfo` in a `surface.json`.
- [ ] Build a minimal rmcp stdio server whose one tool sleeps 30 s. It logs every incoming JSON-RPC message, with timestamps, to a file.
- [ ] Drive it with the real `run-child.sh` flags (`-p`, `--tools`, `--agent player`) and `MCP_TOOL_TIMEOUT=5000`. Confirm the timeout is honoured in `-p` mode.
- [ ] Run these cases. For each, record whether a `notifications/cancelled` naming the request arrives and when, what the model is shown, whether the client re-sends the call with a new id, and whether the call moves to the background and later yields a result:
  - (a) the wall-clock timeout;
  - (b) an idle timeout with no progress notifications;
  - (c) a client interrupt in stream-json mode;
  - (d) SIGTERM to the client.
- [ ] Write `docs/base-layer-checks.md` with the version, the four outcomes and a verdict:
  - **Cancellation received in (a):** design D7 option 3 stands.
  - **Not received:** Task 2.5 is turned on.
  - **The client re-sends with a new id:** stop and bring it to the orchestrator, because that would run a step twice under any option.
- [ ] Commit.

### Task 0.2: dependencies and test runners (Sonnet alone, 0.5 h)

**Files:** `Cargo.toml`, `Cargo.lock`, create `pytest.ini`, create `requirements-dev.txt` (pins `pytest`), `README.md` (test section).

- [ ] Add `rusqlite = { version = "0.43", features = ["bundled", "hooks"] }`. Record the bundled SQLite version in the commit message, and check that it is ≥ 3.51.3.
- [ ] Write the failing test `scripts/stage_c/test_experiment_layer.py::test_python_sqlite_is_new_enough` (`sqlite3.sqlite_version_info >= (3, 51, 3)`).
- [ ] Run `pytest -q`. It passes on the pinned interpreter. If it fails, the error names the fix.
- [ ] Commit.

### Task 0.3: rmcp late cancellation, read only (done in this plan)

The rmcp 3.12.0 source was read but not run.

- **A cancel for a request still running** cancels that request's `RequestContext.ct` synchronously in the service loop (`service.rs:1722-1728`). The loop also drops the handler's later reply (`service.rs:1571-1573`).
- **A cancel for any request**, running or already answered, is dispatched to `on_cancelled`. For the server role, `peer_cancels_subscriptions` is `false` (`service.rs:183`), and the dispatch happens at `service.rs:1775-1790`.
- **Ordering:** handlers and notifications are spawned in the order stdio delivers them. `src/mcp.rs` runs a current-thread runtime, so the spawns run FIFO.

Task 2.2 tests all three facts against the real rmcp.

### Task 0.4: rename `study` to `experiment` in code names (Sonnet alone, 2 h)

**Why in Phase 0:** `test_relay.sh` is still green here; from Task 1.5 to Task 4.1 it is expected to fail, so the rename could not be checked then.

**Files:**
- `git mv scripts/stage_c/study.py scripts/stage_c/experiment.py`, and `study_analyze.py` to `experiment_analyze.py`;
- `relay.sh`: `--study` becomes `--experiment`, and `STUDY` becomes `EXP`;
- `relay_lib.py`, `test_relay.sh`, `note_judge.py`, `cycle_status.py` and `test_guard.py`;
- `studydir` becomes `expdir` everywhere.

**Rule:** do not touch `reports/sdlpop-memory-1/` or `docs/sdlpop-memory-study-prereg.md`. Scripts that served only a finished experiment (`block_a.py`, `probe_analyze.py`, `run_block_a.sh`, `cycle*.sh`, `driver*.sh`, `make_bases*.sh`) are deleted, not renamed, when nothing current imports or calls them. Git keeps their history.

- [ ] Run `python3 scripts/stage_c/study.py --test` and `scripts/stage_c/test_relay.sh`. Both pass before the change.
- [ ] Rename.
- [ ] Run `git grep -n -e 'study\.py' -e studydir -e '--study' -- scripts/ src/ players/`. It prints nothing. For each deleted script, `git grep -n <name>` prints nothing.
- [ ] Run `experiment.py --test` and `test_relay.sh` again. They pass.
- [ ] Commit.

---

## Phase 1: run store and daemon (next experiment, about 24 h)

**Contract tests** (design C1 and C3). The database-level ones are unit tests in `src/store.rs`. The binary-level ones are in `tests/daemon.rs` and `tests/import.rs`.

**C1 kept:**
- `step_is_all_or_nothing`, `stale_sequence_is_refused`, `sequence_and_ticks_are_contiguous`, `zero_tick_step_commits`;
- `one_call_is_one_step`, `reads_make_no_step`;
- `budget_step_closes_run`, `retry_of_budget_step_returns_receipt`, `restart_keeps_run_closed`, `closed_run_is_immutable`;
- `episode_rules`, `fork_counts_only_played_steps`;
- `counts_and_sha_match_export`, `export_replays`;
- `input_needs_no_step`, `legacy_import_keeps_input_grain`.

**C1 reworded** for the lookup at prior+1 (§11, dispute 3):
- `retry_returns_saved_receipt`;
- `same_prior_race_returns_one_receipt` (replaces `same_id_race_returns_one_receipt`).

**C1 dropped:** `same_id_other_text_is_refused`. There is no step ID any more. It is replaced by `other_action_at_same_prior_reports_head_moved` **[new]**.

**C1 [new]:**
- `death_stops_the_step` (§11, dispute 6);
- `step_belongs_to_episode_it_started_in`;
- `wait_counts_ticks`;
- `turn_cap_is_an_end_reason`;
- `run_records_transport`;
- `commit_error_then_free_closes_run`;
- `sigkill_after_engine_step_leaves_head`;
- `two_openers_create_one_schema`;
- `writes_refused_by_triggers` (also covers `INSERT OR REPLACE`).

**C3 kept:** `engine_holder_holds_lock`, `second_daemon_becomes_client`, `wedged_adapter_closes_run`, `lock_free_after_daemon_kill`, `clients_take_no_run_lock`, `openers_set_pragmas` (Rust half).

**C3 dropped:** `status_answers_during_step`. The daemon stays serial (§11, dispute 7).

### Task 1.1: schema file and Rust opener (Sonnet + review, 3.5 h)

**Files:** create `schema/workspace.sql` and `src/store.rs`; modify `src/main.rs` (`mod store;`).

**Interfaces, produces:**
- `store::open(workspace: &Path) -> anyhow::Result<rusqlite::Connection>`. In order:
  1. open with `busy_timeout`;
  2. if the file is new, set `PRAGMA journal_mode=WAL` outside any transaction (retry on BUSY);
  3. in one `write_tx`, create the schema from `include_str!("../schema/workspace.sql")` if `user_version` is 0, and set `application_id` and `user_version`;
  4. set the remaining pragmas;
  5. assert `journal_mode == "wal"` and the version.

  It refuses synced folders, an unknown version and an old SQLite.
- `store::write_tx<T>(c: &mut Connection, f: impl FnOnce(&Transaction) -> Result<T>) -> Result<T>`.
- `store::workspace() -> Result<PathBuf>` returns the realpath of `PLAYTRACE_WORKSPACE`.
- `playtrace schema-sha` prints the sha256 of the embedded schema text, for the freeze pin set (Task 5.4).
- `playtrace workspace init` runs `store::open` and nothing else. `relay.sh` calls it before `experiment.py start`, so Python never meets a missing database in normal use.

**Schema** (design §4, with §11 and the review applied). Every table is `STRICT`.
- **Tables:** `games`, `game_builds`, `runs`, `steps`, `inputs`, `events`, `hashes`, `observations`, `experiments`, `experiment_runs`, `seal_events`.
- **Not built** (each can wait for its first reader): `turns`, `artifacts`, `run_files`, `notebook_entries`, and the three review tables.
- **Differences from §4:**
  - `steps` has **no `step_id`**.
  - `runs` gains `transport` (`'mcp'|'cli'|'tool_loop'|'none'`), `turn_cap`, `note_limit`, `budget_shown` (`'hidden'|'start'|'every_step'`) and `claims_told` (0 or 1, default 0).
  - `end_reason` allows `turn_cap`.
  - `experiment_runs` has **no `measures`**.
  - `seal_events` has `UNIQUE(experiment, n)`, where `n` is counted per experiment.
- **Triggers** are `BEFORE INSERT`, `BEFORE UPDATE` and `BEFORE DELETE` on every guarded table:
  - a closed run refuses rows in `steps`, `inputs`, `events`, `hashes` and `observations`;
  - a closed run's `head_seq` and `tick` cannot change;
  - a sealed experiment refuses writes to `experiments` and `experiment_runs`;
  - `seal_events` refuses updates and deletes, and accepts an insert only when `n` is that experiment's maximum plus 1;
  - every generated column of `experiment_runs` has its `json_type` check.

The experiment tables live in this one file, but only Python writes them. Design D16 enforces that in Phase 3.

- [ ] Write the failing unit tests:
  - `openers_set_pragmas` (each pragma read back);
  - `refuses_synced_folder` (a fake `HOME` with `Documents/ws`);
  - `refuses_unknown_schema_version` (`user_version` 999);
  - `workspace_path_is_canonical`;
  - `two_openers_create_one_schema` (two threads open a new file at once; one schema, WAL on);
  - `writes_refused_by_triggers` (insert, update, delete and `INSERT OR REPLACE` against a closed run and a sealed experiment).
- [ ] Run `cargo test store::`. They fail.
- [ ] Implement.
- [ ] Run them again. They pass.
- [ ] Commit.

### Task 1.2: the step commit path (Sonnet + review, 6 h)

**Files:** `src/store.rs` (unit tests in the same file).

**Interfaces, produces:**

```rust
pub struct StepOutcome {
    pub inputs: Vec<InputRow>,      // start_tick, ticks (>0), buttons
    pub events: Vec<EventRow>,      // tick, kind, standard_kind, span, data
    pub hashes: Vec<(u64, String)>,
    pub tick_after: u64,
    pub text: String,               // the observation the player gets
    pub dropped_inputs: u32,        // inputs not run because a death stopped the step
}

pub struct Receipt {
    pub seq: u64,
    pub action: String,             // normalised; lets a restarted front end recognise a retry
    pub tick_before: u64,
    pub tick_after: u64,
    pub text: String,
    pub closed: bool,
    pub end_reason: Option<String>,
}

pub enum Lookup { Saved(Receipt), HeadMoved { head: u64, at_next: Receipt }, Free }

pub fn normalise_action(raw: &str) -> String;
pub fn lookup(c: &Connection, run: &str, prior_seq: u64, action: &str) -> Result<Lookup>;
pub fn commit_step(c: &mut Connection, run: &str, prior_seq: u64, action: &str,
                   wall: (String, String), o: StepOutcome) -> Result<Receipt>;
pub fn record_look(c: &mut Connection, run: &str, tick: u64, text: &str) -> Result<()>;
pub fn close_run(c: &mut Connection, run: &str, reason: &str) -> Result<bool>; // false if already closed; then wal_checkpoint(TRUNCATE)
```

**Rules** (design D3 and D7(b), with §11 applied):
- **`normalise_action`** splits on `;` and whitespace and drops empty segments. It lower-cases only the first token of each segment (the verb), keeps every other token verbatim (buttons and `k=v` values included), and joins segments with `"; "`. It never reorders or case-folds arguments.
- **`lookup`** reads the step at `prior_seq + 1`:
  - absent: `Free`;
  - the same normalised action: `Saved`;
  - a different action: `HeadMoved`.
- **The daemon checks in this order:** lookup, then closed (`run_closed`), then head equals prior (`stale_sequence`).

  A resend of the step that spent the budget therefore returns `Saved`, with `closed = true`.
- **`commit_step`** runs in one `write_tx`:
  - it inserts the step, its inputs, its events (with ordinals assigned per tick), its hashes (a second hash at a tick must be equal) and its observation;
  - it runs `UPDATE runs SET head_seq=?, tick=? WHERE id=? AND head_seq=?`, which must change exactly one row;
  - in the same transaction, if the played step count has reached `step_budget`, the run closes with `step_budget`.
- **On any commit error**, roll back and drop the transaction, then run `lookup` in a fresh read.
  - `Saved`: the step landed, so reply with it.
  - `Free`: the engine has advanced past what the store holds, so the daemon closes the run with `adapter_failed`.

- [ ] Write the failing unit tests: every C1 test except the episode, fork, export, death and import ones, plus `resend_with_other_spacing_applies_once` and `button_case_is_kept` (Review focus 1). Specifically:
  - `step_is_all_or_nothing`: a `commit_hook` returns true (rollback). Assert no step, input, event, hash or observation row, and an unchanged head.
  - `retry_returns_saved_receipt`: a `wal_hook`, guarded by a `static AtomicBool` so it fires once and only on the test connection, returns an error after the commit lands. Assert that the resend equals the receipt and the head is unchanged.
  - `same_prior_race_returns_one_receipt`: two connections with one prior. The loser's `UPDATE` changes 0 rows and rolls back, and its lookup returns `Saved`.
  - `commit_error_then_free_closes_run`.
  - `sigkill_after_engine_step_leaves_head`: a binary-level test in `tests/daemon.rs`, ported from Codex's `tests/workspace.rs` l.260-283.
- [ ] Run `cargo test store::`. They fail.
- [ ] Implement.
- [ ] Run them again. They pass.
- [ ] Commit.

### Task 1.3: episodes, `run_counts`, export and projection (Sonnet + review, 3.5 h)

**Files:** `src/store.rs`; `src/main.rs` (subcommands `run-counts` and `export`); `src/recap.rs` (`deaths_of` reads from the store).

**Interfaces, produces:**
- `store::episodes(c, run) -> Vec<Episode>` and `store::run_counts(c, run) -> RunCounts`.
- CLI `playtrace run-counts RUN_ID --json` prints:

  ```json
  {"steps": 40, "ticks": 2210, "deaths": 2, "end_reason": "step_budget", "transport": "mcp",
   "step_grain": "call", "first_death_step": 14,
   "episodes": [{"steps": 14, "ticks": 610, "end": "terminated", "outcome": "death"}],
   "run_sha256": "<hex>"}
  ```

  - There is no `measures` key (§11, dispute 8).
  - It refuses an open run, and it reads in one read transaction.
- `playtrace export RUN_ID OUT_DIR` writes five files in key order: `header`, `inputs.jsonl`, `trace.jsonl`, `hashes.jsonl`, and `steps.jsonl` (seq, action, tick_before, tick_after; **no step ID**).
  - `run_sha256` is computed by the same code, over those bytes, in that order.
  - It refuses a target inside a git work tree.

**Export and the live projection.** The same writer code produces the export and the daemon's live run directory (Task 1.5). Readers that run after the run (the replay verifier, `leak-check`, `agent-ingest`, `bundle`, `judge`) keep reading the run directory.

**The authorizer, Rust side (D16):** `run_store_touches_only_its_tables`. A test installs rusqlite's authorizer on the connection used by `run_counts` and `export`, denying the experiment tables, and makes one deliberate read of `experiment_runs` that must be denied.

**Episode rules:**
- Episode 1 starts at the first played tick.
- A `fail` or `success` standard-kind event terminates the episode.
- When the run closes, the open episode is truncated, and an empty one is not reported.
- A step belongs to the episode it started in, and `first_death_step` follows the same rule.

- [ ] Write the failing tests: `episode_rules`, `step_belongs_to_episode_it_started_in`, `fork_counts_only_played_steps`, `counts_and_sha_match_export`, `export_replays` (the existing replay verifier runs on the export), `run_records_transport` and `run_store_touches_only_its_tables`.
- [ ] Run them. They fail.
- [ ] Implement.
- [ ] Run them again. They pass.
- [ ] Commit.

### Task 1.4: input grammar, one step per call, death stops the step (Sonnet + review, 3.5 h)

**Files:** `src/main.rs` (grammar `parse` ~l.1040-1121, `HELP` l.486-501, `exec` l.1159-1267, `run_line_st` l.1389-1430); `src/run.rs` (`step_until` l.404-447 and `drive` l.449 return a `StepOutcome`; the existing file writer becomes `Run::project(&StepOutcome)`, called only after the commit, see Task 1.5).

**Grammar** (design D13):
- `hold <button>... <ticks>`.
- `wait <ticks>` (ticks, no longer seconds).
- `wait-until <kind>[k=v] [--max <ticks>]`.
- `tap ...`.
- `press` and `step N` are removed.
- `look`, `help`, `hash`, `layout` or `quit` inside an action is a usage error before anything runs.
- `help` states the game's ticks per second.

**Death** (§11, dispute 6):
- `drive` already advances in hash-interval chunks. After each chunk, if a `fail` standard-kind event was emitted, the input stops there: its input row is cut to the ticks that actually ran, and the remaining inputs are dropped.
- The observation ends with one draft line for the surface: `"You died. N later input(s) in this step were not run."`.

**Turn cap:** `turn_cap_is_an_end_reason` checks that `close_run(.., "turn_cap")` is accepted and appears in `run_counts`. The cap itself is enforced by the relay (Task 4.1).

- [ ] Write the failing tests:
  - `one_call_is_one_step`: a three-input `;` action, a `tap` and a `wait` each give one step row.
  - `wait_counts_ticks`.
  - `death_stops_the_step`: the mock adapter dies partway through input 2 of 3, giving one step, two input rows (the second one cut short) and `dropped_inputs = 1`.
  - `turn_cap_is_an_end_reason`.
- [ ] Run them. They fail.
- [ ] Implement.
- [ ] Run them again. They pass.
- [ ] Commit.

### Task 1.5: the daemon owns engine, lock and commit (Sonnet + review, 5.5 h)

**Files:**
- `src/daemon.rs`: `Request`/`Response` l.56-103, `socket_path` l.128, `serve` l.252-325, `handle` l.360-403.
- `src/run.rs`: replace `lock_if_run` l.716 with `lock_run`. `create` and `resume` read and write the store.
- `src/main.rs`: `new`, `session`, `fork`, and the `act` client l.~880-900.
- `src/notebook.rs`: `note` l.567 stops taking the run lock.
- `src/autoplay.rs`: takes `lock_run`.

**Interfaces, produces:** the daemon socket protocol is line-delimited JSON, tagged by `op`.

**`{"op":"step","prior_seq":n,"action":"..."}`**, answered by one of:
- `{"ok":"receipt",...Receipt}`;
- `{"ok":"head_moved","head":n,"at_next":Receipt}`;
- `{"err":"run_closed","end_reason":"...","last":Receipt}`;
- `{"err":"stale_sequence","head":n}`;
- `{"err":"usage","text":"..."}`.

**`{"op":"look"}`**, answered by `{"ok":"view","text":"...","head":n,"closed":bool,"end_reason":...}`.

**`{"op":"head"}`**, answered by `{"head":n,"closed":bool,"end_reason":...,"last":Receipt or null}`.

**`{"op":"close","reason":"..."}`**, answered by `{"closed":true,"already":bool}`.

**`ping` and `stop`** work as today.

What the error answers mean:
- `head_moved`: another session stepped this run.
- `stale_sequence`: the caller is *ahead* of the store, as after a restore or a fork. Experiments allow one connector per run.

A resend after a lost reply is the same `step` request again. The lookup comes first, so a resend is always safe. A serial daemon queues the resend behind a running step, so no in-flight table is needed (§11, dispute 7).

**The run directory becomes a projection the daemon keeps.** About 30 source files read run files directly: `player.rs`, `experience.rs`, `facts`, `fork.rs`, `notebook.rs`, `recap.rs`, `outcome.rs`, `src/api/*` and others. Porting each of them to the database has no user before the next experiment. So:
- **The directory:** `<ws>/runs/<run_id>/` keeps today's files (`inputs.jsonl`, `trace.jsonl`, `hashes.jsonl`, `wall.jsonl`) plus the sidecars (config copy, lexicon, `surface.json`, `run.lock`).
- **Writing it:** the daemon commits first, then appends to the projection with `Run::project`.
- **Rebuilding it:** on start, the daemon rewrites the four run files whole from the database, so a crash between the commit and the append cannot leave them wrong.
- **What is the record:** the database. `run_sha256` and every count come from it, never from the files.
- **Forks:** a fork copies its parent's sidecars from the parent's directory.

The reason is cost. A reader moves to the database when it needs to, as the can-wait list says.

**Rules** (design D9 items 1-7):
- **The lock:**
  - The daemon takes `lock_run` (`libc::flock(LOCK_EX|LOCK_NB)` on a dedicated `run.lock` file it never closes or reopens), extending the existing helper, before it rebuilds the engine.
  - If the lock is held, it exits with "served", and its starter waits for the holder's socket up to the start timeout.
  - No client takes the run lock: not `note`, not `fork`, not the `act` client. The one-shot test path is the only exception.
- **The socket:** `socket_path` is `<private 0700 dir>/pt-<first 16 hex of sha256(realpath(workspace) + run_id)>.sock`. It replaces `DefaultHasher`.
- **The adapter and the deadline:**
  - The adapter is started with `.process_group(0)`, as `daemon.rs` l.207 already does for the daemon.
  - A watcher thread calls `libc::killpg(pgid, SIGKILL)` when one step exceeds `step_deadline`. The owning thread reaps the child, commits nothing of that step, and closes the run with `adapter_failed`.
  - The test also covers a kill that races a late commit.
- **The rebuild:** rebuilding the engine on start has its own budget, `rebuild_secs`, separate from the step deadline.
- **Forks:** `fork` copies the parent's rows up to the checkpoint in one `write_tx`. The child gets `fork_seq` and `parent_tick`, and no closed state or budget from the parent.

**Smoke at the end of the phase:** start a daemon on the mock game, send three `step` requests and one resend, close the run, and run `run-counts`. Expect three steps and a valid `run_sha256`.

- [ ] Write the failing tests:
  - `projection_matches_store_after_restart`: append, kill before the projection write, restart, and the files equal an export;
  - the six C3 tests kept above;
  - `rebuild_has_its_own_budget` (Review focus 3);
  - `long_workspace_path_socket_fits`;
  - `engine_holder_holds_lock`, which also asserts the lock file descriptor is never reopened.
- [ ] Run `cargo test --test daemon`. They fail.
- [ ] Implement.
- [ ] Run them again. They pass, and `tests/runlock.rs` is updated to the new lock rules.
- [ ] Run the smoke.
- [ ] Commit.

### Task 1.6: minimal legacy import (Sonnet + review, 2 h)

**Built by default.** The existing checkpoints, including the transfer checkpoint L2-room4 (a fork of a pilot run), are old runs, and the pilot (Task 4.3) needs one. Skip this task only if the next plan records fresh checkpoints in the new store.

The import replays the old inputs, which is also how they are verified. The checkpoint's `run_sha256` is then pinned by the freeze (Task 5.4).

**Files:** `src/store.rs`; `src/main.rs` (`playtrace import DIR`); test in `tests/import.rs`.

- [ ] Write the failing test `legacy_import_keeps_input_grain`:
  - a legacy fixture directory with three inputs imports as three steps of one input each, with `step_grain = 'input'`;
  - a directory whose replay hashes differ is refused, and nothing is inserted.
- [ ] Run it. It fails.
- [ ] Implement: replay with the existing verifier, then call `commit_step` once per legacy input.
- [ ] Run it again. It passes.
- [ ] Commit.

---

## Phase 2: MCP step contract (next experiment, about 10 h, +2 h if Task 2.5 is turned on)

**Contract tests** (design C2; files `tests/mcp.rs` and `tests/surface.rs`).

**Kept:** `lost_reply_applies_once`, `cancelled_then_same_action_applies_once`, `cancelled_then_other_action_gets_unseen_result`, `late_cancel_marks_unseen`, `new_connector_shows_last_result`, `look_after_missed_step_shows_it`, `surface_covers_all_player_text`.

**Dropped** (§11, dispute 7): `same_id_in_flight_waits` and `other_step_in_flight_is_busy`. The connector's own `try_lock` still answers a concurrent call with `step_busy`, tested by `concurrent_call_is_step_busy` **[new]**.

**[new]:**
- `cancel_mid_step_marks_unseen`: the case dispute 1 is about.
- `restart_then_same_action_applies_once`.
- `cancel_then_next_call_is_ordered` (§11, dispute 9).
- `run_changed_resyncs_head`.
- `adapter_failure_reads_as_run_failed`.
- `budget_shown_modes`.
- `note_limit_counts_characters`.

### Task 2.1: tools `step`, `look` and `help` (Sonnet + review, 2 h)

**Files:**
- `src/player.rs`: `ACT_DESC` l.132, schemas l.136-157, `tools()` l.253-266, `call` l.273-298.
- `src/mcp.rs`: `INSTRUCTIONS` l.12, the `act_busy` check l.51, `write_surface` l.31-50 (which calls `act help` with a retry loop and becomes the `help` tool).
- `PROTOCOL.md` and `README.md`.
- `players/claude-mcp/.claude/settings.json` (the allow list) and `players/claude-mcp/.claude/agents/player.md` (its `tools:` line and its "never resend" text).

Steps:
- [ ] Write the failing test `reads_make_no_step` at the MCP level: `look` and `help` leave the head unchanged.
- [ ] Run it. It fails.
- [ ] Implement:
  - replace `act` with `step`, `look` and `help`, using design D13's draft text and the server instructions;
  - rename `act_busy` to `step_busy`;
  - delete `result_lost`;
  - the player profile names the new tools and says the retry rule from the server instructions.
- [ ] Run it again. It passes.
- [ ] Commit. Old names may remain in `run-child.sh` and `tests/mcp.rs` until Tasks 2.2 and 4.1; the final grep is in Task 4.1.

### Task 2.2: the connector talks to the daemon and keeps the pending receipt (Sonnet + review, 5 h)

**Files:** `src/player.rs` (`act` l.310-404 and `spawn_timed` l.501-529 are replaced); `src/mcp.rs` (adds `on_cancelled` and reads the request's `ct`).

**Decision:** the connector calls the daemon socket directly (`daemon::call`), not through a `playtrace act` subprocess. The pending/seen state belongs to one player session, so it lives **in the front end**, in the connector's memory. The daemon stores receipts and knows nothing about what a player has seen.

**State:**
- `head: u64`, the remembered head;
- `pending: Option<(RequestId, Receipt)>`, where the receipt carries its `action`;
- `unseen: bool`;
- `cancelled: bounded set of RequestId` (the last 64).

**Rules** (design D7(b) and (c), with §11 and the review applied):
- **At start,** the connector sends `head`. If `last` is present, it becomes pending with `unseen = true`.
- **`on_cancelled(id)`** always inserts `id` into `cancelled`. If `id` names the pending request, it also sets `unseen = true`.

  `on_cancelled` sets the flag with no `.await`. The runtime stays current-thread, and the test asserts it. rmcp spawns the cancel's task before the next request's task, so the flag is set before the next call reads it.

  Every call also yields once before reading the flag, as §11 says. With spawn order already FIFO, the yield is a second guard, not the mechanism.
- **Storing a receipt.** Every reply that carries a receipt makes it pending: `pending = (this request id, receipt)`, `unseen = cancelled.contains(this id) || ct.is_cancelled()`. This covers a cancel that arrived while the step was still in flight.
- **`step` while unseen:**
  - the action normalises equal to `pending.action`: return the pending receipt and send nothing;
  - a different action: `error[unseen_result]` plus the receipt text, and nothing runs.
- **`step` while seen:** send `step` with `prior_seq = head`.
  - `receipt`: set `head = seq`.
  - `head_moved`, or `stale_sequence`: send `head`, set `head` and pending to the store's (unseen), and answer `run_changed`.
  - `run_closed`: answer `run_failed` when `end_reason = adapter_failed`, otherwise `run_closed`, either way with the last receipt.
- **Socket errors.** If the socket breaks or times out, send the same request once more, starting the daemon first if it is gone. The lookup makes the resend safe. If that also fails, answer `daemon_unreachable`, which says nothing was lost and to call `step` again.
- **`look` while unseen:** the receipt text, then the current view.
- **Timeouts nest:** `step_deadline + rebuild_secs` < connector wait < client tool timeout. All three come from the launcher profile. Today's 600,000 ms in `run-child.sh` becomes a computed value.

- [ ] Write the failing tests:
  - `lost_reply_applies_once`: the test daemon drops its first reply after committing; one step row exists.
  - `cancelled_then_same_action_applies_once`.
  - `cancelled_then_other_action_gets_unseen_result`.
  - `cancel_mid_step_marks_unseen`: a slow mock adapter; cancel while the step runs, then a different action gets `unseen_result`.
  - `late_cancel_marks_unseen`: the cancel arrives after the response.
  - `cancel_then_next_call_is_ordered`: the cancel and the next call are written back to back on one stdio write. Assert the next call sees `unseen`, and assert the runtime is current-thread.
  - `new_connector_shows_last_result`.
  - `restart_then_same_action_applies_once`: kill the connector after a commit, then the same action with a new connector gives one step row.
  - `look_after_missed_step_shows_it`.
  - `run_changed_resyncs_head`.
  - `adapter_failure_reads_as_run_failed`.
  - `concurrent_call_is_step_busy`.
- [ ] Run `cargo test --test mcp`. They fail.
- [ ] Implement.
- [ ] Run them again. They pass.
- [ ] Commit.

### Task 2.3: run settings the player can feel (Sonnet + review, 1.5 h)

**Files:** `src/player.rs` (`note` l.406-463, `NOTE_DESC` l.133, the `notes` description); `src/notebook.rs` (`MAX_LINE` stays as the storage limit); run creation in `src/main.rs`.

These are run settings each pre-registration fixes (§11):
- `budget_shown`: `hidden` (the default), `start` or `every_step`.
- `claims_told`: whether the `notes` description says claims are checked. The default is not told.
- `note_limit`: 500.

`budget_shown = start` changes the server instructions, so `surface_sha256` differs per arm and is pinned per arm.

- [ ] Write the failing tests:
  - `budget_shown_modes`: `hidden` shows nothing; `start` puts the budget in the server instructions; `every_step` appends "N steps left" to each step result.
  - `note_limit_counts_characters`: 500 scalar values pass, emoji included; 501 give `note_too_long`; the limit is read from the run row.
  - `claims_told_toggles_text`.
- [ ] Run them. They fail.
- [ ] Implement.
- [ ] Run them again. They pass.
- [ ] Commit.

### Task 2.4: the surface covers every player string (Sonnet alone, 1.5 h)

**Files:** `src/surface.rs`, `src/main.rs`, `tests/surface.rs`, `players/codex/run-child.sh`, `players/claude-mcp/README.md`.

- [ ] Port 6488b85 with `git show 6488b85 -- <file>`, by hand, adapted to main's `src/surface.rs`.
- [ ] Write the failing test `surface_covers_all_player_text`. It collects every string the connector can return (tool text, help, error texts and fix lines, the idle tip, the death line, `unseen_result`, `daemon_unreachable`, the `budget_shown` and `claims_told` variants) and asserts each is in `surface.json`.
- [ ] Run it. It fails.
- [ ] Implement.
- [ ] Run it again. It passes.
- [ ] Commit.

### Task 2.5 (only if Task 0.1 found no cancellation): optional `seen` parameter (Sonnet + review, 2 h)

This is design D7 option 4, the fallback. `step` takes an optional `seen`, the last sequence the player read. When it is present and lower than `head`, the connector treats the pending receipt as unseen. Test `seen_param_closes_silent_drop`. It changes the surface, so it lands before the next freeze.

---

## Phase 3: experiment layer (next experiment, about 7 h)

**Contract tests** (design C4, C9 and C3's Python half; file `scripts/stage_c/test_experiment_layer.py`).

**All of C4:** `test_row_insert_is_one_transaction`, `test_string_fields_are_refused`, `test_rejected_row_blocks_seal`, `test_sealed_experiment_refuses_writes`, `test_seal_events_are_append_only`, `test_unseal_keeps_history`, `test_old_seal_recomputes`, `test_experiment_layer_touches_only_its_tables`, `test_plan_bytes_do_not_depend_on_location`.

**From C9 and C3:** `test_legacy_rows_keep_old_names`, `test_openers_set_pragmas`.

**From C7, here because the seal needs it:** `test_canonical_bytes` and `test_snapshot_sha_equals_file_sha`.

**[new]:**
- `test_seal_is_per_experiment`;
- `test_ledger_fields_are_generic`: no field named `reflect_*`, `writer_*` or `recognition_*`, and exactly the three costs;
- `test_python_refuses_missing_db`;
- `test_rows_are_built_from_typed_values`.

### Task 3.2: tables, insert, snapshot, seal (Sonnet + review, 4.5 h)

**Files:** `scripts/stage_c/experiment.py`, `scripts/stage_c/test_experiment_layer.py`, and `scripts/stage_c/conftest.py` (a test-only database fixture that runs `schema/workspace.sql` and inserts run rows, plus the authorizer fixture).

**Interfaces, produces:**

```python
def connect(workspace: Path, readonly=False) -> sqlite3.Connection   # mode=rw|ro URI; never creates; settings, version, app id, synced checks
def with_write(conn) -> ContextManager     # BEGIN IMMEDIATE ... COMMIT/ROLLBACK
def load(manifest: Path) -> Exp            # exists; Exp gains .id ("<game>/<name>") and .dir (<ws>/experiments/<game>/<name>)
def build(exp) -> list[dict]               # exists; rows hold no absolute path; carry checkpoint id, config rel-path, notebook name, step_budget
def start(exp) -> None                     # inserts the experiments row once; refuses a different manifest_sha256
def insert_row(exp, row: dict) -> int      # with_write; idx inside the txn; on any failure append to exp.dir/rejected.jsonl, fsync, raise
def canonical_bytes(exp_row: dict, rows: list[dict], seal_events: list[dict]) -> bytes   # design D5(d); rows parsed from stored row_json text
def snapshot(exp, below_n=None) -> tuple[list[dict], str]   # one read txn; rows ORDER BY row_no; sha of canonical_bytes
def rows(exp, legacy=False) -> list[dict]  # snapshot(exp)[0]; legacy=True reads <dir>/ledger.jsonl only
def seal(exp) -> str                       # with_write: refuse if rejected.jsonl non-empty; compute sha; insert seal event
def unseal(exp, reason: str) -> None       # insert unseal event; deletes nothing
```

**Ledger row fields:** design §4's list, minus `measures`, `nb_pre_seq` and `nb_post_seq` (notebooks stay files), plus `transport` and `exploratory`. The costs are `cost`, `note_cost` and `probe_cost` only. No `plan.jsonl` is written anywhere, and `experiment.py plan MANIFEST` prints the plan.

**A known limit, stated:** a killed run writes no row and no rejected line, so its spend is missing from `total`. That is today's behaviour, and the dollar ceiling in the launcher stays the backstop.

- [ ] Write the failing tests: all of this phase's list except the legacy one and the typed-row one.
  - `test_canonical_bytes` pins the bytes for a fixture containing `1e-07`, `3.0`, `-0.0`, a non-BMP character and a refused NaN.
  - `test_experiment_layer_touches_only_its_tables` installs `set_authorizer`, which denies anything outside `experiments`, `experiment_runs` and `seal_events`, plus `ATTACH` and DDL. It makes one deliberate read of `steps` and asserts it is denied.
- [ ] Run `pytest scripts/stage_c/test_experiment_layer.py`. They fail.
- [ ] Implement.
- [ ] Run them again. They pass.
- [ ] Commit.

### Task 3.3: relay_lib on the database, and the legacy reader (Sonnet + review, 2.5 h)

**Files:** `scripts/stage_c/relay_lib.py` (`row`, `total`, `hastry`, `nextidx`, `state`, `slot`, `chainended`, `endtick`; `val()` is deleted); `scripts/stage_c/experiment.py` (`row` builds the ledger row from typed values).

**Every relay run belongs to an experiment.** The relay modes without `--study` (rounds, probe, the ad hoc chain) are removed. An ad hoc batch is a small unfrozen experiment, so there is one ledger path.

- [ ] Write the failing tests:
  - `test_legacy_rows_keep_old_names`: a fixture `ledger.jsonl` with `acts` and `reflect_cost` comes back unchanged.
  - `test_total_counts_rejected`: `total` adds the costs in `rejected.jsonl` and fails closed on a missing cost.
  - `test_rows_are_built_from_typed_values`: `experiment.py row` takes JSON on stdin, the counts come from `$BIN run-counts`, and a cost passed as the string `"0.12"` is refused before the insert.
- [ ] Run them. They fail.
- [ ] Implement:
  - every ledger subcommand becomes a query through `experiment.py`;
  - `endtick` reads the tick through `run-counts`.
- [ ] Run them again. They pass.
- [ ] Commit.

---

## Phase 4: relay on MCP and note methods (next experiment, about 8.5 h)

**Contract tests** (design C5; file `scripts/stage_c/test_note_method.py`, plus `test_relay.sh` cases).

**All of C5:** `test_new_method_changes_no_schema`, `test_plugin_has_no_workspace_access`, `test_note_cost_comes_from_cli_json`, `test_notes_are_counted_by_the_harness`, `test_cost_over_ceiling_fails_closed`, `test_pin_set_includes_note_methods`, `test_analysis_ignores_note_method_names`. `test_plugin_has_no_workspace_access` checks the environment and the working directory only. The boundary is a convention, not a sandbox (§11, dispute 11).

**[new]:** `relay_closes_turn_cap_runs` and `relay_records_transport`.

### Task 4.1: the relay plays through the connector (Sonnet + review, 4.5 h)

**Files:**
- `scripts/stage_c/relay.sh`: prompt l.196-205, daemon start l.209-211, play launch l.221, close l.226-232, leak check l.276-290, ingest and replay l.292-299;
- `scripts/stage_c/cycle_status.py` (`row`, which derives status and `INVALID_*`);
- `players/claude-mcp/run-child.sh` and `.mcp.json`;
- delete `scripts/stage_c/relay_wrap.py` and its copy into `bin/`.

**Changes:**
- **The relay no longer uses the shell stub.** The relay already reads the live run directory (Task 1.5), so only the transport changes here.
- **The child:**
  - it gets `--tools mcp__playtrace__step,mcp__playtrace__look,mcp__playtrace__help`, plus `note` and `notes` per role;
  - it gets `--max-turns` equal to the turn cap, 3 × `step_budget`;
  - `.mcp.json` starts the connector from `$EXP/bin/playtrace`, the pinned binary;
  - the connector gets its run, game, role and timeouts through explicit environment variables, because the relay starts children with an empty environment.
- **The prompt** says "You have N steps" only when `budget_shown` is not `hidden`.
- **Ending a run:**
  - the relay reads the child's own result JSON; on `error_max_turns` it closes the run with `turn_cap`;
  - any other early stop is closed with `closed_by_harness`;
  - the turn count is never assumed.
- **After the run:**
  - the relay calls `$BIN export` into a scratch projection;
  - `replay`, `leak-check` and `agent-ingest` run on it;
  - `cycle_status.row` derives status from `run-counts` and the projection.
- **Pins:**
  - the launcher sha becomes the sha256 of a sorted walk of `players/claude-mcp/`, with each relative path and each file's bytes;
  - the leak check scans `surface.json`.

Steps:
- [ ] Write the failing tests: the `test_relay.sh` cases `relay_closes_turn_cap_runs` (a stub child that reports `error_max_turns`) and `relay_records_transport` (the ledger row has `transport = "mcp"`), on the mock game.
- [ ] Run them. They fail.
- [ ] Implement.
- [ ] Run them again. They pass, and every existing relay case passes on MCP.
- [ ] Run `git grep -nI -e act_busy -e result_lost -e 'mcp__playtrace__act' -- . ':!docs/' ':!reports/'`. It must print nothing (hidden directories included).
- [ ] Commit.

### Task 4.2: the note-method and probe runner (Sonnet + review, 3 h)

**Files:**
- create `scripts/stage_c/note_method.py` (the harness side);
- create `note-methods/reflection.toml` and `note-methods/reflection.py`;
- `relay.sh`: the reflect block l.234-241, recognition l.242-248 and the writer block l.250-274 are replaced by one call each;
- `experiment.py`: the pin set.

**Scope:** build the runner, the `reflection` method, and whichever method and probe the next plan pre-registers. The lmgame-style method and the recognition probe are built when an arm or a probe names them. `test_new_method_changes_no_schema` already proves that a new method plugs in.

**Interfaces, produces:** the declaration TOML, the input JSON and the output JSON are exactly as design D11 gives them.

```python
def run_after(method: Path, run_id: str, notebook: str, exp) -> dict
```

It returns the ledger fields: `note_method`, `note_method_sha256`, `note_launched`, `note_ok`, `note_failure`, `note_cost`, `notes_written` and `note_ids`. A probe returns `probe`, `probe_ok` and `probe_cost`.

**Rules** (design D11):
- **The command:**
  - it runs in an empty scratch directory, `<exp.dir>/scratch/<run_id>/`;
  - its environment holds no workspace path;
  - its outputs and logs stay in that directory, and only their shas reach the ledger row.
- **Model calls and cost:**
  - `tools.ask` and `tools.resume` go through the pinned launcher, and each writes the CLI's JSON into the scratch directory;
  - the cost and the models are read from those files, and an unknown cost is a failure.
- **Notes** are counted by their stamp (run and source), read from the notebook file. Notebooks stay files until something needs them in the database (see the can-wait list). This overrides design §9, which lists notebooks in the database (data model stage 4) as required: file notebooks already work, each ledger row pins the notebook bytes it read by sha in `nb_read`, and nothing in the next experiment reads a snapshot by sequence. Check first that each notebook entry names the run and source that wrote it (`src/notebook.rs` `Entry`, ~l.65); if not, add those two fields (0.5 h).
- **Guards:** the declaration's `model` and `ceiling_usd` must equal the manifest's `guards`, or the freeze refuses.

- [ ] Write the failing tests: all of C5. `test_new_method_changes_no_schema` runs a made-up third method and compares the sha of `sqlite_master` before and after.
- [ ] Run `pytest scripts/stage_c/test_note_method.py`. They fail.
- [ ] Implement.
- [ ] Run them again. They pass.
- [ ] Commit.

### Task 4.3: the about-$1 pilot for a new base rate (orchestrator, 1 h; **needs the owner's OK to spend**)

**Why:** the old base rate is deaths per `act` under the line count (design F1), and it cannot be converted. The next plan's Model section needs deaths per step and per tick under the new step.

- [ ] Write a tiny unfrozen experiment manifest, `reports/<next>-pilot/experiment.toml`:
  - the next experiment's checkpoint;
  - the no-notes arm;
  - the planned model and step budget;
  - about six runs;
  - a cost guard of $1.50.

  It runs through `relay.sh --experiment`, marked `exploratory = true` (Task 5.4).
- [ ] Run it. Then seal it with `seal(exp)` (Task 3.2). `finish` arrives in Task 5.2.
- [ ] Generate `reports/<next>-pilot/base-rate.json` from `rows(exp)`: steps, ticks, deaths, episodes, end reasons and turn-cap hits per run, with each `run_sha256` and the seal's `records_sha256`. The numbers are generated, never typed.
- [ ] Commit. The next manifest's `[rehearsal]` table cites that file's sha.

---

## Phase 5: gates and analysis (next experiment except G5, about 15 h)

**Contract tests** (design C6, with §11 applied; file `scripts/stage_c/test_gates.py`).

**Kept:** `test_one_reader`, `test_failing_check_blocks`, `test_rehearsal_rows_pass_the_real_insert`, `test_rehearsal_clusters_by_plan_chain`, `test_analysis_refuses_unsealed`.

**Extended:** `test_verify_checks_budget_and_grain` becomes `test_verify_checks_budget_grain_and_endings`.

**Rewritten** (§11, dispute 4): `test_hook_fails_closed_without_workspace` becomes `test_hook_runs_only_staged_experiments` and `test_hook_passes_without_workspace`.

**[new]:**
- `test_status_json_is_replaced_not_appended` (moved here from C7, because `finish` writes the file);
- `test_counts_match_run_store`;
- `test_exclusions_agree`;
- `test_freeze_refuses_without_rehearsal`;
- `test_gate_refuses_sealed_experiment`;
- `test_exploratory_runs_but_never_analyses`;
- `test_pin_set_covers_tree`;
- `test_finish_runs_on_every_exit`.

These tasks follow gates rollout §9. Its hold ("after sdlpop-memory-1 finishes") is met: that experiment finished at `e5ca699`.

### Task 5.1: `verify` (Sonnet + review, 3 h)

**Files:** `scripts/stage_c/experiment.py`, which gains `verify(exp, snap) -> Verdict` and `excluded(row, manifest) -> str | None`.

**Checks:**
- **Gates §8's list.**
- **Endings:** every row whose `end_reason` is not `step_budget` is flagged. That covers `turn_cap`, `closed_by_harness` and `adapter_failed`, and `quit`, which experiments do not allow.
- **Uniformity:** one `step_grain`, one `transport` and one `surface_sha256` per arm.
- **Counts:** every row's `steps`, `ticks`, `deaths`, `episodes` and `run_sha256` must equal what `$BIN run-counts RUN_ID` prints now. This runs as a subprocess, so the experiment layer still never reads run tables.

**Exclusions:** `excluded()` is the one place exclusions are computed. It applies the manifest's exclusion rules, which come from each pre-registration. `verify` and `analyse` both call it.

**Output:** `complete`, `stopped_at_cap` or `incomplete`, with counts after exclusions.

- [ ] Write the failing tests: `test_verify_checks_budget_grain_and_endings`, `test_counts_match_run_store` (a row with an edited `deaths` fails) and `test_exclusions_agree`.
- [ ] Run them. They fail.
- [ ] Implement.
- [ ] Run them again. They pass.
- [ ] Commit.

### Task 5.2: G3 `finish` with `status.json`, and G4 (Sonnet + review, 3.5 h)

**Files:**
- `experiment.py`: `finish` and the `unseal` CLI;
- `relay.sh`: `trap finish EXIT`, active only under `--experiment`. On exit 0, a verify failure turns it into exit 7, and exits 2-6 are left as they are. The header comment and `test_relay.sh`'s exit-code cases change with it;
- `experiment_analyze.py`: `analyse(exp)`.

**Rules:**
- `analyse` takes one `snapshot` and passes the rows and the sha to both `verify` and the analysis. It refuses unless the latest seal event is a `seal` with that sha, and the report header cites it. The analysis reads those rows only: `run_metrics` and the hard-coded arm ids are deleted, and arm ids come from the manifest.
- `status.json` follows design D6's schema. It is written whole from one `snapshot`, as a temporary file in the same directory, then `fsync`, then `os.replace`, then an `fsync` of the directory. `short_chains` replaces `too_little.txt`.

- [ ] Write the failing tests:
  - `test_status_json_is_replaced_not_appended`;
  - `test_analysis_refuses_unsealed`;
  - `test_finish_runs_on_every_exit` (a cap exit and a normal exit);
  - `test_one_reader`, run in a subprocess, because audit hooks can't be removed. A `sys.addaudithook` for `open` and `sqlite3.connect` allows only the manifest and its directory, the arm configs, `prereg_checks.py`, the workspace database through `snapshot`, and `$BIN`. A grep asserts that only `rows(legacy=True)` mentions `ledger.jsonl`.
- [ ] Run them. They fail.
- [ ] Implement.
- [ ] Run them again. They pass.
- [ ] Commit.

### Task 5.3: balanced order (Sonnet alone, 2 h)

This is gates §6: `order = "balanced" | "shuffled"`, and a manifest with no `order` key plans as `shuffled`.

- [ ] Write the failing test `test_order_balanced` (gates §5's example) on a fixture manifest with counts 24 and 7.
- [ ] Run it. It fails.
- [ ] Implement.
- [ ] Run it again. It passes.
- [ ] Commit.

### Task 5.4: claim tags, freeze (G1) and start gate (G2) (Sonnet + review, 3.5 h)

This is gates §5 and §8. `relay.sh --experiment` calls `experiment.py gate`, and a refusal is exit 6.

**The pin set** is computed as follows, and `freeze.json` records it:
- every file under `scripts/stage_c/`, `note-methods/`, `probes/`, `players/claude-mcp/` and `schema/`;
- the prereg, the manifest, the arm configs and `prereg_checks.py`;
- the binary's sha (`$EXP/bin/playtrace`, the relay's existing `bin/` copy);
- the binary's `playtrace schema-sha`, which must equal the sha of `schema/workspace.sql`;
- each checkpoint run's `run_sha256`.

The pin set also covers every path that a note-method or probe declaration names in `files`, such as `players/claude/reflect-a.txt`.

**Exploratory runs stay possible.** A manifest with `exploratory = true` skips the freeze checks in G2. In exchange, `analyse` refuses it, every ledger row carries `exploratory: true`, and its numbers can feed a rehearsal model but never a result. This replaces today's ad hoc relay mode (Task 3.3). Test: `test_exploratory_runs_but_never_analyses`.

**G2 refuses** when:
- the freeze record has changed;
- a pin differs;
- a `pre` test fails;
- the collected claim ids differ from `freeze.json["claims"]`;
- the experiment's latest seal event is a `seal`, so a resume would spend money that the database then rejects.

- [ ] Write the failing tests: `test_failing_check_blocks`, `test_untagged_claim_fails_freeze`, `test_gate_refuses_changed_pin`, `test_gate_refuses_sealed_experiment`, `test_exploratory_runs_but_never_analyses`, `test_pin_set_covers_tree` (a new file under a pinned directory, not in the pin set, fails the freeze).
- [ ] Run them. They fail.
- [ ] Implement.
- [ ] Run them again. They pass.
- [ ] Commit.

### Task 5.5: dress rehearsal and plumbing case (Sonnet + review, 3 h)

This is gates §7, with design D4's change: the rehearsal writes ledger rows through the real `insert_row`, not traces. Its model numbers come from the manifest's `[rehearsal]` table, which cites the pilot's `base-rate.json` sha. The stub child moves to `scripts/stage_c/stub_child.sh`.

The freeze is wired to require the rehearsal and the plumbing case.

- [ ] Write the failing tests: `test_rehearsal_rows_pass_the_real_insert`, `test_rehearsal_clusters_by_plan_chain`, the mutation canaries, `test_freeze_refuses_without_rehearsal`, and the `test_relay.sh` `--experiment` plumbing case.
- [ ] Run them. They fail.
- [ ] Implement.
- [ ] Run them again. They pass.
- [ ] Commit.

### Task 5.6: G5 commit hook (can wait; Sonnet alone, 1 h)

`.githooks/pre-commit` runs the `pre` tests only for experiments whose `reports/<x>/` files are staged, and passes when the workspace cannot be found. It is an early warning only, because G2 repeats the checks.

- [ ] Write the failing tests: `test_hook_runs_only_staged_experiments` and `test_hook_passes_without_workspace`.
- [ ] Run them. They fail.
- [ ] Implement.
- [ ] Run them again. They pass.
- [ ] Commit.

---

## Phase 6: exports (can wait)

The seal and the report cite `records_sha256` from `snapshot`, so the next experiment needs no export file.

### Task 6.1: write `records.jsonl` (Sonnet alone, 1 h)

`experiment.py export MANIFEST` writes `<exp.dir>/records.jsonl` from `snapshot`, and refuses a target inside a git work tree. Test `test_export_file_matches_seal`.

### Task 6.2: MLflow exporter (after gates rollout step 2, and when the owner wants search; Sonnet + review, 3 h)

This is design D10 with §11 applied.

- **One MLflow experiment per experiment ID,** with `records_sha256` as a tag.
- **The seal comes from the database.** The exporter reads the last `seal_events` row with one read-only query. It refuses unless that row is a `seal` whose sha equals the file's sha.
- **The store path is always an argument.**
- **Isolation:** `mlflow` lives in an optional `requirements-mlflow.txt`.

Tests:
- `test_mlflow_refuses_unsealed` (now checks the database row);
- `test_mlflow_sends_no_text`;
- `test_mlflow_reads_only_the_export_and_seal_row` (replaces `test_mlflow_reads_only_two_files`).

---

## Can wait: built when something first needs it

| Item | Trigger | Estimate |
|---|---|---|
| **CLI front end** over the daemon: `--json` on every command, a cheap `status` ("did my last step run?"), a head file, a short skill file | the first experiment with a CLI arm (§11, D8) | 3-4 h |
| **Review tables** (`reviews`, `review_evidence`, `findings`; design D12, C8 tests) | the judge or the note judge first writes reviews | 3-4 h |
| **Notebooks in the database** (`notebook_entries`, `nb_pre_seq`/`nb_post_seq`; data model stage 4). Needs append-only triggers, `UNIQUE(name, id)` with `INSERT OR IGNORE`, an autoincrement seq, and notes allowed after a run closes | relay file copies become a problem, or a reader needs snapshots by seq. Until then each ledger row pins the notebook bytes it read by sha | 3 h |
| **lmgame-style note method; recognition probe** | an arm or a probe names them | 1.5 h; 1 h |
| **`records.jsonl` file; MLflow** (Phase 6) | someone wants the file; MLflow as above. **`records.jsonl` is built (Task 6.1, `520b12c`); MLflow too (Task 6.2).** | 1 h (done); 3 h (done) |
| **G5 hook** (Task 5.6) | any time; early warning only | 1 h; not built |
| **`turns`, `artifacts`, `run_files` tables; turns from `agent-ingest`** | an analysis reads turns, or a large file needs content addressing | 2-3 h |
| **Autoplay: one decision = one step**, with harness presses as inputs that have no step (design D2) | the first experiment or playtest scored on autoplay steps. Until then autoplay holds the run lock through `Run::acquire` (done in Task 1.4b) and commits each `Run::step` as its own step (`Run::autocommit`) | 2 h |
| **`check_failed` rows in the store.** `playtrace check` rewrites `trace.jsonl` to add `check_failed` rows; they are not in the database, so the next rebuild of the run directory drops them (`check` can be re-run, and `checks.json` is untouched). The store already accepts the kind | someone reads `check_failed` rows from a run that was played after its check, or a gate needs checks in the export | 1 h |
| **Daemon `status` during a step** (`status_answers_during_step`). The daemon is serial, by section 11 | someone needs a status answer while a step runs | not estimated |
| **Split `src/daemon.rs`** into `daemon/{proto,client,server,ops,socket}.rs` (about 880 lines today) | the final review's cleanup pass | not estimated |
| **A test that a second adapter in the daemon is an error** (today a process-wide flag with a code comment) | the final review's cleanup pass | not estimated |
| **`player-1` and `relay-0` prompts name a step count whatever `budget_shown` says** (`relay-0` must stay byte-exact) | an experiment uses the Bash transport with `budget_shown = hidden` | not estimated |
| **A `slow` marker for the Python suite** (it takes 3.5 to 6 minutes) | the suite is run often | not estimated |
| **`playtrace play` as a daemon client** | when `play` is used for anything counted | 1-2 h |
| **`verify --legacy` on `sdlpop-memory-1`** (gates §12.2). Needs `build_legacy`, which compares by notebook name and writes nothing beside the manifest, run on a copy | someone wants that audit; the frozen analysis already reported the ledger matching the plan | 2 h |
| **Moving run-directory readers to the database** (`player.rs`, `experience.rs`, `fork.rs`, `notebook.rs`, `recap.rs`, `outcome.rs`, `src/api/*`, `bundle`, `judge`, `check`, the viewer) | a reader needs something the daemon's live projection does not give it | 1 h each |
| **Read API for experiments** (`src/api/studies.rs` reads `<runs_dir>/studies` and the ledger; it goes stale after Task 0.4 and the move to `<ws>/experiments/`) | the viewer needs to list new experiments | 1-2 h |

## Hours

| Phase | Next experiment | Can wait |
|---|---|---|
| P0 checks and dependencies | 4.5 | |
| P1 run store and daemon | 24 (22 if Task 1.6 is skipped) | |
| P2 MCP step contract | 10 (+2 if Task 2.5) | |
| P3 experiment layer | 7 | |
| P4 relay, note methods, pilot | 8.5 | |
| P5 gates and analysis | 15 | 1 (G5) |
| P6 exports | | 4 |
| Can-wait list (beyond G5 and P6) | | about 22 |
| **Total** | **about 69 (±50%)** | **about 27** |

The riskiest work is Tasks 1.2, 1.5 and 2.2: the commit path, the daemon and the connector's pending logic. They are where a retry could run twice, so each gets a review against design D7 and D9 before it closes.

## Follow-ups (not in this plan)

1. **The fixture review never happened.** Data model §9.7 asked for the ~12k lines of real run fixtures to be checked against the data policy before they reached main. They reached main through the backend-b1 merge. A short audit of `tests/fixtures/api` and the notes-probe data against gitleaks and the data policy is owed.
2. **`codex/agent-game-evals`** can become its own PR after Task 0.4.
3. **The analysis method** for the next experiment is that plan's answer strategy (issue 3), not the base layer.

## Review record

Draft 1 was reviewed on 2026-11-30 by five Sonnet lenses: SQLite durability, step contract, gates and provenance, why-auditor, and prior art. Draft 2 applies these findings:

**Blockers fixed**
- **Hook tests become unit tests in `src/store.rs`.** The crate is binary-only, so integration tests could not reach `store`.
- **WAL is set outside the create transaction.** Inside a transaction it is a silent no-op.
- **A cancel that arrives while the step runs is no longer forgotten.** The connector keeps a `cancelled` set and checks `ct`.
- **`Receipt` carries its `action`.** Without it, a restarted connector could run a retry twice.
- **The pilot runs as a tiny unfrozen experiment.** After Task 3.3 there is no ledger outside an experiment.
- **The pin set is specified.** It covers the binary, the schema, the launcher profile, `relay.sh`, note methods and checkpoint runs.

**SQLite and commit path**
- Only Rust creates the database.
- `checkpoint_fullfsync` is set.
- Python's SQLite meets the version floor too.
- Every write goes through one helper.
- Triggers cover `INSERT OR REPLACE`.
- `seal_events` numbers per experiment.
- Tables are `STRICT`, and canonical bytes come from the stored JSON text.
- A commit error rolls back before the lookup, and `Free` after an error closes the run.

**Step contract**
- `normalise_action` never case-folds buttons.
- Clearing `unseen` and resyncing after `run_changed` are spelled out.
- `run_closed` carries `end_reason`, so an adapter failure reads as `run_failed`.
- The timeout nesting includes `rebuild_secs`, and `daemon_unreachable` is added.
- The race test is deterministic, with a current-thread assertion, replacing the 200-run repeat.
- A death stops a long `hold` mid-input.
- The relay reads the child's `error_max_turns`.
- The hidden profile files are renamed.
- Task 0.1 gains the idle, interrupt, re-send and background cases.

**Gates**
- `verify` re-derives counts through `run-counts`.
- `excluded()` is shared by `verify` and `analyse`.
- `analyse` uses one snapshot.
- Ledger rows are built from typed values.
- `trap finish EXIT` covers every cap exit.
- G2 refuses a sealed experiment and compares claim ids.
- The freeze requires the rehearsal.
- The launcher sha hashes a directory walk.

**Build less**
- Notebooks in the database, lmgame, the recognition probe, the `turns`/`artifacts`/`run_files` tables, `verify --legacy` and the export file all move to the can-wait list.
- Rust's `sqlite_is_new_enough` placeholder is dropped.
- The projection serves only the next experiment's readers.
- The legacy import is conditional.

**Review marks:** Tasks 1.6, 2.3 and 3.3 gain review.

**Prior art**
- `libc` `flock` and `killpg` (already dependencies), and `process_group(0)` from std; no new crates.
- rmcp's `RequestContext.ct`.
- `statfs` for network filesystems only.

**After the advisor's pass on draft 2**
- The run directory stays as a projection the daemon keeps (written after each commit, rebuilt from the database on start), because about 30 source files read run files directly; draft 2 had silently assumed they would move.
- The rename moved to Phase 0, while `test_relay.sh` is still green.
- The pilot seals with `seal(exp)`; `finish` comes later.
- The old-name grep moved to the end of Task 4.1.
- `exploratory = true` keeps ad hoc relay runs possible after G2.
- The legacy import is built by default; the pilot needs an old checkpoint.
- Notebooks staying files is stated as an override of design §9.
- The yield before reading the cancel flag is kept as §11 says.
- A Rust authorizer test covers D16's run-store side.
- The pin set covers note-method `files`.

**Not adopted:** marking a saved receipt as "did not run again". It is a new player-visible string, the design says showing a result twice is harmless, and the owner has already reviewed the tool text.
