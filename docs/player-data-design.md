# Player-side data in the one database (design spec, draft 2, 2026-12-02)

Status: **built on 2026-12-28**, steps 1 to 6 of §13; step 7 (run folders into the workspace) is not. The owner approved the spec on 2026-12-08.

**Where the build differs from the text below, or settles what it left open:**
- **Claude's calls join their step exactly.** Claude Code sends its `tool_use_id` with every MCP call; the connector stores it with the step, so `step_link` is `tool_use_id`. The clock-time match is only for runs recorded before. Its telemetry does carry the MCP arguments (§5.7 asked), so Claude's `args_json` is filled; results are not in it.
- **A trace check runs before each ledger row** (`scripts/stage_c/trace_check.py`): the player's own record must exist and show no call outside the game tools. Otherwise the row's status is `INVALID_trace`.
- **Turns that made no step** (looks, closing words, the note writer, the probe) are listed in their own part of the run page.
- **`playtrace turns import` takes a whole runs folder.** It skips folders that are not in the database and runs whose turns are stored.
- **Notebooks:** the gate of §7 passed on all 200 notebooks kept under `reports/` (a test repeats it). `playtrace notebook restart` makes the `try1` generation, and `verify` checks that the notes every writer started with are still in the database (`notebook holds`). The relay still writes its `pre`, `post` and `try1` copies: they are small, and they are what a person opens first. A notebook file changed by hand stops new notes until it is put back; a torn line makes the file be set aside and written again.
- **The relay runs with a real collector in the tests** (case 16 of `test_relay.sh`, skipped when none is installed). That found an old fault: `agent-ingest` read a copy of the run with no session id in it, so with the collector on every Claude row became `INVALID_ingest`. It is now given the id.
- **Checked on the laptop, 2026-12-28, on a copy of the real workspace:** the migration kept all 19,777 old rows and all 14 seals; `turns import` stored 61 old runs; one real Claude run was valid. The first real Codex run found two faults, both fixed: the trace check refused a script that only reads `ALL_TOOLS` (a list of names and descriptions, nothing in it can be called), and a call that finished before its response's usage was written was stored one turn too early. Sealed experiments are now verified with the new build (`PLAYTRACE_BIN`), since the binary they pinned cannot open the migrated database.

The spec as approved: Draft 2 applies the expert review in §15; draft 3 (2026-12-02, owner) drops the per-model `store` machinery.

Builds on `docs/run-data-model.md` (SQLite first; §6.2 canonical export), `docs/base-layer-design.md` (D5, D9, D10, D14, §12), `docs/study-gates.md`, and `docs/playtrace-ui/{backend,agent-ux}.md` (§5.3 and §3.6, the data policy). Facts were read from the code at `927451b` on 2026-12-02. Counts come from `ls ~/dev/personal/sdlpop/runs | wc -l`, `du -sh` on that folder, and `sqlite3 -readonly ~/dev/personal/playtrace-ws/playtrace.db` queries on `runs`, `seal_events`.

## 1. What is wrong today

The owner's model: the workspace database is the single source of truth for a run, and JSONL files are exports. That holds for the game side (`runs`, `steps`, `inputs`, `events`, `hashes`, `observations`, `experiments`, `experiment_runs`, `seal_events`). It does not hold for the player side:

| Thing | Where it lives now |
|---|---|
| What the model said and did (turns) | **Tool-loop players:** `<run>/play/log.jsonl` (one line per turn: model, tokens, cost, finish reason, latency, call ids, and per call an envelope with step `seq`) and `play/transcript.jsonl` (messages; no timestamps, no model id). **Claude players:** `<run>/agent.jsonl`, made by `agent-ingest` from Claude Code's OpenTelemetry logs (tokens, cost, latency, request id). Reply text is **off by our choice** (`OTEL_LOG_ASSISTANT_RESPONSES=0`), not impossible. **Codex players:** raw `<run>/cycle/codex/{codex.jsonl,rollout-*.jsonl}`, which nothing reads. |
| Notes | `notebook.jsonl` files, plus the relay's `pre`/`post`/`try1` file copies in the experiment folder. |
| Run folders | In the game repo's `runs/` (`~/dev/personal/sdlpop/runs`: 291 folders, 242 MB). The database holds 41 runs; the other 250 are legacy folders. |
| Viewer turns tab | `src/api/timeline.rs` reads only `agent.jsonl`. Reply text is a stub (`not stored: no turn log yet`). Tool-loop runs show no turns. |

`docs/base-layer-design.md` §4 sketched `turns` and `notebook_entries`. `schema/workspace.sql` has neither.

## 2. Recommendation in one paragraph

Add `model_turns`, `turn_calls`, `notebooks` and `notebook_entries` in schema version 2. Every player kind fills the turn tables **once, at the end of the run, in one transaction**. A turn joins the game step it caused through `turn_calls.step_seq`; the harness derives that link, the model never supplies it. Turn and note text is always stored (the per-model `store` switch is not implemented; nothing uses it). Hidden reasoning is never stored. Existing seals are untouched. New ledger rows carry one extra sha over the turn metadata. Notes move into the database with the database as the source and the notebook file as a projection. OpenTelemetry stays an input for Claude and becomes, later and only if wanted, an export. MLflow does not change. Moving new run folders into the workspace is a separate, last step (§8).

## 3. Tables (schema version 2, additive)

Written by the Rust store. `STRICT`, foreign keys on. Columns are cut to what a reader needs today; a column nobody reads is added later by an additive migration.

```
model_turns(run_id, n,               -- PK; n is 1.. per run, in time order across roles
  role,                              -- 'player' | 'note_writer' | 'probe': plain attribute, not part of the key
  source,                            -- 'tool_loop' | 'claude_otel' | 'codex_rollout'
  parser,                            -- parser/version string; lets a backfill be told from a fresh ingest
  model_requested, model_reported,   -- model_requested NULL where the source does not record it
  t_wall,                            -- RFC 3339; NULL for tool-loop turns backfilled from old logs
  input_tokens, output_tokens, cache_read_tokens,   -- integers; NULL = not reported
  cost_micro_usd,                    -- integer; NULL = not reported (free and subscription models)
  latency_ms, finish_reason,
  reply_text, reply_sha256)          -- reply_text NULL only when the player gives no text (Claude with reply capture off)

turn_calls(run_id, turn_n, idx,      -- PK; FK (run_id, turn_n) -> model_turns
  call_id, tool,                     -- normally 'step' | 'look' | 'help' | 'note' | 'notes' (free text, §10.1); call_id is the stable key (Claude: tool_use_id)
  args_json, args_sha256,
  result_text, result_sha256,        -- game output
  is_error,
  step_seq,                          -- the step this call committed; NULL for look/help/note/errors
  step_link)                         -- 'envelope' | 'wall_window' | 'none'

notebooks(name, generation, experiment NULL)          -- PK (name, generation); generation 0 is live, a try1 is the old file moved aside
notebook_entries(name, generation, seq,               -- PK; seq 1.. per notebook, append-only
  entry_json,                        -- the verbatim line of today's file
  -- generated and indexed from entry_json: id, by, source, model, created, replaces, retracted)
```

**Why two turn tables.** A turn can call `step` twice (two tool calls in one assistant message run one after another; the connector only refuses *concurrent* calls). One `step_seq` on the turn would be wrong for those. Inspect AI, the closest existing log format, also splits a model event from its tool events. Cost if wrong: about an hour of schema work, no re-run.

**Links.** `turn_calls (run_id, step_seq) -> steps (run_id, seq)` targets the run's own steps. A fork's steps are copied into the child (base-layer D2), so a turn always points at a step of its own run; it can never point at a parent's step. For a legacy import (`step_grain = 'input'`) `seq` is an input index, so linking is refused and `step_seq` stays NULL. A note links to its run and tick through its own `evidence` as today.

### 3.1 How the step link is derived

| Player | Source of the link | `step_link` | Verified |
|---|---|---|---|
| Tool-loop | the call envelope in `log.jsonl` (`seq`, `tick_before`, `tick_after`) | `envelope` | read in code and one real log line |
| Codex | `result._meta["playtrace/envelope"]` on each `mcp_tool_call` in `codex.jsonl`: 19 of 19 step items in one real run carried `seq`, `tick_before`, `tick_after` | `envelope` | one real run, 2026-12-02 |
| Claude | `agent-ingest` joins a tool call to acts by **wall-clock window** (`SLACK_MS = 250`, `min_by_key`, reports `unmatched`). Two calls inside the slack, or clock skew, can mis-assign | `wall_window` | read in code |

For Claude the link is best-effort and says so. Preferred option (owner suggestion, 2026-12-02): the connector writes the call's `tool_use_id` into `steps.invocation_json` (which already carries `agent_session`), and the join becomes exact. **First thing to test:** whether Claude Code passes the id to the MCP server with each call (today the connector only sees the per-process session id); if not, the wall-window join stays. Cost: a small connector change; it changes nothing the player sees.

### 3.1a Planner and decision-model runs (autoplay)

`autoplay` (a planner sets goals; a policy or decision model such as Jev or Clef answers per-button every few ticks) already stores each goal and each decision as an event row at its tick, and each decision is one committed step of the held buttons. What is **not** recorded anywhere is the model call behind them: only `latency_ms` is on the event. For a planner-plus-decision-model experiment, cost, tokens and latency per decision are the comparison, so they need rows.

- `model_turns.role` gains `planner` and `policy`; `source` gains `autoplay`.
- `model_turns` gains two nullable columns: `tick` (the decision's tick; joins to the existing `decision`/`goal` event) and `step_seq` (the step that decision produced). A policy call has no tool calls, so it writes no `turn_calls` rows.
- The plugins (`ollama_*`, `systemone_policy.py`) write model, tokens and cost into their output file and `autoplay` passes them on. **Not verified:** what the OpenRouter Decisions API returns for usage and cost; read its response before building.
- Volume: thousands of rows per run instead of dozens. Fine for SQLite; the end-of-run write is batched and the viewer pages the list.
- The turn-metadata sha (§6) covers these rows the same way; no change to the seal.
- Order of work: one more writer, after the tool-loop writer.

### 3.2 When turns are written

**All sources write at the end of the run, in one transaction per run**, after the run is closed. Reasons: (design) one writer at a time in the commit path (`synchronous=FULL` plus fullfsync makes a write per turn slow, and a second writer connection mid-run is the thing §10 refuses for OTel); (design) Claude and Codex data only exists at the end anyway, so one rule fits all. Cost: a crashed run has no turn rows until `turns import` is run on its raw files; today it has no `agent.jsonl` either. A trigger refuses turn rows for an open run.

**Re-ingest** deletes that run's turns and calls and inserts them again in one transaction (calls first, then turns). It is refused if a ledger row already pins a `turns_sha256` for the run and the new dump differs. This is what makes "rows can be repaired by re-ingest" true. It needs the raw files, see §4.

## 4. Hidden reasoning, and the raw files

**Hidden reasoning is never stored.** No column holds it. `src/play.rs:212` already never extracts it. Providers' reasoning token counts are inside `output_tokens`. The viewer shows "reasoning not returned by provider", as today.

Checked on one real Codex rollout (2026-12-02): its 14 `reasoning` records have `summary: []` and only `encrypted_content`. So no readable reasoning is on disk, and draft 1's worry was wrong. The real leak is different: `codex.jsonl` and the rollout hold the model's **visible text**, and `run-child.sh` copies them whatever the model's `store` flag says; the same is true of `play/transcript.jsonl` in older runs and of Claude's `agent-otel.jsonl` if replies are turned on.

Rules:
- **Raw files are kept**, whatever the model. They are the only input for re-ingest, and the Codex rollout is the only full-fidelity Codex source (Codex's own OTel gives timings and output snippets, not full results). The rollout format has no official spec: **pin the Codex version in `agent-ingest` and add a fixture test.**
- Redo cost: none. Old runs are not touched.

## 5. The data policy

`view`, `store` and `train` exist per model in the run config (`src/play.rs` `DataPolicy`, `settings::data_policy_of`). Defaults: `view` and `store` true, `train` false. **No real config sets `store = false` for any model** (only a mock-model test does), so the database does not implement it: **turn and note text is always stored.** Owner, 2026-12-02: drop it. (Hidden reasoning is a different matter and is never stored, §4. The earlier provider classifier error was about trying to extract reasoning, which this design does not do.)

- **`view`** stays an API gate on reading (backend §5.3); **`train`** stays a gate on `export-imitation`. Both read the run config as today. Nothing new is needed in the tables.
- The existing `store` switch in the tool-loop and the notebook (`note_not_stored`) is left alone as dead-but-harmless code. If a model ever needs it, it can be added back as a column; the change is additive.
- **Claude replies (owner decided, 2026-12-07).** Turn on `OTEL_LOG_ASSISTANT_RESPONSES=1` in the relay for models whose data policy allows `store` (the default; a model whose run config says `store = false` gets `0`, which needs no database column), so the turns tab can show what Claude said (set it explicitly; it otherwise falls back to the prompts variable; content is truncated at 60 KB by default). Whether `tool_input` also carries MCP arguments is **not verified**; test once. Until then Claude's `args_json` may be only a truncated Bash string.
- **Small bug to fix separately:** `settings::data_policy_of` matches a key by exact name or by the part after the last `/`, so `a/x` and `b/x` collide and the first wins. That still affects `view` and `train`. Match the full `provider/model` only and reject duplicates at config parse.
- **Deleting a model's text later** is not supported by a command. If ever needed, it is one `UPDATE` plus `secure_delete` and `VACUUM`, and the raw files would have to be removed by hand.


## 6. What the seal covers, and existing seals

Today the sealed canonical export (`records.jsonl`, `export.format` 1) holds the `experiments` row, the ledger rows and the seal history. A ledger row pins the run with `run_sha256` (the five game-side export files; not turns) and the notebook it read with `nb_read` (a sha). **Ten experiments are sealed** in `playtrace.db`.

Recommendation: **the sealed file's layout does not change; new ledger rows carry one new field.**

- `turns_sha256`: sha256 of a canonical dump of the run's turn *metadata*, computed **once, in Rust, beside `run_sha256`** and returned by `run-counts` (the existing channel `COUNT_KEYS` in `exp_runstore.py`). Contents, per turn in `ORDER BY n` and per call in `ORDER BY idx`: `role, n, source, model_reported, input_tokens, output_tokens, finish_reason, reply_sha256`, and per call `tool, args_sha256, result_sha256, is_error`. Keys sorted, explicit `null`s, integers only. **Excluded:** cost and latency (floats formatted differently by Rust and Python), `step_seq` and `step_link` (the derivation is untested for Claude), all text. So a parser fix to the links or a text change never changes it.
- **Order of events** in the relay: run closes, turn ingest, `turns_sha256` computed, ledger row inserted. A new row **always** carries the field; a run with no turns hashes the empty dump. If ingest fails the row is written with the existing invalid status (check the exact name at build). A row without the field is "legacy, no turn record" only for an experiment whose `schema_version` is 1.
- `exp_ledger.py` rejects unknown fields (`check_row`), and `exp_verify.EXPECTED_TYPES` is the same table, so `turns_sha256: str` must be added to `FIELDS` or the first insert fails. The database's `CHECK`s name only specific JSON paths, so an extra key is accepted there.
- **Notebook sha is not a new field.** `nb_read.sha256` stays. With notes in the database, the sha is defined over the bytes `entry_json + "\n"` for `seq` 1..n, which equals the old file prefix only for files with no blank or torn lines. `playtrace import` of a notebook **checks that per file and refuses (or keeps the raw tail separately) otherwise**; this must be tested on a real sealed notebook before relying on it.
- **No `export_format` column** on `seal_events` (draft 1 proposed one): the export bytes carry `export.format`, and `experiments.schema_version` is in the exported row. Version rules by `export.format`; bump it only if the layout changes.
- Python's `verify` does not read the new tables itself; it calls a Rust subcommand (as it does for `run-counts`). The Rust run-store whitelist test (`run_store_touches_only_its_tables`) is extended deliberately.

No existing seal is recomputed or re-sealed. Reasons: (design) turn text is large and may need to be removed one day, so a seal must not depend on it; (design) the export is meant to be shareable and holds no model text (D5). Redo cost if wrong: re-seal an experiment after `unseal` with a reason (seconds). The one choice that cannot be undone is that old sealed rows can never gain the field, which matters only if a past experiment's turns ever need pinning; they do not today.

### 6.1 Schema 2 migration (new work, not yet sized in any plan)

`SCHEMA_VERSION` is compared with `==` (`src/store/mod.rs`) and nothing migrates a database; the header says so. So `workspace migrate` is new code: one `write_tx` with the `CREATE TABLE`s and `PRAGMA user_version = 2`, accepting versions 1..=2 only inside `migrate`. Consequences:
- An experiment's **pinned binary is a v1 binary and refuses a v2 database.** Run `migrate` only when no experiment is running or unsealed; sealed ones are verified with the v2 binary.
- The freeze gate requires the binary's `schema-sha` to equal the sha of `schema/workspace.sql`. Editing that file changes the sha for every freeze made afterwards, which is the intended effect; any *frozen but not yet run* experiment must be re-frozen.
- A test checks that every existing `records.jsonl` sha is unchanged after migrating a copy of the real database.
- Cost if wrong: re-freeze and re-run an experiment, $2 to $4 each. This is the main schedule risk in the spec.

## 7. Notes in the database

`note`/`notes` already all go through `playtrace notes`, so there is one write path. Recommendation: **the database is the source; the notebook file is a projection written by the same function after the commit** (the same pattern as D9's run directory), and `seq` is assigned in the same transaction (`max(seq)+1`) under SQLite's write lock in place of the file `flock`. The relay's `pre`/`post` copies become `(name, generation, upto_seq)` and a sha; `try1` (`mv nb nb.try1; : > nb`) becomes: the old entries get a new generation, the live notebook restarts at seq 1. `id` uniqueness is per `(name, generation)`. Python readers that `open()` a notebook keep working on the projection until they are moved.

Why this at all: the owner's direction (one database, notes included), and the relay's file copies and the `flock` are exactly the places the memory experiments' validity rests on. Risk: this is the highest-risk step; ship it last of the data steps and only after the prefix-sha test above passes. Cost if wrong: revert to files; entries are verbatim so the file can be regenerated.

## 8. Run folders, old runs, backfill

What is in a run folder now: projection files (rebuilt from the database), `run.id`, `play/`, `cycle/` (raw CLI output), `private/`, `config.toml`. After §3 the database holds everything except raw CLI files and projections.

**Recommendation, kept separate from the tables above (nothing in §3 depends on it):**
1. **New runs' folders go to `<workspace>/runs/<label>/`**, through the one path function D9 mentions. Reader, concretely: one root for backup and wipe (D14's argument for the experiment dirs, already moved), and run folders stop sitting in game repos where they can be committed by accident. Costs: about a day (path function, `notebook_roots`, the `src/api` lookups), and two locations (old and new) forever. Not moving is a real option: the folders become raw-file scratch once the database holds everything. Reversible by moving the setting back.
2. **Old folders stay where they are, read-only, kept forever** (run data model decision (n)). Reason: `run_ref`s and old reports cite those paths. (This reason decides nothing for the design; it only avoids churn.)
3. **Backfill only what is in the database.** `playtrace turns import RUN_DIR` reads `play/log.jsonl` + `transcript.jsonl` (or `agent.jsonl`, or Codex raw files) for the 41 DB runs, checks each call's `seq` against `steps`, and stores `parser = 'backfill-…'`. Tool-loop backfills have `t_wall` and `model_requested` NULL. A backfilled run in a sealed experiment gets no `turns_sha256` anywhere, which is consistent (old rows have none). The other 250 folders are imported only when needed (run data model §7.1).
4. The folder's `play/*.jsonl` stays after import; never delete it.

## 9. Viewer: turns tab for every player

`src/api/timeline.rs` reads `model_turns` and `turn_calls`. One path for all players; runs not yet backfilled fall back to `agent.jsonl`. Per turn: model, tokens, cost, latency, finish reason, calls with their step, and one of: text shown, not captured by this player (Claude with reply capture off), hidden reasoning (never). The gate (`policy::visible`) is unchanged, keyed per author model. Cost: a day; no data risk.

Known gaps in what can be shown: Claude per-turn finish reason, Codex per-turn cost (only a total in `cycle/claude.json`), Claude MCP arguments until §5.7 is tested.

## 10. Is it true that players never touch the database? (checked)

Checked by reading code and config, and one real Codex run; no hostile player was run.

**Holds (enforced by tool lists, settings or code):**
- **Claude via MCP** (what `relay.sh` launches): only `step/look/help/note/notes`; Bash, Read, Write, Edit, Glob, Grep, Web, Agent, Skill denied; `env -i` with an explicit list. A note writer has no tools.
- **Tool-loop:** the model gets only `Pinned::tools()`; an unknown tool is a usage error; unknown arguments are refused.
- **Notebook:** `note` and `notes` take no notebook argument; the notebook and the `notes_from` filter come from the run header (`settings.rs`, `Reader::allows`) and both transports use one `playtrace notes` path. `confine` refuses `..`, absolute paths and escaping symlinks.

**Does not hold, or not shown:**
1. **Codex: probed 2026-12-02, no file-read route found.** Launched `codex exec` (0.163.0, model `gpt-6-luna`) the way `run-child.sh` does (fresh `CODEX_HOME`, login symlink, `env -i`, `-s read-only`, empty cwd, `PLAYTRACE_WORKSPACE` forwarded), without the game MCP server. Findings: (a) the `exec` tool is a JavaScript runtime with **no filesystem, no `process`/environment, no `fetch`, imports unsupported**; (b) its only tools are `apply_patch`, the clock and the three MCP-resource tools (no shell, no `exec_command`); (c) `apply_patch` on a file outside the working directory fails with an error that names the path and echoes only the lines the caller supplied, and any real write is blocked by the read-only sandbox (a throwaway file stayed unchanged); (d) asked directly to read the database and the login file, the model declined, but that is behaviour, not a guarantee, so it is not counted. Residual: `apply_patch` can tell whether a path exists and whether a guessed line is in a file (one bit per guess); the MCP-resource tools were not exercised against a server that exposes resources (the real run has only the game server). The login file's contents were never read or printed.
2. **`players/claude`** (older Bash player): can run any `playtrace` subcommand; a command prefix, not a sandbox. Not used by `relay.sh`.
3. **Notebook cross-arm reach.** `notebook_roots` makes the whole workspace a confine root, so a wrong `memory.notebook` could name another arm's notebook or the database file. Caught only by `verify` afterwards.
4. `notes --all` shows retracted and replaced entries (the `notes_from` filter still applies).
5. Reflect-writer prompts carry another model's transcript text when `view` is on (agent-ux §3.6 line 168): a route for prompt injection from stored text.

The risk already exists for files; the database only consolidates it, but one file holding every arm's turns and notes makes a leak bigger, and "players see only what game tools return" is what an experiment's validity rests on.

Recommendation:
- **File mode 0600 is not a defence** (the player runs as the same user). Use an OS-level read deny (a macOS `sandbox-exec` profile denying reads of the workspace and the home directory except what the player needs), or a separate user, or a container.
- **Codex:** the probe above found no read route in the current configuration, so Codex stays eligible. Cheap hardening anyway: forward only the keys `config.toml` lists (the relay's launcher forwards every `PLAYTRACE_*`), set `HOME` to the temp dir where the login symlink allows it, and **re-run the probe whenever the Codex version changes** (the tool list was measured on 0.163; a new version may add a shell or file tool). Keep the probe as a script in `scripts/`. An OS-level read deny is no longer needed for Codex; it stays the answer if a read route is ever found.
- Confine notebooks to `<workspace>/experiments/<game>/<name>/notebooks/` (the relay knows it), `.jsonl` only, instead of the workspace root.
- Refuse `players/claude` for experiments in the relay (code, not convention).
- Treat stored text in reflect-writer prompts as data: delimited and labelled.
- No row-level policies, as the owner said: with the above there is no player-reachable path that needs them. Redo cost: hours; the probe is a test, the rest is small launcher and config changes.

### 10.1 Detection: one trace check for every connector (owner, 2026-12-07)

A check beside the sandbox and tool lists, so config drift or a new client version shows up in the run it affects. **After every run, for every player kind, scan the player's own transcript or trace for any tool use or file access outside the game tools (`step`, `look`, `help`, `note`, `notes`); if there is any, mark the run INVALID.** It runs for Claude too, although its file tools are already denied.

| Player | Trace scanned |
|---|---|
| Tool-loop | `play/log.jsonl` and `transcript.jsonl` (every requested call, including refused ones) |
| Claude | its OTel tool events (`agent-otel.jsonl`, before any allowlist filtering) |
| Codex | `codex.jsonl` and the rollout, including calls made inside `exec` |
| Note writers, probes | same sources; they have no tools or only `note`/`notes` |

Design notes (mine, not the owner's words):
- **Allowlist of tool calls, not a search for forbidden paths**, which would miss a relative or encoded path. A refused or failed attempt counts too: the player tried.
- **A missing, empty or unreadable trace marks the run INVALID.** A check that passes on no input proves nothing.
- Harness-internal tools that read nothing (Codex's `clock__curr_time`) would be false alarms. Exempt them one by one, by name, in one list; decide at build from real traces.
- One function with a small parser per trace format. It reads the raw trace, not `turn_calls`, so an ingest bug cannot hide a call; `turn_calls.tool` is free text so a violating call can still be stored and shown.
- It runs before the ledger row is written (beside turn ingest, §6), using the existing invalid status (exact name checked at build).
- Limit: it sees only what the client records. It detects; it does not prevent.
- Tests: one planted violation per trace format, and one empty trace, must each fire. Cost: about a day; no re-run unless it fires.

## 11. OpenTelemetry and Phoenix

**What exists:** `otel/collector.yaml` receives *Claude Code's* OTel logs into `agent-otel.jsonl`; `agent-ingest` turns that into `agent.jsonl` (metadata by allowlist; `opentelemetry-proto` is a Cargo dependency). It is an **input** for one player kind, not tracing of Playtrace.

**Recommendation: the database stays the store; OTel is, at most, a later export.** Not part of this build.
- Keep the collector as Claude's input.
- If Phoenix is wanted: `playtrace export-otel RUN` writes OTLP from the database (one trace per run, a span per turn, child spans per call), with text where the model's `view` flag allows. **Phoenix importing "a file" is not documented**: its documented routes are live OTLP (HTTP 6006 or gRPC 4317) and a Python dataframe. So the command should *push* to a local OTLP endpoint (or write protobuf), tested once against a local Phoenix before anyone promises it.
- The GenAI semantic conventions are still **Development** status and moved on 2026-06-12 to `semantic-conventions-genai`, with no release yet: pin a commit, and also emit `openinference.span.kind` since Phoenix prefers OpenInference attributes. Use the crate's types for output (hex ids, string 64-bit integers), not hand-written JSON.
- No existing tool replaces a hand-written part: Inspect AI logs are files (not SQLite, no step join), Inspect Scout and Simon Willison's `llm logs` do not ingest Claude or Codex CLI runs or gate by policy.

**Roles (owner question, 2026-12-02; research on primary docs, some points unverified).** Phoenix is the better of the two for this rig: one `phoenix serve` process on a local SQLite file, no Docker, OTLP over HTTP on port 6006, a prompt playground, versioned datasets, experiments, LLM-as-judge evals and human annotation. Langfuse needs six services (Postgres, ClickHouse, Redis, blob storage, web, worker). Neither knows about game steps, and neither replaces MLflow's per-sealed-run params and metrics. So the split is: **database is the record; the playtrace viewer is the per-run view (turns joined to steps); MLflow indexes sealed experiments; Phoenix, if wanted, is a workbench for evaluating prompts and study design**, fed by a replay command from the database, not by live agent telemetry (Claude Code's span names are its own and would render as a generic tree; Codex emits mostly logs). Decision deferred until a concrete evaluation need exists that the viewer plus MLflow does not meet. Phoenix's licence is Elastic 2.0 (source-available).

## 12. MLflow

No change. It reads sealed `records.jsonl` and `status.json` and sends ledger rows only, never text (D10). `turns_sha256` may become a tag. Optional later, under an hour because the index is disposable: per-run `turns` and token metrics from the turn tables (counts only). Old experiments show as now.

## 13. Order of work, and the cost of each choice

Steps ship alone:
1. Fix the policy-key collision (§5). Small commit.
2. Isolation probe and launcher fixes (§10). Independent of the tables.
3. Schema 2 and `workspace migrate` (§6.1), only with no experiment running.
4. Turn writers: tool-loop, then Codex (envelope), then Claude (wall window); `turns_sha256` and the `FIELDS` change; viewer reads the tables (§9).
5. `turns import` for the 41 runs.
6. Notebook tables and the projection (§7), after the prefix-sha test passes on a real sealed notebook.
7. New run folders into the workspace (§8). Optional; may be dropped.

| Choice | Redo cost | Reversible? |
|---|---|---|
| Two turn tables | ~1 h, no re-run | yes, before first use |
| All sources write at run end, in one transaction | small | yes |
| Step link by envelope (tool-loop, Codex), wall window (Claude) | day | rows re-ingest from raw files |
| Text always stored; `store` flag not implemented | additive column later | yes |
| Raw CLI files kept | none | yes |
| Sealed export unchanged; one new ledger field; notebook sha over `entry_json + "\n"` | re-seal in seconds | old sealed rows can never gain the field |
| Schema 2 migration | $2-4 per affected experiment | no downgrade of a migrated database |
| Notes in the database with file projection | revert to files | yes |
| New run folders in the workspace | ~1 day | yes |
| OTel/Phoenix, MLflow | later, under a day | yes |

## 14. Owner's answers (2026-12-07)

1. **Codex in experiments:** moot after the probe (§10): no read route to the database or login. Added at the owner's suggestion: a per-run trace check for every connector (§10.1).
2. **Claude reply text:** yes, for models whose data policy allows `store` (§5).

No open questions. The overall plan is **not yet approved**; nothing is to be built.

## 15. Review record

Draft 1 was reviewed on 2026-12-02 by four lenses: schema and seal provenance, agent isolation and data policy, why-auditor, prior-art scout (no blind designer: every choice here is cheap to redo). Changes in draft 2:
- **Key and links:** `model_turns` key was stated three ways; now `(run_id, n)` with `role` a plain column; `turn_calls` references it. `session`, `cost_basis`, `retries`, `reply_len`, `cache_write`, `notebooks.parent` and `export_format` cut as having no reader.
- **Seal ordering:** the turn sha was pinned before turns existed; now ingest comes first, the field is mandatory in new rows, floats and step links are out of the hash, one Rust implementation. The Python field list (`FIELDS`) must change.
- **Migration:** `==` version check, pinned v1 binaries and the `schema-sha` freeze gate make schema 2 a real cost; §6.1.
- **Notes:** the code already refuses to store a `store=false` model's notes (draft 1 said otherwise); notebook key needs a generation for `try1`; prefix-sha equality holds only for clean files; the file `flock` is replaced by the SQLite write lock with a file projection.
- **Codex:** the receipt carries `seq` (checked), so the call-order fallback is dropped; rollouts hold only encrypted reasoning (checked), so the delete-rollouts decision was dropped; the real leak is visible text copied regardless of `store`.
- **Isolation:** a 0600 file does not stop a same-user player; Codex gets the real `HOME`, the login symlink and every `PLAYTRACE_*` variable; two policy bugs found.
- **Claude:** reply text is off by choice, not impossible; the step link is a wall-window join, not exact.
- **Phoenix file import** is not documented; GenAI conventions are Development status.
- **Folder move** demoted to a separate optional last step with its reader named.
