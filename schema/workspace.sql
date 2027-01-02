-- Playtrace workspace database. One file, `playtrace.db`, per workspace.
-- Created only by Rust (`store::open`); Python opens an existing file.
-- Settings that live in each connection, not in this file, are set by every opener
-- (Rust and Python): synchronous=FULL, fullfsync=ON, checkpoint_fullfsync=ON,
-- busy_timeout=10000, foreign_keys=ON, recursive_triggers=ON.
-- recursive_triggers matters: it makes INSERT OR REPLACE fire the delete triggers below.
-- Versioned by PRAGMA user_version; nothing migrates on open.

------------------------------------------------------------------ run store
-- Written by: Rust run store.

CREATE TABLE games (
    id   TEXT PRIMARY KEY,
    name TEXT NOT NULL
) STRICT;

-- Written by: Rust run store.
CREATE TABLE game_builds (
    id               TEXT PRIMARY KEY,
    game_id          TEXT NOT NULL REFERENCES games(id),
    fingerprint_json TEXT NOT NULL CHECK (json_valid(fingerprint_json))
) STRICT;

-- Written by: Rust run store.
CREATE TABLE runs (
    id            TEXT PRIMARY KEY CHECK (length(id) = 32),   -- 32 hex, random
    build_id      TEXT NOT NULL REFERENCES game_builds(id),
    label         TEXT,
    header_json   TEXT NOT NULL CHECK (json_valid(header_json)),
    clock         TEXT NOT NULL CHECK (clock IN ('stepped', 'realtime')),
    transport     TEXT NOT NULL CHECK (transport IN ('mcp', 'cli', 'tool_loop', 'none')),
    parent_run    TEXT REFERENCES runs(id),
    parent_tick   INTEGER,
    fork_seq      INTEGER NOT NULL DEFAULT 0 CHECK (fork_seq >= 0),  -- steps inherited from the parent
    step_budget   INTEGER CHECK (step_budget IS NULL OR step_budget > 0),  -- NULL = none
    turn_cap      INTEGER CHECK (turn_cap IS NULL OR turn_cap > 0),        -- never shown to the player
    note_limit    INTEGER NOT NULL DEFAULT 500 CHECK (note_limit > 0 AND note_limit <= 4000),     -- Unicode scalar values
    budget_shown  TEXT NOT NULL DEFAULT 'hidden' CHECK (budget_shown IN ('hidden', 'start', 'every_step')),
    claims_told   INTEGER NOT NULL DEFAULT 0 CHECK (claims_told IN (0, 1)),
    step_grain    TEXT NOT NULL CHECK (step_grain IN ('call', 'input')),  -- 'input' = imported legacy run
    head_seq      INTEGER NOT NULL DEFAULT 0 CHECK (head_seq >= 0),
    tick          INTEGER NOT NULL DEFAULT 0 CHECK (tick >= 0),
    closed        INTEGER NOT NULL DEFAULT 0 CHECK (closed IN (0, 1)),
    end_reason    TEXT CHECK (end_reason IN
                      ('step_budget', 'quit', 'closed_by_harness', 'adapter_failed', 'turn_cap')),
    -- When the store inserted this row (RFC 3339 UTC, milliseconds). Set by the schema's default, never by a caller:
    -- `workspace check` uses it to tell a run being created right now from an orphan (a fork copies its parent's header,
    -- so the header's `created` cannot).
    created_at    TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    CHECK ((closed = 1) = (end_reason IS NOT NULL))   -- a closed run has a reason, an open run has none
) STRICT;

-- Written by: Rust run store. seq is 1..head_seq with no gaps (checked by the commit path).
CREATE TABLE steps (
    run_id      TEXT NOT NULL REFERENCES runs(id),
    seq         INTEGER NOT NULL CHECK (seq >= 1),
    action      TEXT NOT NULL,                  -- normalised text as requested
    tick_before INTEGER NOT NULL CHECK (tick_before >= 0),
    tick_after  INTEGER NOT NULL,
    wall_start  TEXT,                           -- RFC 3339, millisecond precision (as wall.jsonl records it)
    wall_end    TEXT,
    dropped_inputs INTEGER NOT NULL DEFAULT 0 CHECK (dropped_inputs >= 0),  -- inputs not run because a death cut the step short
    invocation_json TEXT CHECK (invocation_json IS NULL OR json_valid(invocation_json)),  -- the `command` / `agent_session` wall.jsonl lines carry
    PRIMARY KEY (run_id, seq),
    CHECK (tick_after >= tick_before)
) STRICT;

-- Written by: Rust run store. Inputs tile [0, runs.tick) (checked by the commit path).
CREATE TABLE inputs (
    run_id       TEXT NOT NULL REFERENCES runs(id),
    start_tick   INTEGER NOT NULL CHECK (start_tick >= 0),
    ticks        INTEGER NOT NULL CHECK (ticks > 0),
    buttons_json TEXT NOT NULL CHECK (json_valid(buttons_json)),
    step_seq     INTEGER,                       -- NULL when no step caused it
    PRIMARY KEY (run_id, start_tick),
    FOREIGN KEY (run_id, step_seq) REFERENCES steps(run_id, seq)
) STRICT;

-- Written by: Rust run store. The writer assigns ordinal within a tick. Holds game events and the core rows
-- `act`, `decision`, `goal` (and `check_failed`); never `run_end`: a closed run's export derives it from runs.
CREATE TABLE events (
    run_id        TEXT NOT NULL REFERENCES runs(id),
    tick          INTEGER NOT NULL CHECK (tick >= 0),
    ordinal       INTEGER NOT NULL CHECK (ordinal >= 0),
    kind          TEXT NOT NULL,
    standard_kind TEXT,
    span          TEXT,                         -- the adapter's span id, e.g. 'phase:market'
    data_json     TEXT NOT NULL CHECK (json_valid(data_json)),
    sources_json  TEXT CHECK (sources_json IS NULL OR json_valid(sources_json)),  -- the adapter's per-field provenance; NULL when it reported none
    PRIMARY KEY (run_id, tick, ordinal)
) STRICT;

-- Written by: Rust run store. A second hash at a tick must equal the first (checked by the commit path).
CREATE TABLE hashes (
    run_id TEXT NOT NULL REFERENCES runs(id),
    tick   INTEGER NOT NULL CHECK (tick >= 0),
    hash   TEXT NOT NULL,
    PRIMARY KEY (run_id, tick)
) STRICT;

-- Written by: Rust run store. The text the player received; step_seq is NULL for a `look`.
CREATE TABLE observations (
    run_id      TEXT NOT NULL REFERENCES runs(id),
    n           INTEGER NOT NULL CHECK (n >= 1),
    step_seq    INTEGER,
    tick        INTEGER NOT NULL CHECK (tick >= 0),
    text        TEXT NOT NULL,
    sha256      TEXT NOT NULL,
    view_format TEXT,
    PRIMARY KEY (run_id, n),
    FOREIGN KEY (run_id, step_seq) REFERENCES steps(run_id, seq)
) STRICT;

------------------------------------------------------------ experiment layer
-- Written by: Python experiment layer only (Rust creates the tables, never writes them).

CREATE TABLE experiments (
    id              TEXT PRIMARY KEY,           -- '<game dir name>/<manifest name>': the basename of the manifest's game directory, which is NOT games.id of the run store
    manifest_sha256 TEXT NOT NULL,
    plan_sha256     TEXT NOT NULL,
    freeze_sha      TEXT,
    git_commit      TEXT NOT NULL,
    schema_version  INTEGER NOT NULL
) STRICT;

-- Written by: Python experiment layer. One ledger row per run, stored once as JSON;
-- typed columns are generated from it. A JSON type check backs each generated column:
-- a plain typed column would turn the string "3" into 3 and pass.
-- json_type is NULL when the field is absent, so coalesce(...) names that case.
-- Required fields refuse absent and null; optional fields allow both and refuse a wrong type.
CREATE TABLE experiment_runs (
    row_no     INTEGER PRIMARY KEY AUTOINCREMENT,   -- commit order
    experiment TEXT NOT NULL REFERENCES experiments(id),
    row_json   TEXT NOT NULL CHECK (json_valid(row_json)),
    idx        INTEGER GENERATED ALWAYS AS (json_extract(row_json, '$.idx')) STORED,
    arm        TEXT    GENERATED ALWAYS AS (json_extract(row_json, '$.arm')) STORED,
    role       TEXT    GENERATED ALWAYS AS (json_extract(row_json, '$.role')) STORED,
    chain      INTEGER GENERATED ALWAYS AS (json_extract(row_json, '$.chain')) STORED,
    seq        INTEGER GENERATED ALWAYS AS (json_extract(row_json, '$.seq')) STORED,
    chain_try  INTEGER GENERATED ALWAYS AS (json_extract(row_json, '$.chain_try')) STORED,
    replaces   INTEGER GENERATED ALWAYS AS (json_extract(row_json, '$.replaces')) STORED,
    run_id     TEXT    GENERATED ALWAYS AS (json_extract(row_json, '$.run_id')) STORED,
    status     TEXT    GENERATED ALWAYS AS (json_extract(row_json, '$.status')) STORED,
    steps      INTEGER GENERATED ALWAYS AS (json_extract(row_json, '$.steps')) STORED,
    deaths     INTEGER GENERATED ALWAYS AS (json_extract(row_json, '$.deaths')) STORED,
    cost       REAL    GENERATED ALWAYS AS (json_extract(row_json, '$.cost')) STORED,
    note_cost  REAL    GENERATED ALWAYS AS (json_extract(row_json, '$.note_cost')) STORED,
    probe_cost REAL    GENERATED ALWAYS AS (json_extract(row_json, '$.probe_cost')) STORED,
    UNIQUE (experiment, idx),
    -- required
    CHECK (coalesce(json_type(row_json, '$.idx'), 'absent') = 'integer'),
    CHECK (coalesce(json_type(row_json, '$.arm'), 'absent') = 'text'),
    CHECK (coalesce(json_type(row_json, '$.role'), 'absent') = 'text'),
    CHECK (coalesce(json_type(row_json, '$.status'), 'absent') = 'text'),
    -- optional (absent or null allowed; reader runs have no chain, a first try has no replaces,
    -- a run that failed to start has no run_id or counts, a run with no note or probe has no such cost)
    CHECK (coalesce(json_type(row_json, '$.chain'), 'null') IN ('null', 'integer')),
    CHECK (coalesce(json_type(row_json, '$.seq'), 'null') IN ('null', 'integer')),
    CHECK (coalesce(json_type(row_json, '$.chain_try'), 'null') IN ('null', 'integer')),
    CHECK (coalesce(json_type(row_json, '$.replaces'), 'null') IN ('null', 'integer')),
    CHECK (coalesce(json_type(row_json, '$.run_id'), 'null') IN ('null', 'text')),
    CHECK (coalesce(json_type(row_json, '$.steps'), 'null') IN ('null', 'integer')),
    CHECK (coalesce(json_type(row_json, '$.deaths'), 'null') IN ('null', 'integer')),
    CHECK (coalesce(json_type(row_json, '$.cost'), 'null') IN ('null', 'integer', 'real')),
    CHECK (coalesce(json_type(row_json, '$.note_cost'), 'null') IN ('null', 'integer', 'real')),
    CHECK (coalesce(json_type(row_json, '$.probe_cost'), 'null') IN ('null', 'integer', 'real'))
) STRICT;
CREATE INDEX experiment_runs_arm ON experiment_runs (experiment, arm, role);
CREATE INDEX experiment_runs_run ON experiment_runs (run_id);

-- Written by: Python experiment layer. Append-only; n counts per experiment, gapless.
CREATE TABLE seal_events (
    experiment     TEXT NOT NULL REFERENCES experiments(id),
    n              INTEGER NOT NULL CHECK (n >= 1),
    event          TEXT NOT NULL CHECK (event IN ('seal', 'unseal')),
    records_sha256 TEXT,
    reason         TEXT,
    at             TEXT NOT NULL,
    last_row_no    INTEGER CHECK (last_row_no IS NULL OR last_row_no >= 0),   -- seal: highest experiment_runs.row_no of the experiment at seal time (0 if none); unseal: NULL
    PRIMARY KEY (experiment, n),                 -- this is the UNIQUE (experiment, n) the plan asks for
    CHECK (event <> 'seal' OR records_sha256 IS NOT NULL),
    CHECK (event <> 'unseal' OR reason IS NOT NULL),
    CHECK ((event = 'seal') = (last_row_no IS NOT NULL))
) STRICT;

------------------------------------------------------------------- triggers
-- Each trigger is named after the rule it enforces; the message starts with that rule.
-- Triggers stop accidents, not someone who drops them (the sha in git catches that).

-- Rule closed_run_is_immutable: no step, input, event, hash or observation of a closed run
-- may be inserted, updated or deleted.
CREATE TRIGGER closed_run_is_immutable_steps_insert BEFORE INSERT ON steps
WHEN EXISTS (SELECT 1 FROM runs WHERE closed = 1 AND id IN (NEW.run_id))
BEGIN SELECT RAISE(ABORT, 'closed_run_is_immutable: insert on steps refused, the run is closed'); END;
CREATE TRIGGER closed_run_is_immutable_steps_update BEFORE UPDATE ON steps
WHEN EXISTS (SELECT 1 FROM runs WHERE closed = 1 AND id IN (OLD.run_id, NEW.run_id))
BEGIN SELECT RAISE(ABORT, 'closed_run_is_immutable: update on steps refused, the run is closed'); END;
CREATE TRIGGER closed_run_is_immutable_steps_delete BEFORE DELETE ON steps
WHEN EXISTS (SELECT 1 FROM runs WHERE closed = 1 AND id IN (OLD.run_id))
BEGIN SELECT RAISE(ABORT, 'closed_run_is_immutable: delete on steps refused, the run is closed'); END;
CREATE TRIGGER closed_run_is_immutable_inputs_insert BEFORE INSERT ON inputs
WHEN EXISTS (SELECT 1 FROM runs WHERE closed = 1 AND id IN (NEW.run_id))
BEGIN SELECT RAISE(ABORT, 'closed_run_is_immutable: insert on inputs refused, the run is closed'); END;
CREATE TRIGGER closed_run_is_immutable_inputs_update BEFORE UPDATE ON inputs
WHEN EXISTS (SELECT 1 FROM runs WHERE closed = 1 AND id IN (OLD.run_id, NEW.run_id))
BEGIN SELECT RAISE(ABORT, 'closed_run_is_immutable: update on inputs refused, the run is closed'); END;
CREATE TRIGGER closed_run_is_immutable_inputs_delete BEFORE DELETE ON inputs
WHEN EXISTS (SELECT 1 FROM runs WHERE closed = 1 AND id IN (OLD.run_id))
BEGIN SELECT RAISE(ABORT, 'closed_run_is_immutable: delete on inputs refused, the run is closed'); END;
CREATE TRIGGER closed_run_is_immutable_events_insert BEFORE INSERT ON events
WHEN EXISTS (SELECT 1 FROM runs WHERE closed = 1 AND id IN (NEW.run_id))
BEGIN SELECT RAISE(ABORT, 'closed_run_is_immutable: insert on events refused, the run is closed'); END;
CREATE TRIGGER closed_run_is_immutable_events_update BEFORE UPDATE ON events
WHEN EXISTS (SELECT 1 FROM runs WHERE closed = 1 AND id IN (OLD.run_id, NEW.run_id))
BEGIN SELECT RAISE(ABORT, 'closed_run_is_immutable: update on events refused, the run is closed'); END;
CREATE TRIGGER closed_run_is_immutable_events_delete BEFORE DELETE ON events
WHEN EXISTS (SELECT 1 FROM runs WHERE closed = 1 AND id IN (OLD.run_id))
BEGIN SELECT RAISE(ABORT, 'closed_run_is_immutable: delete on events refused, the run is closed'); END;
CREATE TRIGGER closed_run_is_immutable_hashes_insert BEFORE INSERT ON hashes
WHEN EXISTS (SELECT 1 FROM runs WHERE closed = 1 AND id IN (NEW.run_id))
BEGIN SELECT RAISE(ABORT, 'closed_run_is_immutable: insert on hashes refused, the run is closed'); END;
CREATE TRIGGER closed_run_is_immutable_hashes_update BEFORE UPDATE ON hashes
WHEN EXISTS (SELECT 1 FROM runs WHERE closed = 1 AND id IN (OLD.run_id, NEW.run_id))
BEGIN SELECT RAISE(ABORT, 'closed_run_is_immutable: update on hashes refused, the run is closed'); END;
CREATE TRIGGER closed_run_is_immutable_hashes_delete BEFORE DELETE ON hashes
WHEN EXISTS (SELECT 1 FROM runs WHERE closed = 1 AND id IN (OLD.run_id))
BEGIN SELECT RAISE(ABORT, 'closed_run_is_immutable: delete on hashes refused, the run is closed'); END;
CREATE TRIGGER closed_run_is_immutable_observations_insert BEFORE INSERT ON observations
WHEN EXISTS (SELECT 1 FROM runs WHERE closed = 1 AND id IN (NEW.run_id))
BEGIN SELECT RAISE(ABORT, 'closed_run_is_immutable: insert on observations refused, the run is closed'); END;
CREATE TRIGGER closed_run_is_immutable_observations_update BEFORE UPDATE ON observations
WHEN EXISTS (SELECT 1 FROM runs WHERE closed = 1 AND id IN (OLD.run_id, NEW.run_id))
BEGIN SELECT RAISE(ABORT, 'closed_run_is_immutable: update on observations refused, the run is closed'); END;
CREATE TRIGGER closed_run_is_immutable_observations_delete BEFORE DELETE ON observations
WHEN EXISTS (SELECT 1 FROM runs WHERE closed = 1 AND id IN (OLD.run_id))
BEGIN SELECT RAISE(ABORT, 'closed_run_is_immutable: delete on observations refused, the run is closed'); END;

-- Rule closed_run_is_frozen: a closed run's row never changes, is never replaced and is never deleted.
CREATE TRIGGER closed_run_is_frozen_update BEFORE UPDATE ON runs
WHEN OLD.closed = 1
BEGIN SELECT RAISE(ABORT, 'closed_run_is_frozen: update of runs refused, the run is closed'); END;
CREATE TRIGGER closed_run_is_frozen_delete BEFORE DELETE ON runs
WHEN OLD.closed = 1
BEGIN SELECT RAISE(ABORT, 'closed_run_is_frozen: delete of runs refused, the run is closed'); END;
CREATE TRIGGER closed_run_is_frozen_insert BEFORE INSERT ON runs
WHEN EXISTS (SELECT 1 FROM runs WHERE closed = 1 AND id = NEW.id)
BEGIN SELECT RAISE(ABORT, 'closed_run_is_frozen: insert into runs refused, a closed run has this id'); END;

-- Rule sealed_experiment_is_immutable: while an experiment's latest seal event is 'seal',
-- its experiments row and experiment_runs rows refuse insert.
CREATE TRIGGER sealed_experiment_is_immutable_experiments_insert BEFORE INSERT ON experiments
WHEN (SELECT event FROM seal_events WHERE experiment = NEW.id ORDER BY n DESC LIMIT 1) = 'seal'
BEGIN SELECT RAISE(ABORT, 'sealed_experiment_is_immutable: insert on experiments refused, the experiment is sealed'); END;
CREATE TRIGGER sealed_experiment_is_immutable_experiment_runs_insert BEFORE INSERT ON experiment_runs
WHEN (SELECT event FROM seal_events WHERE experiment = NEW.experiment ORDER BY n DESC LIMIT 1) = 'seal'
BEGIN SELECT RAISE(ABORT, 'sealed_experiment_is_immutable: insert on experiment_runs refused, the experiment is sealed'); END;

-- Rule experiment_records_are_append_only: sealed or not, an experiments row or a ledger row is never updated or deleted
-- (so a seal's sha stays recomputable forever). A replaced run is a new row with `replaces`.
CREATE TRIGGER experiment_records_are_append_only_experiments_update BEFORE UPDATE ON experiments
BEGIN SELECT RAISE(ABORT, 'experiment_records_are_append_only: update on experiments refused'); END;
CREATE TRIGGER experiment_records_are_append_only_experiments_delete BEFORE DELETE ON experiments
BEGIN SELECT RAISE(ABORT, 'experiment_records_are_append_only: delete on experiments refused'); END;
CREATE TRIGGER experiment_records_are_append_only_experiment_runs_update BEFORE UPDATE ON experiment_runs
BEGIN SELECT RAISE(ABORT, 'experiment_records_are_append_only: update on experiment_runs refused'); END;
CREATE TRIGGER experiment_records_are_append_only_experiment_runs_delete BEFORE DELETE ON experiment_runs
BEGIN SELECT RAISE(ABORT, 'experiment_records_are_append_only: delete on experiment_runs refused'); END;

-- Rule seal_events_are_append_only: no update or delete.
CREATE TRIGGER seal_events_are_append_only_update BEFORE UPDATE ON seal_events
BEGIN SELECT RAISE(ABORT, 'seal_events_are_append_only: update refused'); END;
CREATE TRIGGER seal_events_are_append_only_delete BEFORE DELETE ON seal_events
BEGIN SELECT RAISE(ABORT, 'seal_events_are_append_only: delete refused'); END;

-- Rule seal_event_n_is_next: an insert must carry n = the experiment's maximum n + 1 (1 for the first).
CREATE TRIGGER seal_event_n_is_next BEFORE INSERT ON seal_events
WHEN NEW.n <> (SELECT coalesce(max(n), 0) + 1 FROM seal_events WHERE experiment = NEW.experiment)
BEGIN SELECT RAISE(ABORT, 'seal_event_n_is_next: n must be the experiment''s highest n plus 1'); END;

-- Rule seal_events_alternate: the first event is a 'seal', and an event never equals the latest one.
-- So 'sealed' always means 'the latest event is seal', and a double seal fails closed.
CREATE TRIGGER seal_events_alternate BEFORE INSERT ON seal_events
WHEN NEW.event = coalesce((SELECT event FROM seal_events WHERE experiment = NEW.experiment ORDER BY n DESC LIMIT 1), 'unseal')
BEGIN SELECT RAISE(ABORT, 'seal_events_alternate: the first event must be a seal, and an event must differ from the latest one'); END;

-- Rule seal_covers_all_rows: a seal's last_row_no must be the experiment's current highest row_no (0 if none).
CREATE TRIGGER seal_covers_all_rows BEFORE INSERT ON seal_events
WHEN NEW.event = 'seal' AND NEW.last_row_no IS NOT (SELECT coalesce(max(row_no), 0) FROM experiment_runs WHERE experiment = NEW.experiment)
BEGIN SELECT RAISE(ABORT, 'seal_covers_all_rows: last_row_no must be the experiment''s current highest row_no'); END;

-- Note on recursive_triggers: INSERT OR REPLACE on a guarded table deletes the replaced row, which fires the
-- delete triggers above (that is what recursive_triggers = ON is for), so a replace is refused there.

-- ==== schema version 2 ====
-- Everything from the line above to the end of the file is what `playtrace workspace migrate` adds to a version 1
-- database, and the text before it is version 1 as it always was: do not edit that part. Migrating version 1 and
-- creating version 2 give the same schema (tested).

------------------------------------------------------------ the player's side: model turns
-- One row per model response of a run, in time order across roles. Written by: Rust turn writers (src/store/turns.rs),
-- all rows of a run in one transaction, after the run is closed. Hidden reasoning is never stored: no column holds it.
CREATE TABLE model_turns (
    run_id            TEXT NOT NULL REFERENCES runs(id),
    n                 INTEGER NOT NULL CHECK (n >= 1),
    role              TEXT NOT NULL CHECK (role IN ('player', 'note_writer', 'probe', 'planner', 'policy')),
    source            TEXT NOT NULL CHECK (source IN ('tool_loop', 'claude_otel', 'codex_rollout', 'autoplay')),
    parser            TEXT NOT NULL,            -- parser and version; a 'backfill-' prefix marks an import of an old run
    model_requested   TEXT,                     -- NULL where the source does not record it
    model_reported    TEXT,
    t_wall            TEXT,                     -- RFC 3339, when the reply was complete; NULL in old tool-loop logs
    input_tokens      INTEGER CHECK (input_tokens >= 0),        -- NULL = not reported, here and below
    output_tokens     INTEGER CHECK (output_tokens >= 0),
    cache_read_tokens INTEGER CHECK (cache_read_tokens >= 0),
    cost_micro_usd    INTEGER CHECK (cost_micro_usd >= 0),
    latency_ms        INTEGER CHECK (latency_ms >= 0),
    finish_reason     TEXT,
    reply_text        TEXT,                     -- NULL = the source did not capture the reply; '' = the reply had no text
    reply_sha256      TEXT,
    tick              INTEGER CHECK (tick >= 0),                -- autoplay: the tick the goal or decision was made at
    step_seq          INTEGER,                  -- autoplay: the step the decision led to (a tool call's step is in turn_calls)
    PRIMARY KEY (run_id, n),
    FOREIGN KEY (run_id, step_seq) REFERENCES steps(run_id, seq),
    CHECK ((reply_text IS NULL) = (reply_sha256 IS NULL))
) STRICT;

-- One row per tool call of a turn. `tool` is free text: a call outside the game tools is stored like any other.
CREATE TABLE turn_calls (
    run_id        TEXT NOT NULL,
    turn_n        INTEGER NOT NULL,
    idx           INTEGER NOT NULL CHECK (idx >= 0),
    call_id       TEXT,
    tool          TEXT NOT NULL,
    args_json     TEXT CHECK (args_json IS NULL OR json_valid(args_json)),   -- NULL = not captured
    args_sha256   TEXT,
    result_text   TEXT,                         -- NULL = not captured (Claude: a step's result is its observation)
    result_sha256 TEXT,
    is_error      INTEGER CHECK (is_error IN (0, 1)),   -- NULL = no result was recorded
    step_seq      INTEGER,                      -- the step this call committed; NULL for look, help, note and errors
    step_link     TEXT NOT NULL CHECK (step_link IN ('envelope', 'tool_use_id', 'wall_window', 'none')),   -- how step_seq was found
    PRIMARY KEY (run_id, turn_n, idx),
    FOREIGN KEY (run_id, turn_n) REFERENCES model_turns(run_id, n),
    FOREIGN KEY (run_id, step_seq) REFERENCES steps(run_id, seq),
    CHECK ((step_seq IS NULL) = (step_link = 'none')),
    CHECK ((args_json IS NULL) = (args_sha256 IS NULL)),
    CHECK ((result_text IS NULL) = (result_sha256 IS NULL))
) STRICT;
CREATE INDEX turn_calls_step ON turn_calls (run_id, step_seq);

-- Rule turns_need_a_closed_run: turns are written once, at the end, so no reader sees half of them.
CREATE TRIGGER turns_need_a_closed_run BEFORE INSERT ON model_turns
WHEN EXISTS (SELECT 1 FROM runs WHERE closed = 0 AND id = NEW.run_id)
BEGIN SELECT RAISE(ABORT, 'turns_need_a_closed_run: insert on model_turns refused, the run is open'); END;

------------------------------------------------------------ notebooks
-- Written by: Rust notebook store (src/store/notes.rs). The database is the source; the notebook file is rewritten from it.
-- `name` is the file's path in the workspace, or its absolute path when it is elsewhere. Generation 0 is the live notebook;
-- a chain's failed first try moves to its own generation and the live one starts again at seq 1.
CREATE TABLE notebooks (
    name       TEXT NOT NULL,
    generation INTEGER NOT NULL CHECK (generation >= 0),
    experiment TEXT,                            -- '<game>/<name>' when the file lies in an experiment's notebook folder
    PRIMARY KEY (name, generation)
) STRICT;

CREATE TABLE notebook_entries (
    name       TEXT NOT NULL,
    generation INTEGER NOT NULL,
    seq        INTEGER NOT NULL CHECK (seq >= 1),
    entry_json TEXT NOT NULL CHECK (json_valid(entry_json) AND instr(entry_json, char(10)) = 0),   -- the file's line, byte for byte
    id         TEXT GENERATED ALWAYS AS (json_extract(entry_json, '$.id')) STORED NOT NULL,
    "by"       TEXT GENERATED ALWAYS AS (json_extract(entry_json, '$.by')) STORED,
    source     TEXT GENERATED ALWAYS AS (json_extract(entry_json, '$.source')) STORED,
    model      TEXT GENERATED ALWAYS AS (json_extract(entry_json, '$.model')) STORED,
    created    TEXT GENERATED ALWAYS AS (json_extract(entry_json, '$.created')) STORED,
    replaces   TEXT GENERATED ALWAYS AS (json_extract(entry_json, '$.replaces')) STORED,
    retracted  INTEGER GENERATED ALWAYS AS (coalesce(json_extract(entry_json, '$.retracted'), 0)) STORED,
    PRIMARY KEY (name, generation, seq),
    UNIQUE (name, generation, id),
    FOREIGN KEY (name, generation) REFERENCES notebooks(name, generation)
) STRICT;
CREATE INDEX notebook_entries_model ON notebook_entries (model);

-- Rule notes_are_append_only: an entry is never changed or removed; a correction is a new entry with `replaces`.
CREATE TRIGGER notes_are_append_only_update BEFORE UPDATE ON notebook_entries
WHEN NEW.entry_json IS NOT OLD.entry_json OR NEW.seq <> OLD.seq OR NEW.name <> OLD.name
BEGIN SELECT RAISE(ABORT, 'notes_are_append_only: update on notebook_entries refused'); END;
CREATE TRIGGER notes_are_append_only_delete BEFORE DELETE ON notebook_entries
BEGIN SELECT RAISE(ABORT, 'notes_are_append_only: delete on notebook_entries refused'); END;
-- Rule note_seq_is_next: seq runs 1, 2, 3 in a notebook, so the first n entries are the file's first n lines.
CREATE TRIGGER note_seq_is_next BEFORE INSERT ON notebook_entries
WHEN NEW.seq <> (SELECT coalesce(max(seq), 0) + 1 FROM notebook_entries WHERE name = NEW.name AND generation = NEW.generation)
BEGIN SELECT RAISE(ABORT, 'note_seq_is_next: seq must be the notebook''s highest seq plus 1'); END;

-- ==== schema version 3 ====
-- Everything from the line above to the end of the file is what `playtrace workspace migrate` adds to a version 2
-- database. SQLite cannot change a CHECK in place, so `runs` is built again with the new columns and end reasons, its rows
-- are copied, and the three rules that guard a closed run are made again word for word.
-- `legacy_alter_table` keeps the rename from touching the other tables, whose references name `runs`. The caller of the
-- migration turns foreign_keys off first (a dropped parent table would otherwise count as deleted rows) and checks them after.
PRAGMA legacy_alter_table = ON;
CREATE TABLE runs_v3 (
    id            TEXT PRIMARY KEY CHECK (length(id) = 32),   -- 32 hex, random
    build_id      TEXT NOT NULL REFERENCES game_builds(id),
    label         TEXT,
    header_json   TEXT NOT NULL CHECK (json_valid(header_json)),
    clock         TEXT NOT NULL CHECK (clock IN ('stepped', 'realtime')),
    transport     TEXT NOT NULL CHECK (transport IN ('mcp', 'cli', 'tool_loop', 'none')),
    parent_run    TEXT REFERENCES runs(id),
    parent_tick   INTEGER,
    fork_seq      INTEGER NOT NULL DEFAULT 0 CHECK (fork_seq >= 0),  -- steps inherited from the parent
    goal          TEXT,                                               -- the game event that reaches the goal, `kind` or `kind[key=value]`; NULL = none
    goal_text     TEXT,                                               -- the goal in the words every player reads; NULL = the event itself
    lose          TEXT,                                               -- the game event that loses the run, written like `goal`; NULL = none
    tick_budget   INTEGER CHECK (tick_budget IS NULL OR tick_budget > 0),  -- ticks this run may play (a fork counts from its cut); NULL = none
    step_budget   INTEGER CHECK (step_budget IS NULL OR step_budget > 0),  -- NULL = none
    turn_cap      INTEGER CHECK (turn_cap IS NULL OR turn_cap > 0),        -- never shown to the player
    note_limit    INTEGER NOT NULL DEFAULT 500 CHECK (note_limit > 0 AND note_limit <= 4000),     -- Unicode scalar values
    budget_shown  TEXT NOT NULL DEFAULT 'hidden' CHECK (budget_shown IN ('hidden', 'start', 'every_step')),
    claims_told   INTEGER NOT NULL DEFAULT 0 CHECK (claims_told IN (0, 1)),
    step_grain    TEXT NOT NULL CHECK (step_grain IN ('call', 'input')),  -- 'input' = imported legacy run
    head_seq      INTEGER NOT NULL DEFAULT 0 CHECK (head_seq >= 0),
    tick          INTEGER NOT NULL DEFAULT 0 CHECK (tick >= 0),
    closed        INTEGER NOT NULL DEFAULT 0 CHECK (closed IN (0, 1)),
    -- goal_reached, lost, tick_budget and step_budget are written by the step that ends the run; player_stuck by the
    -- harness, for a player that no longer plays.
    end_reason    TEXT CHECK (end_reason IN
                      ('goal_reached', 'lost', 'tick_budget', 'step_budget', 'player_stuck', 'quit', 'closed_by_harness', 'adapter_failed', 'turn_cap')),
    created_at    TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),   -- when the store inserted this row, never set by a caller
    CHECK ((closed = 1) = (end_reason IS NOT NULL)),   -- a closed run has a reason, an open run has none
    CHECK (goal_text IS NULL OR goal IS NOT NULL)
) STRICT;
INSERT INTO runs_v3 (id, build_id, label, header_json, clock, transport, parent_run, parent_tick, fork_seq, step_budget, turn_cap,
                     note_limit, budget_shown, claims_told, step_grain, head_seq, tick, closed, end_reason, created_at)
    SELECT id, build_id, label, header_json, clock, transport, parent_run, parent_tick, fork_seq, step_budget, turn_cap,
           note_limit, budget_shown, claims_told, step_grain, head_seq, tick, closed, end_reason, created_at FROM runs ORDER BY rowid;
DROP TABLE runs;
ALTER TABLE runs_v3 RENAME TO runs;
CREATE TRIGGER closed_run_is_frozen_update BEFORE UPDATE ON runs
WHEN OLD.closed = 1
BEGIN SELECT RAISE(ABORT, 'closed_run_is_frozen: update of runs refused, the run is closed'); END;
CREATE TRIGGER closed_run_is_frozen_delete BEFORE DELETE ON runs
WHEN OLD.closed = 1
BEGIN SELECT RAISE(ABORT, 'closed_run_is_frozen: delete of runs refused, the run is closed'); END;
CREATE TRIGGER closed_run_is_frozen_insert BEFORE INSERT ON runs
WHEN EXISTS (SELECT 1 FROM runs WHERE closed = 1 AND id = NEW.id)
BEGIN SELECT RAISE(ABORT, 'closed_run_is_frozen: insert into runs refused, a closed run has this id'); END;
PRAGMA legacy_alter_table = OFF;
-- ==== schema version 4 ====
-- Who played, with what, and how it ended (gruesight issue 64). Tables only: no older row changes, and a run
-- made before this has none of these rows, which reads as "not recorded". Rows are only ever added. A closed
-- run may still gain them (a call that was refused, a probe asked after the run).

-- Written by: Rust run store. One player session: calls on a run made under one identity (`src/record.rs`).
CREATE TABLE player_sessions (
    run_id          TEXT NOT NULL REFERENCES runs(id),
    n               INTEGER NOT NULL CHECK (n > 0),
    kind            TEXT NOT NULL CHECK (kind IN ('model', 'person', 'script', 'unknown')),
    identity_json   TEXT NOT NULL CHECK (json_valid(identity_json)),
    identity_sha256 TEXT NOT NULL,
    started_at      TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    PRIMARY KEY (run_id, n)
) STRICT;

-- Written by: Rust run store. How a session stopped; a session with no row was interrupted or never said.
CREATE TABLE session_ends (
    id           INTEGER PRIMARY KEY,
    run_id       TEXT NOT NULL,
    session      INTEGER NOT NULL,
    reason       TEXT NOT NULL,
    detail_json  TEXT CHECK (detail_json IS NULL OR json_valid(detail_json)),
    ended_at     TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    FOREIGN KEY (run_id, session) REFERENCES player_sessions(run_id, n)
) STRICT;

-- Written by: Rust run store, in the transaction that commits the step.
CREATE TABLE step_sessions (
    run_id  TEXT NOT NULL REFERENCES runs(id),
    seq     INTEGER NOT NULL,
    session INTEGER NOT NULL,
    PRIMARY KEY (run_id, seq),
    FOREIGN KEY (run_id, session) REFERENCES player_sessions(run_id, n)
) STRICT;

-- Written by: Rust run store. A call that ran nothing: what was sent and why it was refused.
CREATE TABLE refused_calls (
    id        INTEGER PRIMARY KEY,
    run_id    TEXT NOT NULL REFERENCES runs(id),
    session   INTEGER,                      -- NULL: the call carried no session
    after_seq INTEGER NOT NULL,             -- the last committed step when it was refused
    text      TEXT NOT NULL,
    reason    TEXT NOT NULL,
    at        TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
) STRICT;

-- Written by: Rust run store. The prompts and tool lists sessions name by hash, kept once each.
CREATE TABLE texts (
    sha256 TEXT PRIMARY KEY,
    body   TEXT NOT NULL
) STRICT;

-- Written by: Rust run store. One call of a skill: in its step's transaction, or with no step and no ticks
-- when it was refused.
CREATE TABLE skill_calls (
    id                INTEGER PRIMARY KEY,
    run_id            TEXT NOT NULL REFERENCES runs(id),
    step_seq          INTEGER,
    idx               INTEGER NOT NULL DEFAULT 0 CHECK (idx >= 0),
    session           INTEGER,
    typed             TEXT NOT NULL,
    skill             TEXT NOT NULL,
    args_json         TEXT NOT NULL CHECK (json_valid(args_json)),
    targets_json      TEXT CHECK (targets_json IS NULL OR json_valid(targets_json)),
    tick_start        INTEGER,
    tick_end          INTEGER,
    result            TEXT NOT NULL,
    reason            TEXT,
    controller_sha256 TEXT,
    -- reserved for learned controllers; nothing writes them yet
    weights_before    TEXT,
    weights_after     TEXT,
    learning          INTEGER,
    asked_at          TEXT
) STRICT;

CREATE TRIGGER player_sessions_append_only_update BEFORE UPDATE ON player_sessions
BEGIN SELECT RAISE(ABORT, 'append_only: player_sessions'); END;
CREATE TRIGGER player_sessions_append_only_delete BEFORE DELETE ON player_sessions
BEGIN SELECT RAISE(ABORT, 'append_only: player_sessions'); END;
CREATE TRIGGER session_ends_append_only_update BEFORE UPDATE ON session_ends
BEGIN SELECT RAISE(ABORT, 'append_only: session_ends'); END;
CREATE TRIGGER session_ends_append_only_delete BEFORE DELETE ON session_ends
BEGIN SELECT RAISE(ABORT, 'append_only: session_ends'); END;
CREATE TRIGGER step_sessions_append_only_update BEFORE UPDATE ON step_sessions
BEGIN SELECT RAISE(ABORT, 'append_only: step_sessions'); END;
CREATE TRIGGER step_sessions_append_only_delete BEFORE DELETE ON step_sessions
BEGIN SELECT RAISE(ABORT, 'append_only: step_sessions'); END;
CREATE TRIGGER refused_calls_append_only_update BEFORE UPDATE ON refused_calls
BEGIN SELECT RAISE(ABORT, 'append_only: refused_calls'); END;
CREATE TRIGGER refused_calls_append_only_delete BEFORE DELETE ON refused_calls
BEGIN SELECT RAISE(ABORT, 'append_only: refused_calls'); END;
CREATE TRIGGER texts_append_only_update BEFORE UPDATE ON texts
BEGIN SELECT RAISE(ABORT, 'append_only: texts'); END;
CREATE TRIGGER texts_append_only_delete BEFORE DELETE ON texts
BEGIN SELECT RAISE(ABORT, 'append_only: texts'); END;
CREATE TRIGGER skill_calls_append_only_update BEFORE UPDATE ON skill_calls
BEGIN SELECT RAISE(ABORT, 'append_only: skill_calls'); END;
CREATE TRIGGER skill_calls_append_only_delete BEFORE DELETE ON skill_calls
BEGIN SELECT RAISE(ABORT, 'append_only: skill_calls'); END;
