//! Run rows: create one (with its opening events and hash), read one, fork one, and the `run.id` sidecar
//! that ties a run directory to its row.

use anyhow::{Context, Result, bail, ensure};
use rusqlite::types::{FromSql, FromSqlError, FromSqlResult, ToSql, ToSqlOutput, ValueRef};
use rusqlite::{Connection, OptionalExtension, params};
use std::io::Read;
use std::str::FromStr;

use super::commit::EventRow;
use super::write_tx;
use crate::protocol::EndReason as FileEndReason;
use std::path::Path;

/// Why a run ended. The schema CHECK on `runs.end_reason` is the backstop; this type keeps an unknown
/// reason from being written at all. (Not `protocol::EndReason`, which is the run directory's `run_end` event.)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndReason {
    /// The game reported the run's goal event.
    GoalReached,
    /// The game reported the run's losing event.
    Lost,
    /// The run played all the ticks it had.
    TickBudget,
    StepBudget,
    /// The player answered several reminders without playing: the harness gave up on it (never a loss).
    PlayerStuck,
    Quit,
    ClosedByHarness,
    AdapterFailed,
    TurnCap,
}

impl EndReason {
    pub fn as_str(self) -> &'static str {
        match self {
            EndReason::GoalReached => "goal_reached",
            EndReason::Lost => "lost",
            EndReason::TickBudget => "tick_budget",
            EndReason::StepBudget => "step_budget",
            EndReason::PlayerStuck => "player_stuck",
            EndReason::Quit => "quit",
            EndReason::ClosedByHarness => "closed_by_harness",
            EndReason::AdapterFailed => "adapter_failed",
            EndReason::TurnCap => "turn_cap",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RunOutcome {
    Completed,
    Failed,
    Stopped,
}

impl EndReason {
    /// The reason as `run_end` records it in `trace.jsonl`. The store's `adapter_failed` is written under
    /// the file format's existing name, `adapter_error`.
    pub fn for_file(self) -> FileEndReason {
        match self {
            EndReason::GoalReached => FileEndReason::GoalReached,
            EndReason::Lost => FileEndReason::Lost,
            EndReason::TickBudget => FileEndReason::TickBudget,
            EndReason::StepBudget => FileEndReason::StepBudget,
            EndReason::PlayerStuck => FileEndReason::PlayerStuck,
            EndReason::Quit => FileEndReason::Quit,
            EndReason::ClosedByHarness => FileEndReason::ClosedByHarness,
            EndReason::AdapterFailed => FileEndReason::AdapterError,
            EndReason::TurnCap => FileEndReason::TurnCap,
        }
    }

    /// Coarse outcome class: `completed` (reached a game ending or budget), `failed` (adapter crashed),
    /// or `stopped` (ended early by player, harness, stuck detector, or turn cap).
    pub fn outcome(self) -> RunOutcome {
        match self {
            EndReason::GoalReached
            | EndReason::Lost
            | EndReason::TickBudget
            | EndReason::StepBudget => RunOutcome::Completed,
            EndReason::AdapterFailed => RunOutcome::Failed,
            EndReason::TurnCap
            | EndReason::PlayerStuck
            | EndReason::Quit
            | EndReason::ClosedByHarness => RunOutcome::Stopped,
        }
    }
}

impl serde::Serialize for EndReason {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}

impl<'de> serde::Deserialize<'de> for EndReason {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

impl FromStr for EndReason {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> Result<Self> {
        Ok(match s {
            "goal_reached" => EndReason::GoalReached,
            "lost" => EndReason::Lost,
            "tick_budget" => EndReason::TickBudget,
            "step_budget" => EndReason::StepBudget,
            "player_stuck" => EndReason::PlayerStuck,
            "quit" => EndReason::Quit,
            "closed_by_harness" => EndReason::ClosedByHarness,
            "adapter_failed" => EndReason::AdapterFailed,
            "turn_cap" => EndReason::TurnCap,
            other => bail!("unknown end reason {other:?}"),
        })
    }
}

impl ToSql for EndReason {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(self.as_str().into())
    }
}

impl FromSql for EndReason {
    fn column_result(v: ValueRef<'_>) -> FromSqlResult<Self> {
        v.as_str()?
            .parse()
            .map_err(|e: anyhow::Error| FromSqlError::Other(e.into()))
    }
}

/// What ends a run inside the game, as its row holds it: the settings `goal`, `goal_text`, `lose` and `tick_budget`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Ends {
    pub goal: Option<String>,
    pub goal_text: Option<String>,
    pub lose: Option<String>,
    pub tick_budget: Option<u64>,
}

/// What a new run starts from. `step_budget` and `turn_cap` of `None` mean none.
#[derive(Debug, Clone)]
pub struct NewRun {
    pub game_id: String,
    pub game_name: String,
    pub build_id: String,
    pub fingerprint_json: String,
    pub label: Option<String>,
    pub header_json: String,
    pub clock: String,
    pub transport: String,
    pub parent_run: Option<String>,
    pub parent_tick: Option<u64>,
    pub fork_seq: u64,
    pub ends: Ends,
    pub step_budget: Option<u64>,
    pub turn_cap: Option<u64>,
    pub note_limit: u64,
    pub budget_shown: String,
    pub claims_told: bool,
    pub step_grain: String,
    /// The events the engine reported at reset (tick 0, in order) and the hash of tick 0. `create_run`
    /// stores them with the run row, so a run with no steps already projects to what `new` writes.
    /// `fork_run` takes both from the parent and requires them empty here.
    pub opening_events: Vec<EventRow>,
    pub opening_hash: Option<String>,
}

/// Test-only: production code must name its game and build, never inherit placeholders.
#[cfg(test)]
impl Default for NewRun {
    fn default() -> Self {
        NewRun {
            game_id: "game".into(),
            game_name: "Game".into(),
            build_id: "build".into(),
            fingerprint_json: "{}".into(),
            label: None,
            header_json: "{}".into(),
            clock: "stepped".into(),
            transport: "none".into(),
            parent_run: None,
            parent_tick: None,
            fork_seq: 0,
            ends: Ends::default(),
            step_budget: None,
            turn_cap: None,
            note_limit: 500,
            budget_shown: "hidden".into(),
            claims_told: false,
            step_grain: "call".into(),
            opening_events: vec![],
            opening_hash: None,
        }
    }
}

/// One `runs` row.
#[derive(Debug, Clone, PartialEq)]
pub struct RunRow {
    pub id: String,
    pub build_id: String,
    pub label: Option<String>,
    pub clock: String,
    pub transport: String,
    pub parent_run: Option<String>,
    pub parent_tick: Option<u64>,
    pub fork_seq: u64,
    pub ends: Ends,
    pub step_budget: Option<u64>,
    pub turn_cap: Option<u64>,
    pub note_limit: u64,
    pub budget_shown: String,
    pub claims_told: bool,
    pub step_grain: String,
    pub head_seq: u64,
    pub tick: u64,
    pub closed: bool,
    pub end_reason: Option<EndReason>,
}

/// 32 lowercase hex characters from the operating system's random source.
fn new_id() -> Result<String> {
    let mut b = [0u8; 16];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut b))
        .context("reading /dev/urandom")?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

/// Insert the game and build if absent, then the run row, inside the caller's write transaction.
///
/// A build id that already exists with another game or another fingerprint is an error: a build's
/// identity is never silently replaced.
fn insert_run(tx: &rusqlite::Transaction, id: &str, r: &NewRun) -> Result<()> {
    tx.execute(
        "INSERT OR IGNORE INTO games (id, name) VALUES (?1, ?2)",
        params![r.game_id, r.game_name],
    )?;
    tx.execute(
        "INSERT OR IGNORE INTO game_builds (id, game_id, fingerprint_json) VALUES (?1, ?2, ?3)",
        params![r.build_id, r.game_id, r.fingerprint_json],
    )?;
    let (game, fp): (String, String) = tx.query_row(
        "SELECT game_id, fingerprint_json FROM game_builds WHERE id = ?1",
        [&r.build_id],
        |x| Ok((x.get(0)?, x.get(1)?)),
    )?;
    ensure!(
        game == r.game_id,
        "build {} already belongs to game {game}, not {}",
        r.build_id,
        r.game_id
    );
    // Compared as JSON values, so spacing and key order do not count as a different build.
    let same = match (
        serde_json::from_str::<serde_json::Value>(&fp),
        serde_json::from_str::<serde_json::Value>(&r.fingerprint_json),
    ) {
        (Ok(a), Ok(b)) => a == b,
        _ => fp == r.fingerprint_json,
    };
    ensure!(
        same,
        "build {} already exists with a different fingerprint; use a new build id",
        r.build_id
    );
    tx.execute(
        "INSERT INTO runs (id, build_id, label, header_json, clock, transport, parent_run, parent_tick, fork_seq,
                           step_budget, turn_cap, note_limit, budget_shown, claims_told, step_grain, goal, goal_text, lose, tick_budget)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)",
        params![
            id,
            r.build_id,
            r.label,
            r.header_json,
            r.clock,
            r.transport,
            r.parent_run,
            r.parent_tick,
            r.fork_seq,
            r.step_budget,
            r.turn_cap,
            r.note_limit,
            r.budget_shown,
            r.claims_told,
            r.step_grain,
            r.ends.goal,
            r.ends.goal_text,
            r.ends.lose,
            r.ends.tick_budget
        ],
    )?;
    Ok(())
}

/// Insert the run, its opening events (tick 0, in order) and its tick-0 hash in one transaction.
/// Returns the new run id. The run has no step: its projection is what `new` writes.
pub fn create_run(c: &mut Connection, r: &NewRun) -> Result<String> {
    write_tx(c, |tx| create_run_in(tx, r))
}

/// `create_run` inside the caller's write transaction (the legacy import makes the run and all its steps in one).
pub(super) fn create_run_in(tx: &rusqlite::Transaction, r: &NewRun) -> Result<String> {
    let id = new_id()?;
    ensure!(
        id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()),
        "run id {id:?} is not 32 hex"
    );
    insert_run(tx, &id, r)?;
    for (ordinal, e) in r.opening_events.iter().enumerate() {
        ensure!(
            e.tick == 0,
            "opening event {:?} is at tick {}, not 0",
            e.kind,
            e.tick
        );
        ensure!(e.kind != "run_end", "run_end is never stored as an event");
        tx.execute(
            "INSERT INTO events (run_id, tick, ordinal, kind, standard_kind, span, data_json, sources_json) VALUES (?1, 0, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![id, ordinal, e.kind, e.standard_kind, e.span, e.data, e.sources],
        )?;
    }
    if let Some(h) = &r.opening_hash {
        tx.execute(
            "INSERT INTO hashes (run_id, tick, hash) VALUES (?1, 0, ?2)",
            params![id, h],
        )?;
    }
    Ok(id)
}

/// A new, open run holding `parent` up to tick `at`, in one write transaction.
///
/// Mirrors what `playtrace fork` cuts today (`fork.rs`):
/// - inputs are cut at `at`; an input straddling it is shortened to end there;
/// - game events keep ticks up to and including `at`; the core rows `act`, `decision` and `goal` keep
///   ticks strictly before `at`; an `act` that runs past `at` has its `frames` cut to `at - tick` and loses
///   its `until`;
/// - hashes up to and including `at`. A hash at `at` is not made here (the engine's next holder records it);
/// - steps that start before `at`, whole if they end by `at`, else ending at `at` (`tick_after` = `at`,
///   the last input shortened the same way). A step starting at `at` is not inherited.
///
/// Inherited steps keep no wall times or invocation (the child's `wall.jsonl` holds its own steps only,
/// as today's fork writes none). No observation is copied (the child's
/// observations are its own). A step cut at `at` has its `dropped_inputs` zeroed: the inputs a death dropped
/// came after the cut. The child gets `parent_run`, `parent_tick = at` and `fork_seq` = the number of
/// inherited steps; its budget and settings come from `new` (which must not name a parent, fork_seq or
/// opening rows); it is open, whatever the parent is. The parent is neither locked nor changed.
pub fn fork_run(c: &mut Connection, parent: &str, at: u64, new: &NewRun) -> Result<String> {
    ensure!(
        new.parent_run.is_none()
            && new.parent_tick.is_none()
            && new.fork_seq == 0
            && new.opening_events.is_empty()
            && new.opening_hash.is_none(),
        "a fork's parent, fork_seq and opening rows come from the parent, not from the caller"
    );
    let id = new_id()?;
    write_tx(c, |tx| {
        let p = read_run(tx, parent)?.with_context(|| format!("no such run {parent}"))?;
        ensure!(
            at <= p.tick,
            "--at {at} is past the end of run {parent} (it has {} ticks)",
            p.tick
        );
        // Steps that start before the cut. (tick_before is non-decreasing in seq, so these are a prefix.)
        let kept: u64 = tx.query_row(
            "SELECT count(*) FROM steps WHERE run_id = ?1 AND tick_before < ?2",
            params![parent, at],
            |r| r.get(0),
        )?;
        let child = NewRun {
            parent_run: Some(parent.to_owned()),
            parent_tick: Some(at),
            fork_seq: kept,
            ..new.clone()
        };
        insert_run(tx, &id, &child)?;
        tx.execute(
            "INSERT INTO steps (run_id, seq, action, tick_before, tick_after, dropped_inputs)
             SELECT ?1, seq, action, tick_before, min(tick_after, ?3), CASE WHEN tick_after > ?3 THEN 0 ELSE dropped_inputs END FROM steps WHERE run_id = ?2 AND tick_before < ?3",
            params![id, parent, at],
        )?;
        tx.execute(
            "INSERT INTO inputs (run_id, start_tick, ticks, buttons_json, step_seq)
             SELECT ?1, start_tick, min(ticks, ?3 - start_tick), buttons_json, step_seq FROM inputs WHERE run_id = ?2 AND start_tick < ?3",
            params![id, parent, at],
        )?;
        // The core rows `act`, `decision`, `goal` keep ticks strictly before the cut; every other kind
        // (`check_failed` included, as today's fork has it) keeps ticks up to it.
        type Ev = (
            u64,
            u64,
            String,
            Option<String>,
            Option<String>,
            String,
            Option<String>,
        );
        let events: Vec<Ev> = tx
            .prepare("SELECT tick, ordinal, kind, standard_kind, span, data_json, sources_json FROM events WHERE run_id = ?1 AND tick <= ?2 ORDER BY tick, ordinal")?
            .query_map(params![parent, at], |x| Ok((x.get(0)?, x.get(1)?, x.get(2)?, x.get(3)?, x.get(4)?, x.get(5)?, x.get(6)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (tick, ordinal, kind, std_kind, span, data, sources) in events {
            let data = match kind.as_str() {
                "act" | "decision" | "goal" if tick >= at => continue,
                "act" => cut_act(&data, tick, at)?,
                _ => data,
            };
            tx.execute(
                "INSERT INTO events (run_id, tick, ordinal, kind, standard_kind, span, data_json, sources_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![id, tick, ordinal, kind, std_kind, span, data, sources],
            )?;
        }
        tx.execute("INSERT INTO hashes (run_id, tick, hash) SELECT ?1, tick, hash FROM hashes WHERE run_id = ?2 AND tick <= ?3", params![id, parent, at])?;
        tx.execute(
            "UPDATE runs SET head_seq = ?2, tick = ?3 WHERE id = ?1",
            params![id, kept, at],
        )?;
        Ok(())
    })?;
    Ok(id)
}

/// A `NewRun` that repeats `parent`'s game, build, header, clock, transport and settings (no parent link, no
/// opening rows): the starting point of a fork's `NewRun`, which the caller then adjusts.
pub fn new_run_like(c: &Connection, parent: &str) -> Result<NewRun> {
    c.query_row(
        "SELECT g.id, g.name, b.id, b.fingerprint_json, r.header_json, r.clock, r.transport, r.step_budget, r.turn_cap, r.note_limit, r.budget_shown, r.claims_told, r.goal, r.goal_text, r.lose, r.tick_budget
         FROM runs r JOIN game_builds b ON b.id = r.build_id JOIN games g ON g.id = b.game_id WHERE r.id = ?1",
        [parent],
        |x| {
            Ok(NewRun {
                game_id: x.get(0)?,
                game_name: x.get(1)?,
                build_id: x.get(2)?,
                fingerprint_json: x.get(3)?,
                label: None,
                header_json: x.get(4)?,
                clock: x.get(5)?,
                transport: x.get(6)?,
                parent_run: None,
                parent_tick: None,
                fork_seq: 0,
                ends: Ends { goal: x.get(12)?, goal_text: x.get(13)?, lose: x.get(14)?, tick_budget: x.get(15)? },
                step_budget: x.get(7)?,
                turn_cap: x.get(8)?,
                note_limit: x.get(9)?,
                budget_shown: x.get(10)?,
                claims_told: x.get(11)?,
                step_grain: "call".into(),
                opening_events: vec![],
                opening_hash: None,
            })
        },
    )
    .optional()?
    .with_context(|| format!("no such run {parent}"))
}

/// An `act`'s data as the child holds it: a run that continues past `at` has its `frames` cut to end
/// there, and the `until` it names (a stop that is no longer in the prefix) dropped.
fn cut_act(data: &str, tick: u64, at: u64) -> Result<String> {
    let mut v: serde_json::Value =
        serde_json::from_str(data).context("an act event's data is not JSON")?;
    let frames = v["frames"].as_u64().unwrap_or(0);
    if tick + frames > at {
        v["frames"] = serde_json::Value::from(at - tick);
        if let Some(d) = v.as_object_mut() {
            d.remove("until");
        }
        return Ok(serde_json::to_string(&v)?);
    }
    Ok(data.to_owned())
}

/// Read one run row; `None` when there is no such run.
pub fn read_run(c: &Connection, id: &str) -> Result<Option<RunRow>> {
    Ok(c.query_row(
        "SELECT id, build_id, label, clock, transport, parent_run, parent_tick, fork_seq, step_budget, turn_cap,
                note_limit, budget_shown, claims_told, step_grain, head_seq, tick, closed, end_reason, goal, goal_text, lose, tick_budget
         FROM runs WHERE id = ?1",
        [id],
        |r| {
            Ok(RunRow {
                id: r.get(0)?,
                build_id: r.get(1)?,
                label: r.get(2)?,
                clock: r.get(3)?,
                transport: r.get(4)?,
                parent_run: r.get(5)?,
                parent_tick: r.get(6)?,
                fork_seq: r.get(7)?,
                ends: Ends { goal: r.get(18)?, goal_text: r.get(19)?, lose: r.get(20)?, tick_budget: r.get(21)? },
                step_budget: r.get(8)?,
                turn_cap: r.get(9)?,
                note_limit: r.get(10)?,
                budget_shown: r.get(11)?,
                claims_told: r.get(12)?,
                step_grain: r.get(13)?,
                head_seq: r.get(14)?,
                tick: r.get(15)?,
                closed: r.get(16)?,
                end_reason: r.get(17)?,
            })
        },
    )
    .optional()?)
}

/// The run's own header, as the database holds it (what `new` wrote at line 1 of `trace.jsonl`).
pub fn read_header_json(c: &Connection, id: &str) -> Result<String> {
    c.query_row("SELECT header_json FROM runs WHERE id = ?1", [id], |r| {
        r.get(0)
    })
    .optional()?
    .with_context(|| format!("no such run {id}"))
}

/// The sidecar that names a run directory's row: one line, the 32-hex run id.
pub const RUN_ID_FILE: &str = "run.id";

/// Write `<dir>/run.id`. Never overwrites: a directory belongs to one run.
pub fn write_run_id(dir: &Path, id: &str) -> Result<()> {
    ensure!(is_run_id(id), "run id {id:?} is not 32 lowercase hex");
    let path = dir.join(RUN_ID_FILE);
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .with_context(|| format!("creating {}", path.display()))?;
    std::io::Write::write_all(&mut f, format!("{id}\n").as_bytes())
        .with_context(|| format!("writing {}", path.display()))
}

/// The run id in `<dir>/run.id`. `None` when there is no such file (a legacy directory); a file that does
/// not hold exactly one 32-hex id is an error, never a legacy directory.
pub fn read_run_id(dir: &Path) -> Result<Option<String>> {
    let path = dir.join(RUN_ID_FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    let id = text.strip_suffix('\n').unwrap_or(&text);
    ensure!(
        is_run_id(id),
        "{} is malformed: it must hold one 32-character lowercase hex run id",
        path.display()
    );
    Ok(Some(id.to_owned()))
}

pub(super) fn is_run_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Why a run directory cannot be matched to a row. Typed, so a caller can word its own reply.
#[derive(Debug)]
pub enum RunRefusal {
    /// No `run.id`: a run from before the run store.
    Legacy { dir: std::path::PathBuf },
    /// `run.id` names a run this database does not hold.
    NotInWorkspace {
        dir: std::path::PathBuf,
        id: String,
        workspace: std::path::PathBuf,
    },
}

impl std::fmt::Display for RunRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RunRefusal::Legacy { dir } => write!(
                f,
                "{} has no run.id: it is a run from before the run store, and only read-only commands work on it. Bring it into the store with `playtrace import`",
                dir.display()
            ),
            RunRefusal::NotInWorkspace { dir, id, workspace } => write!(
                f,
                "run {id} ({}) is not in the database in {}; set PLAYTRACE_WORKSPACE to the workspace the run was created in",
                dir.display(),
                workspace.display()
            ),
        }
    }
}

impl std::error::Error for RunRefusal {}

/// The row of the run in `dir`, or a typed `RunRefusal` (inside the `anyhow` error): a legacy directory,
/// or an id this database does not hold. A malformed `run.id` is an ordinary error.
pub fn require_run(c: &Connection, dir: &Path) -> Result<RunRow> {
    let Some(id) = read_run_id(dir)? else {
        ensure!(dir.is_dir(), "no such directory: {}", dir.display());
        return Err(RunRefusal::Legacy {
            dir: dir.to_path_buf(),
        }
        .into());
    };
    match read_run(c, &id)? {
        Some(r) => Ok(r),
        None => {
            let workspace = c
                .path()
                .and_then(|p| Path::new(p).parent())
                .map(Path::to_path_buf)
                .unwrap_or_default();
            Err(RunRefusal::NotInWorkspace {
                dir: dir.to_path_buf(),
                id,
                workspace,
            }
            .into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::open_with;

    fn db() -> (tempfile::TempDir, Connection) {
        let d = tempfile::tempdir().unwrap();
        let c = open_with(
            d.path(),
            std::path::Path::new("/nonexistent-home"),
            rusqlite::version_number(),
        )
        .unwrap();
        (d, c)
    }

    /// Every end reason the code can write is one the schema's CHECK accepts, and the CHECK accepts nothing else (the Python layer compares the same sets:
    /// scripts/stage_c/test_cross_language_constants.py).
    #[test]
    fn every_end_reason_satisfies_the_schemas_check() {
        // the match is exhaustive: a new variant does not compile until it is listed here, and the loop then proves the schema takes it
        fn listed(e: EndReason) -> EndReason {
            match e {
                EndReason::GoalReached
                | EndReason::Lost
                | EndReason::TickBudget
                | EndReason::PlayerStuck
                | EndReason::StepBudget
                | EndReason::Quit
                | EndReason::ClosedByHarness
                | EndReason::AdapterFailed
                | EndReason::TurnCap => e,
            }
        }
        let all = [
            EndReason::GoalReached,
            EndReason::Lost,
            EndReason::TickBudget,
            EndReason::PlayerStuck,
            EndReason::StepBudget,
            EndReason::Quit,
            EndReason::ClosedByHarness,
            EndReason::AdapterFailed,
            EndReason::TurnCap,
        ]
        .map(listed);
        let (_d, mut c) = db();
        for r in all {
            assert_eq!(
                r.as_str().parse::<EndReason>().unwrap(),
                r,
                "as_str and from_str agree"
            );
            let run = create_run(&mut c, &NewRun::default()).unwrap();
            super::super::commit::close_run(&mut c, &run, r)
                .unwrap_or_else(|e| panic!("the schema refused {}: {e:#}", r.as_str()));
            let (closed, reason): (i64, String) = c
                .query_row(
                    "SELECT closed, end_reason FROM runs WHERE id = ?1",
                    [&run],
                    |x| Ok((x.get(0)?, x.get(1)?)),
                )
                .unwrap();
            assert_eq!((closed, reason.as_str()), (1, r.as_str()));
        }
        let run = create_run(&mut c, &NewRun::default()).unwrap();
        assert!(
            c.execute(
                "UPDATE runs SET closed = 1, end_reason = 'carrier_pigeon' WHERE id = ?1",
                [&run]
            )
            .is_err(),
            "a reason the enum does not know is refused by the CHECK"
        );
    }

    #[test]
    fn run_ids_are_32_hex_and_differ() {
        let (_d, mut c) = db();
        let (a, b) = (
            create_run(&mut c, &NewRun::default()).unwrap(),
            create_run(&mut c, &NewRun::default()).unwrap(),
        );
        assert_ne!(a, b);
        assert!(a.len() == 32 && a.bytes().all(|x| x.is_ascii_hexdigit()));
    }

    #[test]
    fn a_build_id_never_changes_fingerprint() {
        let (_d, mut c) = db();
        create_run(
            &mut c,
            &NewRun {
                fingerprint_json: r#"{"a":1,"b":2}"#.into(),
                ..NewRun::default()
            },
        )
        .unwrap();
        // Same content, other spacing and key order: the same build.
        create_run(
            &mut c,
            &NewRun {
                fingerprint_json: r#"{ "b": 2, "a": 1 }"#.into(),
                ..NewRun::default()
            },
        )
        .unwrap();
        let e = create_run(
            &mut c,
            &NewRun {
                fingerprint_json: r#"{"a":9}"#.into(),
                ..NewRun::default()
            },
        )
        .unwrap_err()
        .to_string();
        assert!(e.contains("different fingerprint"), "{e}");
        let e = create_run(
            &mut c,
            &NewRun {
                game_id: "other".into(),
                fingerprint_json: r#"{"a":1,"b":2}"#.into(),
                ..NewRun::default()
            },
        )
        .unwrap_err()
        .to_string();
        assert!(e.contains("already belongs to game"), "{e}");
        // The refused creations left no run behind.
        assert_eq!(
            c.query_row("SELECT count(*) FROM runs", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            2
        );
    }
    fn mock_run(game_id: &str, header_json: String, extra: NewRun) -> NewRun {
        NewRun {
            game_id: game_id.into(),
            game_name: "Mock".into(),
            build_id: "mock-build".into(),
            header_json,
            ..extra
        }
    }

    #[test]
    fn create_run_stores_the_opening_rows() {
        let (_d, mut c) = db();
        let ev = |tick, kind: &str| EventRow {
            tick,
            kind: kind.into(),
            standard_kind: None,
            span: None,
            data: "{}".into(),
            sources: Some(r#"{"a":"authored"}"#.into()),
        };
        let id = create_run(
            &mut c,
            &NewRun {
                opening_events: vec![ev(0, "area"), ev(0, "tune")],
                opening_hash: Some("h0".into()),
                ..NewRun::default()
            },
        )
        .unwrap();
        let rows: Vec<(u64, String, Option<String>)> = c
            .prepare(
                "SELECT ordinal, kind, sources_json FROM events WHERE run_id = ?1 ORDER BY ordinal",
            )
            .unwrap()
            .query_map([&id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(
            rows,
            [
                (0, "area".into(), Some(r#"{"a":"authored"}"#.into())),
                (1, "tune".into(), Some(r#"{"a":"authored"}"#.into()))
            ]
        );
        assert_eq!(
            c.query_row(
                "SELECT hash FROM hashes WHERE run_id = ?1 AND tick = 0",
                [&id],
                |r| r.get::<_, String>(0)
            )
            .unwrap(),
            "h0"
        );
        assert_eq!(read_run(&c, &id).unwrap().unwrap().head_seq, 0);
        // An opening row that is not at tick 0, or is a run_end, refuses the whole creation.
        for bad in [ev(3, "area"), ev(0, "run_end")] {
            assert!(
                create_run(
                    &mut c,
                    &NewRun {
                        opening_events: vec![bad],
                        ..NewRun::default()
                    }
                )
                .is_err()
            );
        }
        assert_eq!(
            c.query_row("SELECT count(*) FROM runs", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            1
        );
    }

    /// A run's note limit is at most 4000 characters: the schema refuses more (one notebook line cannot grow without bound).
    #[test]
    fn the_note_limit_has_an_upper_bound_in_the_schema() {
        let (_d, mut c) = db();
        assert!(
            create_run(
                &mut c,
                &NewRun {
                    note_limit: 4000,
                    ..NewRun::default()
                }
            )
            .is_ok()
        );
        assert!(
            create_run(
                &mut c,
                &NewRun {
                    note_limit: 4001,
                    ..NewRun::default()
                }
            )
            .is_err()
        );
        assert!(
            create_run(
                &mut c,
                &NewRun {
                    note_limit: 0,
                    ..NewRun::default()
                }
            )
            .is_err()
        );
    }

    #[test]
    fn run_id_sidecar_refusals() {
        let (d, mut c) = db();
        let id = create_run(&mut c, &NewRun::default()).unwrap();
        let dir = d.path().join("run");
        std::fs::create_dir(&dir).unwrap();

        // No file: a legacy directory, which require_run refuses with a typed error that names `playtrace import`.
        assert_eq!(read_run_id(&dir).unwrap(), None);
        let e = require_run(&c, &dir).unwrap_err();
        assert!(
            matches!(
                e.downcast_ref::<RunRefusal>(),
                Some(RunRefusal::Legacy { .. })
            ),
            "{e:#}"
        );
        assert!(e.to_string().contains("playtrace import"), "{e}");

        // A file naming a run this database lacks: typed, names the workspace searched and the variable.
        write_run_id(&dir, &"ab".repeat(16)).unwrap();
        assert_eq!(
            read_run_id(&dir).unwrap().as_deref(),
            Some("ab".repeat(16).as_str())
        );
        let e = require_run(&c, &dir).unwrap_err();
        let Some(RunRefusal::NotInWorkspace {
            id: got, workspace, ..
        }) = e.downcast_ref::<RunRefusal>()
        else {
            panic!("{e:#}")
        };
        assert_eq!(got, &"ab".repeat(16));
        assert_eq!(workspace, &d.path().canonicalize().unwrap());
        assert!(
            e.to_string().contains("PLAYTRACE_WORKSPACE")
                && e.to_string()
                    .contains(d.path().canonicalize().unwrap().to_str().unwrap()),
            "{e}"
        );

        // It never overwrites, and the right id finds the row.
        assert!(write_run_id(&dir, &id).is_err());
        std::fs::remove_file(dir.join(RUN_ID_FILE)).unwrap();
        write_run_id(&dir, &id).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join(RUN_ID_FILE)).unwrap(),
            format!("{id}\n")
        );
        assert_eq!(require_run(&c, &dir).unwrap().id, id);
        assert!(write_run_id(&d.path().join("other"), "short").is_err());

        // A malformed file is an error of its own, never a legacy directory.
        for bad in [
            "",
            "\n",
            "abc\n",
            &format!("{}\n", id.to_uppercase()),
            &format!("{id}\n{id}\n"),
            &format!("{id} \n"),
            &format!(" {id}\n"),
            &"g".repeat(32),
        ] {
            std::fs::write(dir.join(RUN_ID_FILE), bad).unwrap();
            let e = read_run_id(&dir).unwrap_err();
            assert!(e.to_string().contains("malformed"), "{bad:?}: {e}");
            assert!(
                require_run(&c, &dir)
                    .unwrap_err()
                    .downcast_ref::<RunRefusal>()
                    .is_none(),
                "{bad:?}"
            );
        }
        // The id without its final newline is accepted.
        std::fs::write(dir.join(RUN_ID_FILE), &id).unwrap();
        assert_eq!(read_run_id(&dir).unwrap().as_deref(), Some(id.as_str()));
    }

    /// The fork rows, checked against what today's `playtrace fork` writes for the same parent and tick:
    /// at the start, inside an input, on an input boundary, on a step boundary, inside a step and at the end.
    #[test]
    fn fork_copies_up_to_the_checkpoint() {
        use super::super::export::{project_run, read_export};
        use super::super::real_run::{game, import, played};
        let (d, mut c) = db();
        let game = game(&d.path().join("game"));
        let parent_dir = played(&game);
        // Steps: [0,20), [20,77) (two inputs: 45 ticks and 12), [77,86).
        let parent = import(&mut c, &parent_dir, &[1, 2, 1]);
        let before = read_export(&c, &parent).unwrap();

        for (at, kept_steps) in [
            (0u64, 0u64),
            (1, 1),
            (19, 1),
            (20, 1),
            (21, 2),
            (65, 2),
            (70, 2),
            (77, 2),
            (80, 3),
            (86, 3),
        ] {
            let out = d.path().join(format!("today{at}"));
            crate::fork::legacy_cut(&parent_dir, at, &out).unwrap();
            let header = std::fs::read_to_string(out.join("trace.jsonl"))
                .unwrap()
                .lines()
                .next()
                .unwrap()
                .to_owned();
            let child = fork_run(
                &mut c,
                &parent,
                at,
                &mock_run("mock", header, NewRun::default()),
            )
            .unwrap();

            let mine = d.path().join(format!("mine{at}"));
            std::fs::create_dir(&mine).unwrap();
            project_run(&c, &child, &mine).unwrap();
            for n in ["inputs.jsonl", "trace.jsonl"] {
                assert_eq!(
                    std::fs::read_to_string(mine.join(n)).unwrap(),
                    std::fs::read_to_string(out.join(n)).unwrap(),
                    "at {at}: {n}"
                );
            }
            // Today's fork also hashes the cut tick when the parent had no hash there; the store cannot, the next engine holder does.
            let (mine_h, today_h) = (
                std::fs::read_to_string(mine.join("hashes.jsonl")).unwrap(),
                std::fs::read_to_string(out.join("hashes.jsonl")).unwrap(),
            );
            let extra = today_h.lines().count() - mine_h.lines().count();
            assert!(
                today_h.starts_with(&mine_h) && extra <= 1,
                "at {at}: {mine_h} vs {today_h}"
            );
            if extra == 1 {
                assert!(
                    today_h
                        .lines()
                        .last()
                        .unwrap()
                        .starts_with(&format!(r#"{{"tick":{at},"#)),
                    "at {at}"
                );
            }

            let r = read_run(&c, &child).unwrap().unwrap();
            assert_eq!(
                (
                    r.parent_run.as_deref(),
                    r.parent_tick,
                    r.fork_seq,
                    r.head_seq,
                    r.tick,
                    r.closed,
                    r.end_reason
                ),
                (
                    Some(parent.as_str()),
                    Some(at),
                    kept_steps,
                    kept_steps,
                    at,
                    false,
                    None
                ),
                "at {at}"
            );
            let ends: Vec<(u64, u64)> = c
                .prepare("SELECT tick_before, tick_after FROM steps WHERE run_id = ?1 ORDER BY seq")
                .unwrap()
                .query_map([&child], |x| Ok((x.get(0)?, x.get(1)?)))
                .unwrap()
                .map(Result::unwrap)
                .collect();
            // The inherited steps tile [0, at): a step cut in half ends at the cut.
            assert_eq!(
                ends.last().map(|e| e.1),
                (kept_steps > 0).then_some(at),
                "at {at}"
            );
            assert!(ends.windows(2).all(|w| w[0].1 == w[1].0), "{ends:?}");
            // Inherited steps carry no wall times: the child's wall.jsonl would hold its own steps only.
            assert!(!mine.join("wall.jsonl").exists(), "at {at}");
            // No observation is copied, and a step cut at the fork keeps no dropped inputs.
            assert_eq!(
                c.query_row(
                    "SELECT count(*) FROM observations WHERE run_id = ?1",
                    [&child],
                    |x| x.get::<_, i64>(0)
                )
                .unwrap(),
                0,
                "at {at}"
            );
        }
        // The parent is untouched.
        assert_eq!(read_export(&c, &parent).unwrap(), before);
        // Past the end, an unknown parent, and a caller naming the parent itself are refused, leaving no run behind.
        let n = c
            .query_row("SELECT count(*) FROM runs", [], |r| r.get::<_, i64>(0))
            .unwrap();
        assert!(
            fork_run(&mut c, &parent, 87, &NewRun::default())
                .unwrap_err()
                .to_string()
                .contains("past the end")
        );
        assert!(
            fork_run(&mut c, &"0".repeat(32), 0, &NewRun::default())
                .unwrap_err()
                .to_string()
                .contains("no such run")
        );
        assert!(
            fork_run(
                &mut c,
                &parent,
                0,
                &NewRun {
                    fork_seq: 1,
                    ..NewRun::default()
                }
            )
            .is_err()
        );
        assert_eq!(
            c.query_row("SELECT count(*) FROM runs", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            n
        );
    }

    #[test]
    fn fork_child_is_open_and_counts_only_played_steps() {
        use super::super::counts::{episodes, run_counts};
        use super::super::export::read_export;
        use super::super::testkit::{ev, new_run, step};
        let (_d, mut c) = db();
        // A closed parent of three steps (ticks 10, 10, 10) with a death at tick 15 and a budget of its own.
        let parent = new_run(
            &mut c,
            NewRun {
                step_budget: Some(3),
                turn_cap: Some(9),
                ..NewRun::default()
            },
        );
        let t = step(&mut c, &parent, 0, 0, 10, vec![]);
        let t = step(&mut c, &parent, 1, t, 10, vec![ev(15, Some("fail"))]);
        step(&mut c, &parent, 2, t, 10, vec![]);
        assert!(
            read_run(&c, &parent).unwrap().unwrap().closed,
            "the budget closed the parent"
        );
        let parent_counts = run_counts(&c, &parent).unwrap();

        // Fork at tick 20 (the end of step 2) with a budget of two played steps.
        let child = fork_run(
            &mut c,
            &parent,
            20,
            &NewRun {
                header_json: super::super::testkit::HEADER.into(),
                step_budget: Some(2),
                turn_cap: None,
                ..NewRun::default()
            },
        )
        .unwrap();
        let r = read_run(&c, &child).unwrap().unwrap();
        assert_eq!(
            (
                r.closed,
                r.end_reason,
                r.fork_seq,
                r.head_seq,
                r.tick,
                r.step_budget,
                r.turn_cap
            ),
            (false, None, 2, 2, 20, Some(2), None)
        );
        // Nothing played yet: the inherited death at tick 15 and step 1-2 are not the child's.
        assert_eq!(episodes(&c, &child).unwrap(), []);
        assert!(
            run_counts(&c, &child)
                .unwrap_err()
                .to_string()
                .contains("still open")
        );

        let t = step(&mut c, &child, 2, 20, 5, vec![ev(22, Some("fail"))]);
        step(&mut c, &child, 3, t, 7, vec![]);
        let n = run_counts(&c, &child).unwrap();
        assert_eq!(
            (n.steps, n.ticks, n.deaths, n.first_death_step, n.end_reason),
            (2, 12, 1, Some(1), EndReason::StepBudget)
        );
        // The child's export holds the inherited ticks (replayable from tick 0); the parent is unchanged.
        let e = read_export(&c, &child).unwrap();
        let inputs = &e.files[1].1;
        assert_eq!(String::from_utf8_lossy(inputs).lines().count(), 4);
        assert_eq!(run_counts(&c, &parent).unwrap(), parent_counts);

        // A fork of a fork inherits everything the middle run held, including what it inherited.
        let grand = fork_run(
            &mut c,
            &child,
            20,
            &NewRun {
                header_json: super::super::testkit::HEADER.into(),
                ..NewRun::default()
            },
        )
        .unwrap();
        let g = read_run(&c, &grand).unwrap().unwrap();
        assert_eq!(
            (
                g.parent_run.as_deref(),
                g.parent_tick,
                g.fork_seq,
                g.tick,
                g.closed
            ),
            (Some(child.as_str()), Some(20), 2, 20, false)
        );
    }
}
