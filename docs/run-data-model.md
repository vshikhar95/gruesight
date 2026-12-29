> **Note (2026-12-01):** this is a design record the base-layer build started from. Names such as `study.py`, `--study`, `plan.jsonl`, `ledger.jsonl` and `act` are historical.
> What was built is described in `docs/base-layer-design.md` section 12, and how to use it is in `docs/experiment-howto.md`.

# Playtrace data model: SQLite first (spec, draft 3, 2026-11-29)

Based on Codex's data-model note (`codex/local-workflow`, b8a42b2). Revised to the owner's decision of 2026-11-28: one SQLite database per workspace holds runs **and** experiments; JSONL becomes an export; freezes stay in git. Draft 2 follows an expert review (SQLite durability, research provenance, relay mechanics, why-auditor, prior art; §11).

**Draft 3 (2026-11-29):** the changes this spec needed in `docs/study-gates.md` are applied there (§9a is now a pointer); vocabulary follows `GLOSSARY.md` (experiment, arm, planned run, run); no design decision changed.

## 1. Summary

- A **workspace** is one directory on local disk, named by `PLAYTRACE_WORKSPACE`, holding one SQLite file `playtrace.db`, a `runs/` directory (one small dir per run: its lock and socket) and a `files/` directory for large binary things (snapshots, native recordings, media). Every game, run and experiment lives in one workspace.
- The **database** is the single source of truth for what happened: runs, their commands and inputs, and the experiment record.
- A **command** (one `act` line such as `step 30 right`) is committed in **one SQLite transaction**: its inputs, events, hashes, wall-clock stamp and the run's new position land together or not at all. Today they are four separate file appends.
- **JSONL is an export**, written on demand from the database: replay bundles, the viewer, MLflow, imitation datasets. The current run-dir shape stays as the export format.
- **Freezes stay in git**: plan text, manifest, pins and `freeze.json` (`docs/study-gates.md` §5). A finished experiment is **sealed**: the database refuses further edits to it, and the sha256 of its **canonical export** goes into git. Reports and gates cite that sha.
- The bash runner (`scripts/stage_c/relay.sh`) never touches SQLite directly. It calls `scripts/stage_c/relay_lib.py`, which uses Python's stdlib `sqlite3`.
- The experiment gates read the experiment record through one function, `rows(studydir)` in `study.py`, which is `snapshot(studydir)[0]` (§5.1). When the ledger moves from `ledger.jsonl` to the database, only `study.py`'s reader changes (`rows`, plus `snapshot` for the sha).

## 2. Terms

Shared vocabulary (experiment, arm, planned run, run, episode, step, turn, input, tick, chain, notebook) is in `GLOSSARY.md`. In code names, `study` means an experiment: `study.py`, `studydir`, the `studies` table, `relay.sh --study`. Spec-local terms:

- **Run ID:** an opaque 32-character hex string, random, never derived from arm, seed or experiment, so the ID can't tell the player which arm it is in. A human label (`reflect-k03`) is a separate column. A run starts from a game seed and level, a snapshot, or a fork checkpoint.
- **Command:** one state-changing call such as `step 30 right`, `tap`, `wait`, `wait-until` or `quit` (§4). A command is not the same as a glossary **step**: `wait` and `quit` are commands too.
- **Sequence:** a run's command counter. The first committed command is sequence 1. The run's **head** is its last committed sequence.
- **Command ID:** the name of one state-changing command, unique within a run. Sending the same command ID again means "the same request, retried".
- **Expected prior sequence:** the head the caller believes the run is at. A command is refused if the run's head differs.
- **Receipt:** the saved outcome of a committed command: sequence, ticks before and after, status, and the text the player saw.
- **Daemon:** the long-lived `playtrace daemon` process that holds a run's engine in memory between commands (it exists today, `src/daemon.rs`).
- **Projection:** a temporary run directory in today's JSONL shape, written from the database so existing code can read it. Throwaway; never the truth.
- **Attempt:** the ledger row of one run of a planned run, stored in the `attempts` table and linked to the run it produced. A retried chain gives a planned run a second attempt (`chain_try = 2`). A run can exist with no attempt (a killed run, §5).
- **Planned run:** computed from the frozen manifest by `study.build`, not stored (§5, decision (h)). Today one row of `plan.jsonl`.
- **Ledger row:** the full record of one attempt: status, costs, shas, counts. Today one line of `ledger.jsonl`; in the database, one row of `attempts`.
- **Seal:** a row saying "this experiment is finished and its record has this sha". After a seal, the database refuses inserts, updates and deletes of that experiment's rows.
- **Canonical export:** the experiment's records written as JSONL with sorted keys and rows in a fixed order, so the same records always give the same bytes and the same sha256.
- **Freeze:** the git commit that adds `freeze.json` for an experiment, fixing its plan, manifest and pins before it runs (`docs/study-gates.md` §5).

## 3. Identity and replay

Unchanged in substance from Codex's note.

| Record | Identity and required relationships |
| --- | --- |
| **Workspace** | Stable workspace ID. Contains games, runs and experiments. One local database. |
| **Game** | Stable game ID and display name. A directory path is a local locator. |
| **Game build** | Game ID, engine and asset fingerprint, adapter build and protocol version, compatibility settings. References to what is needed to rebuild it. |
| **Run** | Run ID, label, build ID, start specification, clock mode, optional parent run and checkpoint. The start specification names a seed and level, a snapshot, or a native recording and its start. Clock mode separates harness-requested steps from real-time capture. |
| **Checkpoint** | Run ID and simulation position. Points at a verified replay prefix or a restorable snapshot, with its state hash when known. |
| **Artifact** | Content hash, format, location under `files/`, provenance, creator, data-policy decision. Snapshots, native recordings, media, large transcripts, datasets and weights are artifacts, not rows. A run's sidecar files (config copy, lexicon, `autoplay/config.json`, autoplay notes snapshots) are artifacts linked from a `run_files(run_id, name, sha256)` table. |

A **fork** creates a child run that starts at a checkpoint of its parent. It copies the parent's command rows up to the checkpoint into the child (one transaction, no replay) and links the parent's sidecar artifacts. If the checkpoint tick falls inside a parent command (today's `fork --at` splits a straddling input; steps are split-invariant), the child's first command is a synthetic one, command ID `fork:<parent run id>:<tick>`, holding the split input steps and the events and hashes up to that tick. The whole child run is verified by the end-of-run replay (§7, stage 2), not at fork time.

The adapter declares separately whether it can play back a recording, verify state against reference evidence, and resume interactive control. Each imported run records its validation results and tested ranges. A native recording can support review with playback alone. A fork needs a verified way to restore state and accept new input. Record the clock and timing guarantees the adapter gives, including event resolution in captured runs.

| Replay source | What Playtrace keeps | What the adapter does |
| --- | --- | --- |
| Deterministic stepping | Start parameters, applied inputs, events, state hashes. | Restore the start and run the recorded inputs. |
| Stepping with external inputs | The same, plus versioned adapter inputs ordered by simulation position. | Capture and reapply values the simulation consumes (for example an audio-completion event). Player-visible cues are recorded as observations or events with their own provenance. |
| Native recording | The original recording, compatible build and options, validation results, any timeline the adapter can extract. | Load the native format and replay its own state and events. Record where extracted or reconstructed data came from. |

## 4. Commands: one transaction each

Tables (from Codex's `src/workspace.sql`): `runs` (with `head_sequence`, `tick`, `closed`, `label`), `commands` keyed by `(run_id, sequence)` with unique `(run_id, command_id)`, `input_steps` keyed by `(run_id, command_sequence, ordinal)`. Events, hashes and wall stamps are JSON columns on the command row: every reader today (export, replay verifier, viewer) reads whole commands, never one event (decision (i)). Codex's `expected_sequence` column is dropped: it always equals `sequence - 1`.

Only commands that change the run get a sequence: `step`, `tap`, `wait`, `wait-until`, `quit`. Read-only commands (`look`, `hash`, `layout`, `help`) bypass the command table and always run.

### 4.1 Who writes

The **daemon owns the run**. It takes the run's lock (§4.3) for its whole life, holds the engine and the database connection, and does the commit. `act` (CLI, MCP connector, the relay's bash stub) is a client: it sends `command_id` and `expected_seq` with the command over the daemon socket (new fields on the daemon's `Request::Act`) and prints the receipt. The socket path is `<workspace>/runs/<run id>/daemon.sock`, so two workspaces never collide.

If no daemon is running, `act` starts one (which rebuilds the engine from the database once) and retries. For database runs `act` never falls back to replaying the run per command; a `--oneshot` replay path exists only for tests.

### 4.2 The write path

1. Look up `(run_id, command_id)`. Found with the same request fingerprint: return the saved receipt, do nothing else. Found with a different fingerprint: refuse.
2. If the run's head is not the expected prior sequence: refuse as stale. If the run is closed: refuse. Refusals are not saved; a retry is re-checked.
3. Step the engine. Model calls and engine stepping happen **outside** any transaction.
4. In one `BEGIN IMMEDIATE` transaction: insert the command, its input steps, events, hashes and wall stamp; move the head and tick with `UPDATE runs ... WHERE head_sequence = expected` (exactly one row). Commit.
5. Only then reply.

**Recovery.** On any commit error, a zero-row `UPDATE`, or a unique-key violation on `command_id`, the outcome is unknown, so the daemon discards its engine and connection, reopens, and looks the command up by `(run_id, command_id)`. Found: return that receipt (a retry won the race, or the commit did land). Not found: rebuild the engine from the committed prefix, then report the error. If the rebuild fails the daemon exits; the next `act` starts a fresh one.

### 4.3 One lock per run

Main has the per-run lock: `run.lock`, an advisory `flock` with a 60 s wait and then `run_busy` (`src/run.rs` `lock`). Codex's slice added a second one, `locks/<run id>`. The design keeps one: main's `lock`, at `<workspace>/runs/<run id>/run.lock`, taken through a new `lock_run(path)` that always locks. (Today's `lock_if_run` silently skips the lock when the dir has no `trace.jsonl`, which a database run never has.)

The lock and the database guard do different jobs. The guard (`UPDATE ... WHERE head_sequence = expected` and the unique `command_id`) guarantees two writers can never both commit; it is the correctness backstop. The lock exists because engine stepping happens outside the transaction: it keeps one live engine per run, so a second process never steps a copy whose work would then be thrown away. Today the lock is held by the `act` client, which the MCP timeout kills while the daemon is still stepping, so it doesn't protect the engine. Held by the daemon, it does. A `flock` is dropped by the kernel when its process dies, so a crashed daemon never leaves a stale lock.

`fork` reads its parent in one read transaction and needs no lock on the parent. `note` (stage 4) takes the notebook's lock, not a run's.

### 4.4 Lost replies and retries

The **command ID is derived, never chosen by the model**: `sha256(run_id, expected_seq, normalized command text)`, computed by the client (connector or `act`). The client gets `expected_seq` from its last receipt, or from the database on its first call. Then:

- any resend of the same call (the connector after a timeout, the MCP client after its own timeout, a model re-running the same Bash line) has the same expected sequence and text, so the same ID: it returns the saved receipt or runs once;
- this needs the client to remember its last acknowledged head **between calls**, not re-read it from the database: after a committed-but-lost reply the database head has already moved, and a client that re-read it would mint a new ID and apply the move twice. The connector keeps it in memory; the relay's bash stub, a fresh process per call, keeps it in `<workspace>/runs/<run id>/head.<agent session>`, written only after a receipt arrives. A client reads the database head only when it has no remembered head (start of the run). A restarted connector has lost its memory and starts from the database, so a reply lost in the instant before a restart can still double-apply; that is accepted;
- a deliberate second identical move comes after the head advanced, so it has a new expected sequence and a new ID.

Today the connector answers a timeout with `result_lost` and the player is told never to resend. With derived IDs the connector itself resends once on a timeout or transport error and the model sees one answer.

Changing what the model is told (the `result_lost` text, the retry rule in the server instructions, `PROTOCOL.md`) changes the player's prompt. It goes in its own reviewed commit, and stays out of any pre-registered build unless that experiment's prereg announces it (§9). So the schema can ship at once, while the connector's new retry behaviour is turned on only at a new experiment's freeze.

### 4.5 Connection settings

Every connection, Rust or Python, goes through one helper per language that sets and checks:

- `journal_mode=WAL`, set once when the database is created (outside any transaction), and asserted at every open. WAL lets readers run while the writer commits, and lets Rust and Python processes share the file on one machine. Codex's `open()` does not set it today (§9).
- `synchronous=FULL` with `fullfsync=ON`. On macOS a plain `fsync` does not flush the drive's cache; `fullfsync` (default off, macOS only) syncs with `F_FULLFSYNC`, and when set it covers checkpoints too (sqlite.org/pragma.html). With these, a reply means the command is on disk, which is what makes "retry returns the saved receipt" true after a power cut. The cost is milliseconds per command against model calls that take seconds (decision (j)).
- `busy_timeout=10000`: wait up to 10 s for another writer.
- `foreign_keys=ON` (SQLite's default is off).
- Python: `sqlite3.connect(path, isolation_level=None)` (no implicit transactions) and an explicit `BEGIN IMMEDIATE` for every transaction that may write. Python's default mode starts a deferred transaction that can fail with `SQLITE_BUSY` when it upgrades to a write, and the busy timeout does not retry that. Rust uses `TransactionBehavior::Immediate`, as Codex's code does.
- **One schema file**, `schema/workspace.sql`, applied by whichever opener finds no database (in stage 1 that is `relay_lib.py init`, Python; from stage 2 also the Rust open). It sets WAL and the schema version in the same step.
- **Schema version** in `PRAGMA user_version`. Every opener refuses a version it doesn't know, and nothing migrates a database on open. A schema change is an explicit `playtrace workspace migrate`, run when no experiment is running. This matters because an experiment's pinned binary, `relay_lib.py` and a newer checkout's binary may all open the same file. `studies` records the schema version each experiment ran under.
- **SQLite version**: refuse to write with a library older than 3.51.3 (or the backports 3.44.6, 3.50.7). Earlier versions have a rare WAL corruption bug when two connections write or checkpoint at the same instant, and serialising writers doesn't fully avoid it because an automatic checkpoint can overlap (sqlite.org/wal.html §11). Rust uses `rusqlite` with the `bundled` feature, so its version is pinned by `Cargo.lock` (Codex's lock has `libsqlite3-sys` 0.40.0, which bundles 3.54.1). Python uses its own library: check `sqlite3.sqlite_version_info`; the error names the fix (install a Python built with a newer SQLite). The relay's `python3` is 3.15.0 with SQLite 3.54.1 (checked 2026-11-28).
- **Checkpoints**: keep read transactions short, never held across user input. A long reader stops the WAL from being reset, so it grows. The daemon runs `PRAGMA wal_checkpoint(TRUNCATE)` when it goes idle and at exit; `finish` does the same at experiment end.

### 4.6 Real-time capture

For real-time capture the engine owns the clock. Record the simulation position where an input took effect, separately from the requested input and wall-clock time. A capture batch can hold applied inputs and events with no command ID. Imports may commit in batches, with an explicit last verified position for interrupted recordings.

## 5. Experiments in the database

An experiment's **source of truth is split by what it is**. What was planned (manifest, arm configs, plan, pins) is in git, frozen. What happened (attempts) is in the database. The plan is never copied into the database (decision (h)).

| Table | Key | What it holds |
| --- | --- | --- |
| `studies` | experiment ID: `<game id>/<study name>` (`sdlpop/sdlpop-memory-2`) | manifest sha256, plan sha256, freeze sha, git commit and schema version at start. Nothing that changes while the experiment runs. |
| `attempts` | `attempt_no INTEGER PRIMARY KEY AUTOINCREMENT`, assigned by SQLite at insert; `UNIQUE (study, idx)` | one ledger row, as JSON in `row_json`. Typed columns are **generated** from it, so there is one copy of each fact. |
| `seals` | experiment | `records_sha256`, sealed at. One row per finished experiment. |

`attempts` columns:

- `row_json TEXT NOT NULL CHECK (json_valid(row_json))`, written by Python with `json.dumps(..., allow_nan=False)`.
- Generated (`GENERATED ALWAYS AS (json_extract(row_json, '$.x')) STORED`) and indexed: `idx`, `arm`, `role`, `chain`, `seq`, `chain_try`, `k`, `side`, `replaces`, `run_ref`, `status`, and the four costs `cost`, `reflect_cost`, `recognition_cost`, `writer_cost`.
- `CHECK (json_type(row_json, '$.<cost>') IN ('integer', 'real', 'null'))` for each of the four costs. The check has to read the JSON type: a plain `REAL` column with a `typeof` check would quietly turn the string `'3.2'` into the number 3.2 and pass it, which is exactly the pilot's `writer_cost` bug (pilot prereg §12.1, quoted in `docs/study-gates.md` §1).
- `run_ref`: `dir:<path>` in stage 1, `id:<run id>` from stage 2 (§7).
- `trace_sha256` and `wall_sha256` (stage 1: shas of the run dir's `trace.jsonl` and `wall.jsonl` at the end of the run; stage 2: one sha of the run's committed command rows). The analysis reads the run, not only the row, so the row must pin what the analysis reads.
- Attempt rows hold costs, statuses, counts, names, paths and shas only, never model-visible text. Checked on a real `sdlpop-memory-1` row (2026-11-28): its longest string is a run path of 84 characters, and the reflection appears only as a count (`reflect_notes`). `verify`'s dict of expected types per field (`docs/study-gates.md` §8) enforces it.

Triggers: `BEFORE INSERT/UPDATE/DELETE ON attempts` and `ON studies` raise an error if the experiment has a `seals` row. This stops accidents and stale relays, not someone who drops the trigger; tampering after the seal is caught only by comparing with the sha in git (decision (d)).

Rules:

- **One row at the end of each run**, in one transaction, as today: a killed run writes no row, so `verify` reports it as incomplete (`docs/study-gates.md` §8). Its run, if any, has no attempt and is ignored (garbage-collectable).
- **If the insert fails** (a type check, a duplicate `idx`, a locked database), `relay_lib.py row` appends the row to `<studydir>/rejected.jsonl`, fsyncs and exits non-zero; the relay stops. `total` adds the costs in `rejected.jsonl`, so spend is never undercounted, and `verify` fails while that file has lines.
- **`nextidx` runs inside the insert transaction**, so two processes can't take the same idx. The `UNIQUE (study, idx)` key backs this up. One relay runs an experiment at a time.
- **Resume reads the database.** "A planned run already in the ledger is skipped" becomes a query on `attempts`. An edited manifest is refused by comparing with `studies.manifest_sha256`.
- **Plan checks.** `verify` rebuilds the plan with `study.build` and compares its sha with `freeze.json`'s `plan_sha256`, then compares each attempt with its plan row, as `docs/study-gates.md` §8 specifies. A departure re-freeze changes `freeze.json` in git; nothing in the database goes stale.

### 5.1 `rows(studydir)` and the sealed record

`study.py` has one reader, `snapshot(studydir) -> (rows, records_sha256)`. In one read transaction it reads the experiment's attempts and computes the canonical export's sha from those same rows (§6.2). `rows(studydir)` is `snapshot(studydir)[0]`, the function the gates already call (`docs/study-gates.md` §3, "One reader of the experiment record"). `verify`, `analyse()` and `export` all call `snapshot`, so the rows a report analysed and the sha in its header come from the same read.

`snapshot`:

1. opens `$PLAYTRACE_WORKSPACE/playtrace.db` read-only (`mode=ro`; the workspace directory must be writable so SQLite can create the `-shm` file). No walking up directories, no fallback to `ledger.jsonl`. The experiment ID is the game ID and the experiment dir's name; the dir itself stays where `study.py` puts it today (`<runs_dir>/studies/<name>`);
2. refuses if there is no `studies` row, or if the experiment has legacy rows (below);
3. returns `[json.loads(row_json) ... ORDER BY attempt_no]`: completion order, the same list of dicts the gates get from `ledger.jsonl` today.

A legacy experiment (one that ran on `ledger.jsonl`) is read only by `rows(studydir, legacy=True)`, which reads the file, for `verify --legacy` (`docs/study-gates.md` §9). Its sha is called `ledger_sha256`, never `records_sha256`, so a report can't cite the wrong kind.

**Sealing.** G3's `finish` (`docs/study-gates.md` §8) runs `verify`. When verify passes and reports **complete** or **stopped at the cost cap**, `finish` computes `snapshot`, writes the `seals` row with that sha and writes `status.json` (a copy for people; the seal row is the record). An **incomplete** experiment is not sealed, so it can resume. To resume a sealed experiment (a raised cap) or apply a departure after the seal, `study.py unseal STUDYDIR --reason "<line>"` deletes the seal and appends the reason to `status.json`; the next `finish` seals again with a new sha, and a report must cite the latest. G4 refuses to analyse an unsealed experiment, except a legacy one. The report committed to git cites the sha. Later, `verify` and G4 recompute the sha from the database and fail if it differs from the seal, so an edit made after sealing is caught. An edit made before the sha reaches git is not detectable; that limit is stated in decision (d).

### 5.2 The bash runner

`relay.sh` keeps calling `$LIB <subcommand>` (`relay_lib.py`). Every subcommand that touches the ledger takes `--study STUDYDIR` in place of the ledger path:

| `relay_lib.py` call | Today | With the database |
| --- | --- | --- |
| `row KEY=VAL...` | builds the row and prints it; relay appends it with `echo "$line" >> "$LEDGER"` | builds the row, inserts it in one transaction (§5 rules), and still prints the same JSON, which the relay parses for `status` and costs |
| `total` | sums `cost`, `reflect_cost`, `recognition_cost`, `writer_cost`; fails closed when a flagged cost is missing | the same sum over the generated columns plus `rejected.jsonl`; still fails closed |
| `hastry`, `nextidx`, `state`, `slot`, `chainended` | scan `ledger.jsonl` | the same questions as queries on the generated columns |
| `endtick RUN` | sums `inputs.jsonl` frames | reads the run's `tick` (stage 2) |

`relay.sh` stops `touch`ing and appending to `ledger.jsonl`. Every other script that reads `ledger.jsonl` (`study.py`'s manifest check, `study_analyze.py`, `note_judge.py`, `test_guard.py`, `block_a.py`, `probe_analyze.py`) goes through `rows()` in stage 1, or is deleted if it only serves a finished experiment.

### 5.3 The experiment dir

`<runs_dir>/studies/<name>/` (where it is today) holds files only: `bin/` (the pinned binary and wrappers), `play/` (the player's neutral links), `status.json`, `rejected.jsonl` when present, and exports. Notebooks stay here until stage 4. Nothing in it is part of the record except what `snapshot` reads from the database.

## 6. Exports and freezes

### 6.1 JSONL exports

The database is the record; files are made from it on demand:

- **Run export** (`playtrace workspace export RUN OUT`): today's run-dir shape (`header`, `inputs.jsonl`, `trace.jsonl`, `hashes.jsonl`, `wall.jsonl`). Export replays the run and refuses to publish if the replay differs (Codex's export already does). `bundle`, the viewer and imitation export read this. A projection is the same thing written to a temporary dir.
- **Experiment export** (§6.2): the canonical export of a sealed experiment.
- **MLflow** (when needed, `docs/study-gates.md` §10): reads only a sealed experiment, from the canonical export, and applies each model's data-policy `store` permission before sending anything. Never point MLflow at `playtrace.db`.

Exports go outside the repo. `export` refuses a target inside a git work tree.

### 6.2 Canonical export

`study.py export STUDYDIR` writes `<studydir>/records.jsonl` for a sealed experiment:

- line 1: `{"table": "studies", "row": {...}}` (the experiment's fixed fields: ID, manifest, plan and freeze shas, git commit, schema version);
- then one `{"table": "attempts", "row": <row_json parsed>}` per attempt, `ORDER BY attempt_no`;
- each line is `json.dumps(obj, sort_keys=True, separators=(",", ":"), ensure_ascii=False, allow_nan=False)` plus `"\n"`, written with `encoding="utf-8", newline="\n"`. No Unicode normalisation: the sha covers the bytes as stored;
- `records_sha256` = sha256 of those bytes. `snapshot` computes the same bytes in memory.

Only this Python function writes or hashes the export. Floats use Python's `repr`, which is deterministic. A second implementation, or a later switch to RFC 8785 (JSON Canonicalization Scheme), would format some floats differently (`1e-07` against `1e-7`) and change every sha, so there is no second implementation. One test pins the bytes for a fixture with `1e-07`, `3.0`, `-0.0`, a non-BMP character, and a NaN that must be refused.

The export can contain whatever the attempt rows hold, which is no model text (§5), but it still stays outside the repo; only its sha goes into git.

### 6.3 Freezes stay in git

`freeze.json`, the prereg, the manifest, arm configs and every pinned file live in the repo. The freeze is a git commit. Each attempt row records the `freeze_sha` it ran under; `verify` compares it with `freeze.json` and its departures and fails on a mismatch (`docs/study-gates.md` §8). The database never holds the freeze.

### 6.4 Backups

Never copy a live `playtrace.db` with `cp` or a sync tool. Use Python's `sqlite3.Connection.backup()` or `VACUUM INTO`, after a `wal_checkpoint(TRUNCATE)`, and back up `files/` with it, since rows reference artifacts by hash. Time Machine works from APFS snapshots, which should be crash-consistent (not verified here).

## 7. Which commands move, in what order

Each stage ships on its own. Commands not yet moved keep working on run dirs. After stage 2, every command that reads a run and is not yet moved reads a projection.

| Stage | Commands | What moves | Honest scope |
| --- | --- | --- | --- |
| 1 | `relay_lib.py`, `study.py` (`snapshot`, `rows`, `verify`, `export`, resume), the other ledger readers | `studies`, `attempts`, `seals` | Experiment record only. Attempts point at run dirs (`run_ref = dir:...`) and pin their traces by sha. Fixes torn ledger lines and string costs; adds the seal. Python only, no Rust change. Lands after the gates' rollout steps 1-2 (`verify --legacy`, then G3 and G4; `docs/study-gates.md` §9), since the seal is written by G3's `finish`. |
| 2 | `new`, `session`, `fork`, `daemon`, `act` (CLI, relay stub); the relay's end-of-run `replay`, `recap`, `leak-check`, `agent-ingest` and its `setting`/`endtick`/`acts` reads | `runs`, `commands`, `input_steps`, `run_files`; one lock owned by the daemon; no per-command replay; derived command IDs | The crash-safety fix. `new`/`session`/`fork` create the runs `act` steps, so they move together. At the end of a run the relay writes a projection (`workspace project RUN DIR`) and runs the unmoved readers on it. `run_ref` becomes `id:...`. The relay's bash stub gets derived command IDs too, so a model re-running the same Bash line is safe. |
| 3 | MCP connector | the connector resends once on timeout | The model-visible wording change is a separate commit, enabled only at a new experiment's freeze (§4.4). |
| 4 | `note`, `notes` | `notebook_entries(name, seq, ...)`; a snapshot becomes `(name, upto_seq)` with a sha | Ends the relay's `pre`/`post`/`try1` file copies: attempts get `nb_pre_seq`, `nb_post_seq`. Autoplay's content-addressed read keeps returning the same bytes (the sha of the first n entries). |
| 5 | `play`, `autoplay` | runs they create and step, their segments and notes snapshots | Same write path as stage 2. Their decision and goal records wait for §8. |
| 6 | feedback | human feedback rows | Feedback text stays under the data-policy rules (`private/` today). |
| 7 | `check`, `judge`, `bundle`, `replay`, `project`, `review-report`, `export-imitation`, `export-perfetto`, `cache`, `lint`, `prompt`, `schema`, `mcp` (server), the viewer | read only | They read projections from stage 2 on; each reads the database directly only when a projection is too slow. |

**Replay cost per chain.** Stage 2 removes replay per command, not per run. A relay run still replays its prefix twice (daemon start, end-of-run `replay`), so a K-run chain costs O(K²) in total, as today. Accepted until adapters restore snapshots at checkpoints.

### 7.1 Old run dirs and ledgers

Old runs are **kept**, never deleted (owner, 2026-11-28; decision (n)). Each old run dir is either:

- **imported**, when an experiment forks from it or the note judge (`note_judge.py`) or an analysis needs it from the database: `playtrace workspace import DIR` replays the run dir with the existing verifier and inserts it only if the replay matches its hashes. A run that doesn't replay is refused and stays a legacy dir; it is never half-imported. The dir itself is left in place; or
- left as a **legacy run dir**: read-only from then on. Nothing writes to it again; the readers that read run dirs today keep reading it. A stage-2 `fork` from a legacy run dir imports the parent first.

An old ledger stays a file, read by `rows(legacy=True)`; it is never mixed into `attempts`.

`sdlpop-memory-1` (running now from the main checkout) finishes on JSONL. Its analysis uses `verify --legacy`, as the gates spec says.

## 8. Research and review records

Deferred: no current reader (decision (k)). When an experiment needs them, these records from Codex's note get tables:

- **Observation:** run and position, source and view version, a digest or permitted content reference: what the player actually received.
- **Goal and decision:** goal, observation, actor role, requested and actual model or policy revision, chosen action, the command that executed it.
- **Executor update:** previous and new version, training signal or dataset, validation outcome, first position where the new version acted; notebook snapshot IDs kept separately.
- **Review and evaluation:** rubric version, reviewer or judge revision, evidence artifact IDs, scope, result.

Every sensitive artifact carries a data-policy decision tied to its producer and the policy version (`docs/run-settings-and-memory-0.md` §1.8), applied to exports and telemetry too. Track whether values came from a live recording, a verified replay or a reconstruction.

## 9. Before Codex's code merges

Codex's slice (`src/workspace.rs`, `src/workspace.sql`, `tests/workspace.rs`, changes in `src/main.rs`, `src/run.rs`, `src/mcp.rs`, `src/player.rs`) is split, rebased onto main and checked against this spec. Must-fix:

1. **Crash tests inside the commit window.** Codex's crash test kills the process after the engine stepped and before the transaction starts, so it never tests the window this design is for. Add three deterministic tests (rusqlite 0.43's `hooks` feature gives `commit_hook` and `wal_hook`): (a) abort from a `commit_hook` that forces rollback, then check nothing of the command is visible and the next command rebuilds the engine; (b) abort from a `wal_hook`, which runs after the commit is in the WAL and before the reply, then resend the same command ID and check the receipt equals the original and the head didn't move; (c) a unique-key race (two clients, one command ID) where the loser returns the winner's receipt. Keep a random-kill loop over many commands as a smoke test that checks heads, input-step sums and export replay. It does not test power loss; say so in the test.
2. **No O(n) replay per command** (§4.1): the daemon owns the engine and commits; `act` never replays per command for database runs.
3. **One lock** (§4.3): drop `locks/<id>`, use main's `run.lock` through `lock_run`, held by the daemon.
4. **WAL and connection settings** (§4.5): Codex's `open()` doesn't set `journal_mode=WAL`, and its busy timeout is 5 s. Use the shared helper.
5. **The database is never in a synced folder.** Refuse to open `playtrace.db` when its `realpath` is under `~/Desktop`, `~/Documents` (both synced when iCloud's "Desktop & Documents" is on, which can't be detected, so always refused), `~/Library/Mobile Documents` (iCloud Drive), `~/Library/CloudStorage` (Dropbox, Google Drive, OneDrive), `~/Dropbox`, or on a non-local filesystem (`statfs` type `nfs`, `smbfs`, `webdav`, `macfuse`). Checked in the Rust open; `relay_lib.py` checks the same list. Verified against sqlite.org: copying a database mid-transaction, or without its `-wal` file, can corrupt it (howtocorrupt.html §1.2, §1.4; wal.html §4), and WAL needs every process on one host with shared memory (wal.html §1, §2.2). The docs don't name sync services; applying them to iCloud and Dropbox is our inference, since those tools copy files on their own schedule.
6. **The `result_lost` wording change is its own commit.** Codex changed the text the model sees on a timeout, and `PROTOCOL.md`. That changes the player's prompt: its own reviewed commit, out of any pre-registered build unless the prereg announces it.
7. **Review the ~12k lines of real run fixtures before they enter main.** The slice brings `tests/fixtures/api` (about 7.2k lines) and real-run research data (notes-probe notebooks and rows). Every commit counts as public. Check them against the gitleaks hook and the data policy (model output is stored or published only where its model's policy allows). Replace with small synthetic fixtures where possible.
8. **State the scope honestly per stage.** Codex's README and HANDOFF describe "the first local SQLite slice"; the merged docs say which commands use the database at each stage (§7) and that everything else still writes run dirs.

## 9a. Changes `docs/study-gates.md` needed (applied, draft 3)

Applied to `docs/study-gates.md` (draft 5) on 2026-11-29; the gates spec now holds the detail. One pointer per change:

- `rows` is `snapshot(studydir)[0]`; G4's report header cites `records_sha256` (legacy: `ledger_sha256`): gates §3, §8 (G4).
- G3's `finish` writes the seal; G4 refuses an unsealed experiment; `study.py unseal`: gates §8 (G3, G4), §9.
- `verify` fails while `rejected.jsonl` has lines, and `total` counts its costs: gates §8 (ledger check).
- The database's JSON-type checks back up `verify`'s type dict, which stays: gates §8 (ledger check).
- `rows(studydir, legacy=True)` is the only reader of `ledger.jsonl`; `verify --legacy` uses it: gates §3, §9.

## 10. Decisions and why

Each reason is labelled **about the design** (it would hold on a clean slate) or **protects existing things** (it exists only to keep current code or data working). The owner's rule: experiments cost a few dollars and can be wiped and re-run, and most work is exploratory, so a "protects existing things" reason decides nothing on its own. Old runs are kept as evidence (decision (n)), but as read-only legacy dirs or verified imports, so they don't constrain the new design either.

**(a) One SQLite transaction per command.**
- About the design: today a step does four separate appends, `inputs.jsonl`, `trace.jsonl`, `hashes.jsonl`, `wall.jsonl` (`Run::step_until`, `src/run.rs` ~398-440), with no point at which the step is committed. A reviewer reproduced three crash windows that leave a run refused forever: after inputs and before trace; after trace and before hashes; and a torn last line. A transaction has one commit point: the whole step is recorded or none of it is.
- About the design: the same holds for the ledger: one row per run, one transaction, type-checked costs.

**(b) Idempotent retries by command ID plus expected prior sequence, with the ID derived from (run, expected sequence, command).**
- About the design: this is the real answer to MCP's lost-reply problem. Today the only safe rule is "never resend", which leaves the player guessing whether its move happened. A resend now returns the saved receipt, and the expected sequence stops a stale move landing after someone else's. Deriving the ID covers resends the connector can't see (the MCP client's own retry, a re-run Bash line), and keeps the model from having to supply something the harness can work out.
- About the design (a cost): the connector's new behaviour changes the player's prompt, so it is enabled only at a new experiment's freeze (§4.4).

**(c) SQLite first, experiments included; not "patch the JSONL files first, phase SQLite in later".**
- About the design: patching JSONL (fsync, commit markers, repair on open) rebuilds part of a database by hand, in two languages, and still leaves four files that can disagree. SQLite does it once, is tested far more than anything we would write, and Rust and Python's stdlib both speak it.
- About the design: experiments need it as much as runs. The ledger is what the gates and analysis trust, and a mistyped ledger row already cost the pilot.
- Protects existing things (rejected as a deciding reason): the expert review of 2026-11-28 recommended phasing to limit migration risk. Experiments are cheap to re-run and mostly exploratory, and old runs stay as read-only legacy dirs that are imported only when needed and only if they replay (§7.1), so migration risk is not a design reason here.

**(d) Freezes stay in git; finished experiments are sealed in the database and their sha goes into git.**
- About the design: a database is mutable: any process with write access can change a row, and SQLite keeps no history. A freeze must not be able to change quietly; a git commit is content-addressed and reviewed. This mirrors MLflow, which records each run's git commit and freezes nothing itself.
- About the design: the seal row and its triggers stop accidental edits (a stale relay resuming a finished experiment). The sha in git catches deliberate edits after it was committed. An edit between the last run and the sha reaching git can't be detected; that window is as short as G3's `finish`.

**(e) One database per workspace, not one per run or per experiment.**
- About the design: runs are shared across experiments. An experiment forks from a checkpoint run that another experiment made (the SDLPoP memory experiment's transfer checkpoint L2-room4 is a fork of a pilot run), and from stage 2 attempts reference runs by ID. Foreign keys across those need one file. Wiping one experiment stays one statement (`DELETE ... WHERE study = ?` before its seal; delete the experiment dir).
- About the design: one machine writes. When several machines need to claim the same experiment jobs, revisit a shared server database (Codex's note); the IDs carry over.

**(f) The bash runner reaches the database only through `relay_lib.py`.**
- About the design: bash can't hold a transaction or check types. Keeping SQL in one Python file gives one place to test, and `relay.sh` keeps its subcommand interface.

**(g) The daemon owns the engine, the lock and the commit; `act` is a client.**
- About the design: replaying per command costs O(run length) per command, O(n²) per run. The daemon already keeps the engine alive. The lock has to be held by whoever holds the engine; held by the `act` client it is released when MCP kills the client mid-step.

**(h) The plan is not stored in the database (no `slots` or `arms` tables).**
- About the design: `study.build` recomputes the plan deterministically from the frozen manifest, and `freeze.json` pins its sha. A stored copy is a second source of truth that goes stale when a departure re-freeze legitimately changes the plan. Planned runs and arms remain terms in this model; their record is in git.

**(i) Events, hashes and wall stamps as JSON columns on the command row.**
- About the design: every current reader (export, replay verifier, viewer) reads whole commands. Split them into tables when a query needs one event.

**(j) `synchronous=FULL` with `fullfsync`, not `NORMAL`.**
- About the design: the receipt promise ("you got a reply, so it's recorded") only holds across a power cut if the commit reached the disk. In WAL mode `NORMAL` survives process crashes but can lose the last commits on power loss, after the reply went out. The cost, milliseconds per command, is small next to model calls of seconds.

**(k) Research tables deferred.**
- About the design: no current command or experiment reads them; a schema without a reader would be guessed.

**(l) A canonical text export for the sha, not the sha of a database file.**
- About the design: a `VACUUM INTO` copy's bytes depend on the SQLite version and page layout, so the same records could give different shas. A text dump depends only on the records, can be diffed and read by a reviewer, and is what MLflow would consume.

**(m) The run export keeps today's run-dir shape.**
- About the design: the replay verifier is the proven check that a run is reproducible. Keeping it independent of the database writer code means a writer bug shows up as a failed replay.
- Protects existing things (accepted because it is cheap, not deciding): the viewer, `bundle` and the other readers keep working unchanged until stage 7. If it ever costs real effort, the export format can change.

**(n) Old runs are kept, never dropped (owner, 2026-11-28 23:08 IST: "Keep the old runs we don't need to delete them, they were real").**
- About the design: they are real evidence, not test data. The note judge reads their traces, and a write-up that cites them has to stay checkable by replay. Keeping a run costs disk only; a deleted run can't be re-run into the same evidence, because the model calls behind it won't repeat.
- Protects existing things, by the owner's choice: this reason is about the data itself, not about code. It doesn't constrain the design because legacy dirs are read-only and enter the database only through the replay check (§7.1).

## 11. Review record

Draft 1 was reviewed on 2026-11-28 by five lenses: SQLite durability, research provenance, relay mechanics, why-auditor, prior art. The brief said experiments cost a few dollars and can be re-run, old runs can be dropped, work is mostly exploratory, and asked for the clean-slate design with every reason labelled. Changes in draft 2:

- The cost `CHECK` on a `REAL` column did not refuse a string cost (SQLite converts it first); costs are now checked on their JSON type, and typed columns are generated from `row_json`, so the ledger row is stored once.
- Nothing stopped an experiment's record changing after its sha was taken; added the seal, triggers, and `snapshot()` so rows and sha come from one read. The sha now also pins each run's trace.
- The daemon, not the `act` client, owns the lock and the commit; `lock_if_run` would have silently skipped the lock for database runs; the daemon has no `command_id` in its request today.
- Stage 2 would have broken the relay, which runs `replay`, `recap`, `leak-check` and `agent-ingest` on the run dir; they now run on a projection, and `new`/`session` moved into stage 2.
- Command IDs are derived, which also covers resends the connector can't see; read-only commands get no sequence.
- `slots` and `arms` tables dropped (the plan is in git); all four costs typed; `relay_lib` table completed; schema version and no auto-migration; Python transaction mode; WAL actually set; `fullfsync`; checkpoint, backup and read-only-open details; recovery treats any commit error as "unknown".
- Prior art: no existing tool (MLflow, DVC, sqlite-utils, Datasette, `sqlite3 .dump`, `sqldiff`, a JCS library, Litestream) replaces a hand-written part; MLflow stays a downstream reader.
- Advisor pass after draft 2: derived command IDs need the client's remembered head; seal timing and unseal; fork inside a command; the changes the gates spec needs (§9a); experiment dirs stay under `runs_dir`; version and hook facts checked locally.

## 12. Open questions

All five decided by the owner on 2026-11-28 (23:08 IST): 1, 2, 4 and 5 as recommended; 3 changed to keep the runs.

1. **Where does the workspace live?** Decided as recommended: `~/playtrace-workspace`, outside `~/Desktop` and `~/Documents`, set by `PLAYTRACE_WORKSPACE`. Experiment dirs stay under each game's `runs_dir`; the same synced-folder refusal applies to every `runs_dir`.
2. **Should stage 1 go before stage 2?** Decided as recommended: yes. Stage 1 is Python only, lands with the experiment gates, and fixes the failure that already cost money (the string cost). Stage 2 is the bigger crash-safety fix but needs the daemon rework; running it second costs one `run_ref` switch from `dir:` to `id:`, which the prefix makes explicit.
3. **What happens to `sdlpop-memory-1`'s runs and earlier ones?** Decided: keep them all (decision (n)). Import a run when an experiment forks from it or the note judge or an analysis needs it from the database; otherwise it stays a read-only legacy run dir (§7.1). The ledger stays a file with its legacy analysis.
4. **Do notebooks (stage 4) move before or after `play`/`autoplay` (stage 5)?** Decided as recommended: before. The relay copies notebooks by hand today and memory experiments depend on them.
5. **Should the run export eventually be replaced by readers that query the database?** Decided as recommended: not before stage 7, and only if a reader is too slow on a projection; the independent replay check (decision (m)) is worth keeping.
