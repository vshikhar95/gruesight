//! The step commit path: a step is applied at most once, and lands whole or not at all.
//!
//! The daemon's order on a `step` request is `lookup` (a saved receipt wins, even on a closed run),
//! then the closed check, then the head check. `commit_step` repeats the last two itself and returns
//! them as typed errors; the guard triggers in the schema are only the backstop.
//!
//! After any `commit_step` error the caller rolls back (already done here), then calls `lookup`
//! in a fresh read: `Saved` means the step landed after all, `Free` means the engine has moved on
//! without the store and the daemon closes the run with `adapter_failed`.

use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use std::time::Duration;

use super::runs::{EndReason, RunRow, read_run};
use super::{BUSY_TIMEOUT_MS, write_tx};
use crate::run::Invocation;
use crate::until::Until;

/// One input the engine ran: `buttons` is the adapter's JSON text, stored verbatim.
#[derive(Debug, Clone, PartialEq)]
pub struct InputRow {
    pub start_tick: u64,
    pub ticks: u64,
    pub buttons: String,
}

/// One trace row: a game event, or one of the core rows `act`, `decision`, `goal` (never `run_end`:
/// a closed run's export derives that). `data` and `sources` are JSON text, stored verbatim.
#[derive(Debug, Clone, PartialEq)]
pub struct EventRow {
    pub tick: u64,
    pub kind: String,
    pub standard_kind: Option<String>,
    pub span: Option<String>,
    pub data: String,
    /// The adapter's per-field provenance (`protocol::Sources` as JSON); `None` when it reported none.
    pub sources: Option<String>,
}

/// The wall-clock facts of one step, as `wall.jsonl` records them. An empty start or end is stored as NULL
/// (an imported legacy step with no `wall.jsonl` line).
#[derive(Debug, Clone, Default)]
pub struct StepWall {
    /// RFC 3339, millisecond precision.
    pub start: String,
    pub end: String,
    /// Who drove the step (`command`, `agent_session`); `None` when unknown.
    pub invocation: Option<Invocation>,
    /// The player session that made the step (`player_sessions.n`); `None` when none was recorded.
    pub session: Option<u64>,
}

#[cfg(test)]
impl StepWall {
    pub fn new(start: &str, end: &str) -> StepWall {
        StepWall {
            start: start.into(),
            end: end.into(),
            invocation: None,
            session: None,
        }
    }
}

/// Everything one step produced. Inputs must tile `[tick_before, tick_after)` in order.
#[derive(Debug, Clone, PartialEq)]
pub struct StepOutcome {
    pub inputs: Vec<InputRow>,
    pub events: Vec<EventRow>,
    pub hashes: Vec<(u64, String)>,
    pub tick_after: u64,
    /// The observation the player gets.
    pub text: String,
    /// Inputs not run because a death stopped the step. Stored in `steps.dropped_inputs`.
    pub dropped_inputs: u32,
    /// The skill calls the step ran, stored in its transaction.
    pub skills: Vec<super::sessions::SkillCall>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Receipt {
    pub seq: u64,
    /// Normalised; lets a restarted front end recognise a retry.
    pub action: String,
    pub tick_before: u64,
    pub tick_after: u64,
    pub text: String,
    /// True when this step is the run's last and the run is closed (the budget step, or a later close).
    pub closed: bool,
    pub end_reason: Option<EndReason>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Lookup {
    Saved(Receipt),
    HeadMoved { head: u64, at_next: Receipt },
    Free,
}

/// Why a write was refused. The daemon matches on this; it never parses a message.
#[derive(Debug)]
pub enum CommitError {
    /// The run is closed: reply `run_closed`.
    RunClosed,
    /// The run's head is not the prior sequence the caller expected: reply `stale_sequence`.
    StaleSequence { head: u64 },
    /// The outcome breaks a contract (a gap in the ticks, two different hashes at one tick, an unknown run).
    Invalid(String),
    /// The database failed: the commit may or may not have landed, so look the step up.
    Database(anyhow::Error),
}

impl std::fmt::Display for CommitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CommitError::RunClosed => write!(f, "run_closed: the run is closed"),
            CommitError::StaleSequence { head } => {
                write!(f, "stale_sequence: the run's head is {head}")
            }
            CommitError::Invalid(m) => write!(f, "invalid step outcome: {m}"),
            CommitError::Database(e) => write!(f, "database error: {e:#}"),
        }
    }
}

impl std::error::Error for CommitError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            CommitError::Database(e) => Some(e.as_ref()),
            _ => None,
        }
    }
}

fn invalid(m: impl Into<String>) -> anyhow::Error {
    CommitError::Invalid(m.into()).into()
}

/// Typed errors raised inside a `write_tx` closure travel as `anyhow` and come back here.
fn typed<T>(r: Result<T>) -> Result<T, CommitError> {
    r.map_err(|e| {
        e.downcast::<CommitError>()
            .unwrap_or_else(CommitError::Database)
    })
}

/// Segments split on `;`, tokens on whitespace, empty segments dropped. The first token of each
/// segment (the verb) is lower-cased; everything else (buttons, `k=v` values) is kept verbatim.
pub fn normalise_action(raw: &str) -> String {
    raw.split(';')
        .filter_map(|seg| {
            let mut t = seg.split_whitespace();
            let verb = t.next()?.to_lowercase();
            Some(
                std::iter::once(verb)
                    .chain(t.map(str::to_owned))
                    .collect::<Vec<_>>()
                    .join(" "),
            )
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// The receipt of step `seq` (and the run's head), as the store has it; `None` when there is no such step.
pub fn receipt_at(c: &Connection, run: &str, seq: u64) -> Result<Option<(u64, Receipt)>> {
    Ok(c.query_row(
        "SELECT s.action, s.tick_before, s.tick_after, o.text, r.head_seq, r.closed, r.end_reason
             FROM steps s
             JOIN runs r ON r.id = s.run_id
             JOIN observations o ON o.run_id = s.run_id AND o.step_seq = s.seq
             WHERE s.run_id = ?1 AND s.seq = ?2",
        params![run, seq],
        |r| {
            let head: u64 = r.get(4)?;
            let last_and_closed = seq == head && r.get::<_, bool>(5)?;
            Ok((
                head,
                Receipt {
                    seq,
                    action: r.get(0)?,
                    tick_before: r.get(1)?,
                    tick_after: r.get(2)?,
                    text: r.get(3)?,
                    closed: last_and_closed,
                    end_reason: if last_and_closed { r.get(6)? } else { None },
                },
            ))
        },
    )
    .optional()?)
}

/// What the store holds at `prior_seq + 1`, compared with `action` (normalised here).
pub fn lookup(c: &Connection, run: &str, prior_seq: u64, action: &str) -> Result<Lookup> {
    let action = normalise_action(action);
    let seq = prior_seq
        .checked_add(1)
        .context("prior sequence is u64::MAX: there is no next step to look up")?;
    // A fork's inherited steps (seq <= fork_seq) were played by its parent's player: this run holds no receipt for them,
    // so they are never `Saved`. The answer is `Free`, and the caller's head check then says `stale_sequence`.
    let r = read_run(c, run)?.with_context(|| format!("no such run {run}"))?;
    if seq <= r.fork_seq {
        return Ok(Lookup::Free);
    }
    match receipt_at(c, run, seq)? {
        Some((_, rc)) if rc.action == action => Ok(Lookup::Saved(rc)),
        Some((head, at_next)) => Ok(Lookup::HeadMoved { head, at_next }),
        None => {
            ensure!(read_run(c, run)?.is_some(), "no such run {run}");
            Ok(Lookup::Free)
        }
    }
}

/// Commit one step: step, inputs, events, hashes, observation and the run's new head in one
/// `BEGIN IMMEDIATE` transaction. When the step meets the run's goal or losing event, or uses up its ticks or
/// steps, the same transaction closes the run with that reason (`ending`).
pub fn commit_step(
    c: &mut Connection,
    run: &str,
    prior_seq: u64,
    action: &str,
    wall: StepWall,
    o: StepOutcome,
) -> Result<Receipt, CommitError> {
    let action = normalise_action(action);
    let receipt = typed(write_tx(c, |tx| {
        apply(tx, run, prior_seq, &action, &wall, &o)
    }))?;
    if receipt.closed {
        checkpoint(c);
    }
    Ok(receipt)
}

pub(super) fn apply(
    tx: &Transaction,
    run: &str,
    prior_seq: u64,
    action: &str,
    wall: &StepWall,
    o: &StepOutcome,
) -> Result<Receipt> {
    let r = read_run(tx, run)?.ok_or_else(|| invalid(format!("no such run {run}")))?;
    if r.closed {
        return Err(CommitError::RunClosed.into());
    }
    if r.head_seq != prior_seq {
        return Err(CommitError::StaleSequence { head: r.head_seq }.into());
    }
    let (seq, tick_before) = (prior_seq + 1, r.tick);
    let range = tick_before..=o.tick_after;

    // Inputs tile [tick_before, tick_after): in order, no gap, no overlap, none empty.
    let mut at = tick_before;
    for i in &o.inputs {
        if i.ticks == 0 || i.start_tick != at {
            return Err(invalid(format!(
                "inputs must tile from tick {tick_before}: input at {} of {} ticks, expected start {at}",
                i.start_tick, i.ticks
            )));
        }
        at += i.ticks;
    }
    if at != o.tick_after {
        return Err(invalid(format!(
            "inputs end at tick {at} but the step says tick_after {}",
            o.tick_after
        )));
    }

    // Every event and hash happened during this step, so its tick lies in [tick_before, tick_after].
    for e in &o.events {
        if e.kind == "run_end" {
            return Err(invalid(
                "run_end is never stored as an event: closing the run records it",
            ));
        }
        if let Some(src) = &e.sources
            && serde_json::from_str::<crate::protocol::Sources>(src).is_err()
        {
            return Err(invalid(format!(
                "sources of event {:?} at tick {} are not a map of field to source",
                e.kind, e.tick
            )));
        }
        if !range.contains(&e.tick) {
            return Err(invalid(format!(
                "event {:?} at tick {} lies outside the step's ticks {tick_before}..={}",
                e.kind, e.tick, o.tick_after
            )));
        }
    }
    for (tick, _) in &o.hashes {
        if !range.contains(tick) {
            return Err(invalid(format!(
                "hash at tick {tick} lies outside the step's ticks {tick_before}..={}",
                o.tick_after
            )));
        }
    }

    tx.execute(
        "INSERT INTO steps (run_id, seq, action, tick_before, tick_after, wall_start, wall_end, dropped_inputs, invocation_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![run, seq, action, tick_before, o.tick_after, Some(&wall.start).filter(|s| !s.is_empty()), Some(&wall.end).filter(|s| !s.is_empty()), o.dropped_inputs, wall.invocation.as_ref().map(serde_json::to_string).transpose()?],
    )?;
    for i in &o.inputs {
        tx.execute(
            "INSERT INTO inputs (run_id, start_tick, ticks, buttons_json, step_seq) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![run, i.start_tick, i.ticks, i.buttons, seq],
        )?;
    }
    for e in &o.events {
        // The writer assigns the ordinal within a tick.
        let ordinal: u64 = tx.query_row(
            "SELECT coalesce(max(ordinal) + 1, 0) FROM events WHERE run_id = ?1 AND tick = ?2",
            params![run, e.tick],
            |r| r.get(0),
        )?;
        tx.execute(
            "INSERT INTO events (run_id, tick, ordinal, kind, standard_kind, span, data_json, sources_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![run, e.tick, ordinal, e.kind, e.standard_kind, e.span, e.data, e.sources],
        )?;
    }
    for (tick, hash) in &o.hashes {
        let have: Option<String> = tx
            .query_row(
                "SELECT hash FROM hashes WHERE run_id = ?1 AND tick = ?2",
                params![run, tick],
                |r| r.get(0),
            )
            .optional()?;
        match have {
            Some(h) if h == *hash => {}
            Some(h) => {
                return Err(invalid(format!(
                    "hash at tick {tick} is {hash}, but {h} is already stored"
                )));
            }
            None => {
                tx.execute(
                    "INSERT INTO hashes (run_id, tick, hash) VALUES (?1, ?2, ?3)",
                    params![run, tick, hash],
                )?;
            }
        }
    }
    insert_observation(tx, run, Some(seq), o.tick_after, &o.text)?;
    if let Some(session) = wall.session {
        tx.execute(
            "INSERT INTO step_sessions (run_id, seq, session) VALUES (?1, ?2, ?3)",
            params![run, seq, session],
        )?;
    }
    for (idx, call) in o.skills.iter().enumerate() {
        super::sessions::insert_skill_call(tx, run, Some(seq), idx as u64, wall.session, call)?;
    }

    let n = tx.execute(
        "UPDATE runs SET head_seq = ?1, tick = ?2 WHERE id = ?3 AND head_seq = ?4",
        params![seq, o.tick_after, run, prior_seq],
    )?;
    if n != 1 {
        // Cannot be reached: BEGIN IMMEDIATE holds the write lock from before `read_run` above, so no other
        // writer can move the head between that read and this UPDATE. It stays as a defensive check that
        // guards against a change to write_tx (a deferred transaction) or a trigger that rewrites head_seq,
        // either of which would otherwise let two steps claim one sequence number silently.
        return Err(CommitError::StaleSequence {
            head: read_run(tx, run)?.map_or(0, |r| r.head_seq),
        }
        .into());
    }

    let end_reason = ending(&r, seq, o)?;
    if let Some(why) = end_reason {
        tx.execute(
            "UPDATE runs SET closed = 1, end_reason = ?2 WHERE id = ?1 AND closed = 0",
            params![run, why],
        )?;
    }
    Ok(Receipt {
        seq,
        action: action.to_owned(),
        tick_before,
        tick_after: o.tick_after,
        text: o.text.clone(),
        closed: end_reason.is_some(),
        end_reason,
    })
}

/// Whether this step ends the run, by the run's own settings. The engine stops on the first tick that ends a run (`Run::drive`),
/// so what one step meets, it met on one tick: a loss there beats the goal, and either beats a limit.
fn ending(r: &RunRow, seq: u64, o: &StepOutcome) -> Result<Option<EndReason>> {
    let met = |cond: &Option<String>| -> Result<bool> {
        let Some(c) = cond.as_deref().map(Until::split).transpose()? else {
            return Ok(false);
        };
        Ok(o.events.iter().any(|e| {
            c.matches_row(
                &e.kind,
                e.standard_kind.as_deref(),
                &serde_json::from_str(&e.data).unwrap_or_default(),
            )
        }))
    };
    Ok(if met(&r.ends.lose)? {
        Some(EndReason::Lost)
    } else if met(&r.ends.goal)? {
        Some(EndReason::GoalReached)
    } else if r
        .ends
        .tick_budget
        .is_some_and(|b| o.tick_after.saturating_sub(r.parent_tick.unwrap_or(0)) >= b)
    {
        Some(EndReason::TickBudget)
    } else if r
        .step_budget
        .is_some_and(|b| seq.saturating_sub(r.fork_seq) >= b)
    {
        Some(EndReason::StepBudget)
    } else {
        None
    })
}

fn insert_observation(
    tx: &Transaction,
    run: &str,
    step_seq: Option<u64>,
    tick: u64,
    text: &str,
) -> Result<()> {
    let n: u64 = tx.query_row(
        "SELECT coalesce(max(n), 0) + 1 FROM observations WHERE run_id = ?1",
        [run],
        |r| r.get(0),
    )?;
    tx.execute(
        "INSERT INTO observations (run_id, n, step_seq, tick, text, sha256, view_format) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)",
        params![run, n, step_seq, tick, text, crate::notebook::sha_hex(text.as_bytes())],
    )?;
    Ok(())
}

/// A `look`: the observation in its own short transaction. It never moves the head. `tick` must
/// be the run's current tick.
pub fn record_look(
    c: &mut Connection,
    run: &str,
    tick: u64,
    text: &str,
) -> Result<(), CommitError> {
    typed(write_tx(c, |tx| {
        let r = read_run(tx, run)?.ok_or_else(|| invalid(format!("no such run {run}")))?;
        if r.closed {
            return Err(CommitError::RunClosed.into());
        }
        if r.tick != tick {
            return Err(invalid(format!(
                "look at tick {tick}, but the run is at tick {}",
                r.tick
            )));
        }
        insert_observation(tx, run, None, tick, text)
    }))
}

/// Store the state hash of an open run's current tick, with no step: the engine holder's record of a tick
/// no step ends at (the cut tick of a fork). The same tick may be hashed again only with the same hash.
pub fn record_hash(c: &mut Connection, run: &str, tick: u64, hash: &str) -> Result<()> {
    write_tx(c, |tx| {
        let r = read_run(tx, run)?.with_context(|| format!("no such run {run}"))?;
        ensure!(!r.closed, "run {run} is closed");
        ensure!(
            r.tick == tick,
            "hash for tick {tick}, but the run is at tick {}",
            r.tick
        );
        let have: Option<String> = tx
            .query_row(
                "SELECT hash FROM hashes WHERE run_id = ?1 AND tick = ?2",
                params![run, tick],
                |x| x.get(0),
            )
            .optional()?;
        match have {
            Some(h) => ensure!(
                h == hash,
                "hash at tick {tick} is {hash}, but {h} is already stored"
            ),
            None => {
                tx.execute(
                    "INSERT INTO hashes (run_id, tick, hash) VALUES (?1, ?2, ?3)",
                    params![run, tick, hash],
                )?;
            }
        }
        Ok(())
    })
}

/// Close an open run with `reason` inside the caller's write transaction: the one place a run is closed.
/// `false` when it was already closed.
pub(super) fn close_in(tx: &Transaction, run: &str, reason: EndReason) -> Result<bool> {
    let n = tx.execute(
        "UPDATE runs SET closed = 1, end_reason = ?2 WHERE id = ?1 AND closed = 0",
        params![run, reason],
    )?;
    if n == 0 {
        ensure!(read_run(tx, run)?.is_some(), "no such run {run}");
    }
    Ok(n == 1)
}

/// Close an open run with `reason`, then checkpoint the log. `false` when it was already closed.
pub fn close_run(c: &mut Connection, run: &str, reason: EndReason) -> Result<bool> {
    let closed = write_tx(c, |tx| close_in(tx, run, reason))
        .with_context(|| format!("closing run {run} with {}", reason.as_str()))?;
    if closed {
        checkpoint(c);
    }
    Ok(closed)
}

/// `wal_checkpoint(TRUNCATE)`, so a closed run's file is self-contained. Best effort: the close is
/// already durable, and a busy database (a reader holds the log) is retried briefly, then skipped.
pub(super) fn checkpoint(c: &Connection) {
    let _ = c.busy_timeout(Duration::from_millis(100));
    for _ in 0..5 {
        // The first column is 1 when the checkpoint could not complete because of a lock.
        if matches!(
            c.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r
                .get::<_, i64>(0)),
            Ok(0)
        ) {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = c.busy_timeout(Duration::from_millis(BUSY_TIMEOUT_MS));
}

#[cfg(test)]
mod tests {
    use super::super::runs::{NewRun, create_run};
    use super::super::{open_with, runs::read_run};
    use super::*;
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, Ordering};

    fn open_in(dir: &Path) -> Connection {
        open_with(
            dir,
            Path::new("/nonexistent-home"),
            rusqlite::version_number(),
        )
        .unwrap()
    }

    fn db_with(r: NewRun) -> (tempfile::TempDir, Connection, String) {
        let d = tempfile::tempdir().unwrap();
        let mut c = open_in(d.path());
        let id = create_run(&mut c, &r).unwrap();
        (d, c, id)
    }

    fn db() -> (tempfile::TempDir, Connection, String) {
        db_with(NewRun::default())
    }

    fn wall() -> StepWall {
        StepWall::new("2026-11-30T10:00:00.000Z", "2026-11-30T10:00:00.250Z")
    }

    /// A step that runs one input per entry of `ticks`, starting at `from`.
    fn out(from: u64, ticks: &[u64]) -> StepOutcome {
        let mut at = from;
        let inputs = ticks
            .iter()
            .map(|&t| {
                let i = InputRow {
                    start_tick: at,
                    ticks: t,
                    buttons: r#"["right"]"#.into(),
                };
                at += t;
                i
            })
            .collect();
        StepOutcome {
            inputs,
            events: vec![],
            hashes: vec![],
            tick_after: at,
            text: format!("at tick {at}"),
            dropped_inputs: 0,
            skills: vec![],
        }
    }

    fn commit(
        c: &mut Connection,
        run: &str,
        prior: u64,
        action: &str,
        o: StepOutcome,
    ) -> Result<Receipt, CommitError> {
        commit_step(c, run, prior, action, wall(), o)
    }

    /// steps, inputs, events, hashes, observations
    fn rows(c: &Connection) -> [i64; 5] {
        ["steps", "inputs", "events", "hashes", "observations"].map(|t| {
            c.query_row(&format!("SELECT count(*) FROM {t}"), [], |r| r.get(0))
                .unwrap()
        })
    }

    fn head(c: &Connection, run: &str) -> (u64, u64) {
        let r = read_run(c, run).unwrap().unwrap();
        (r.head_seq, r.tick)
    }

    #[test]
    fn step_is_all_or_nothing() {
        let (_d, mut c, run) = db();
        let mut o = out(0, &[3]);
        o.events.push(EventRow {
            tick: 2,
            kind: "k".into(),
            standard_kind: None,
            span: None,
            data: "{}".into(),
            sources: None,
        });
        o.hashes.push((3, "h".into()));
        c.commit_hook(Some(|| true)).unwrap(); // true = roll back
        let e = commit(&mut c, &run, 0, "tap right", o.clone()).unwrap_err();
        assert!(matches!(e, CommitError::Database(_)), "{e}");
        assert_eq!(rows(&c), [0; 5]);
        assert_eq!(head(&c, &run), (0, 0));
        // The hook was the only thing wrong.
        c.commit_hook(None::<fn() -> bool>).unwrap();
        commit(&mut c, &run, 0, "tap right", o).unwrap();
        assert_eq!(rows(&c), [1, 1, 1, 1, 1]);
    }

    #[test]
    fn ticks_outside_the_step_are_refused() {
        let (_d, mut c, run) = db();
        commit(&mut c, &run, 0, "tap right", out(0, &[3])).unwrap();
        let before = rows(&c);
        let ev = |tick| EventRow {
            tick,
            kind: "k".into(),
            standard_kind: None,
            span: None,
            data: "{}".into(),
            sources: None,
        };
        for (what, o) in [
            (
                "event before",
                StepOutcome {
                    events: vec![ev(2)],
                    ..out(3, &[2])
                },
            ),
            (
                "event after",
                StepOutcome {
                    events: vec![ev(6)],
                    ..out(3, &[2])
                },
            ),
            (
                "hash before",
                StepOutcome {
                    hashes: vec![(2, "h".into())],
                    ..out(3, &[2])
                },
            ),
            (
                "hash after",
                StepOutcome {
                    hashes: vec![(6, "h".into())],
                    ..out(3, &[2])
                },
            ),
        ] {
            let e = commit(&mut c, &run, 1, "tap right", o).unwrap_err();
            assert!(matches!(e, CommitError::Invalid(_)), "{what}: {e}");
            assert_eq!((rows(&c), head(&c, &run)), (before, (1, 3)), "{what}");
        }
        // Both ends are inside the range.
        let both = StepOutcome {
            events: vec![ev(3), ev(5)],
            hashes: vec![(3, "a".into()), (5, "b".into())],
            ..out(3, &[2])
        };
        commit(&mut c, &run, 1, "tap right", both).unwrap();
    }

    #[test]
    fn dropped_inputs_are_stored() {
        let (_d, mut c, run) = db();
        commit(&mut c, &run, 0, "tap right", out(0, &[2])).unwrap();
        commit(
            &mut c,
            &run,
            1,
            "tap right; wait 5",
            StepOutcome {
                dropped_inputs: 2,
                ..out(2, &[1])
            },
        )
        .unwrap();
        let d: Vec<u32> = c
            .prepare("SELECT dropped_inputs FROM steps ORDER BY seq")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(d, [0, 2]);
    }

    #[test]
    fn rolled_back_budget_step_leaves_run_open() {
        let (_d, mut c, run) = budget_run(1);
        c.commit_hook(Some(|| true)).unwrap();
        let e = commit(&mut c, &run, 0, "tap right", out(0, &[2])).unwrap_err();
        assert!(matches!(e, CommitError::Database(_)), "{e}");
        let r = read_run(&c, &run).unwrap().unwrap();
        assert_eq!(
            (r.closed, r.end_reason, r.head_seq, r.tick),
            (false, None, 0, 0)
        );
        assert_eq!(rows(&c), [0; 5]);
        c.commit_hook(None::<fn() -> bool>).unwrap();
        assert!(
            commit(&mut c, &run, 0, "tap right", out(0, &[2]))
                .unwrap()
                .closed
        );
    }

    #[test]
    fn wal_failure_after_budget_step_looks_up_closed() {
        static FIRED: AtomicBool = AtomicBool::new(false);
        let (_d, mut c, run) = budget_run(1);
        c.wal_hook(Some(|_: &mut rusqlite::hooks::Wal, _| {
            if FIRED.swap(true, Ordering::SeqCst) {
                Ok(())
            } else {
                Err(rusqlite::Error::SqliteFailure(
                    rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_IOERR),
                    None,
                ))
            }
        }))
        .unwrap();
        assert!(matches!(
            commit(&mut c, &run, 0, "tap right", out(0, &[2])),
            Err(CommitError::Database(_))
        ));
        let want = Receipt {
            seq: 1,
            action: "tap right".into(),
            tick_before: 0,
            tick_after: 2,
            text: "at tick 2".into(),
            closed: true,
            end_reason: Some(EndReason::StepBudget),
        };
        assert_eq!(
            lookup(&c, &run, 0, "tap right").unwrap(),
            Lookup::Saved(want)
        );
    }

    #[test]
    fn end_reason_text_round_trips_and_unknown_is_refused() {
        for r in [
            EndReason::StepBudget,
            EndReason::Quit,
            EndReason::ClosedByHarness,
            EndReason::AdapterFailed,
            EndReason::TurnCap,
        ] {
            assert_eq!(r.as_str().parse::<EndReason>().unwrap(), r);
        }
        assert!("bogus".parse::<EndReason>().is_err());
        assert!("Quit".parse::<EndReason>().is_err());
    }

    #[test]
    fn lookup_at_max_sequence_is_an_error() {
        let (_d, c, run) = db();
        let e = lookup(&c, &run, u64::MAX, "tap right")
            .unwrap_err()
            .to_string();
        assert!(e.contains("u64::MAX"), "{e}");
    }

    #[test]
    fn retry_returns_saved_receipt() {
        static FIRED: AtomicBool = AtomicBool::new(false);
        let (_d, mut c, run) = db();
        // Fail once, after the commit is durable: the reply is lost, the step is not.
        c.wal_hook(Some(|_: &mut rusqlite::hooks::Wal, _| {
            if FIRED.swap(true, Ordering::SeqCst) {
                Ok(())
            } else {
                Err(rusqlite::Error::SqliteFailure(
                    rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_IOERR),
                    None,
                ))
            }
        }))
        .unwrap();
        let first = commit(&mut c, &run, 0, "tap right", out(0, &[3]));
        assert!(matches!(first, Err(CommitError::Database(_))), "{first:?}");
        let want = Receipt {
            seq: 1,
            action: "tap right".into(),
            tick_before: 0,
            tick_after: 3,
            text: "at tick 3".into(),
            closed: false,
            end_reason: None,
        };
        assert_eq!(
            lookup(&c, &run, 0, "tap right").unwrap(),
            Lookup::Saved(want)
        );
        assert_eq!(head(&c, &run), (1, 3));
        // Re-sending to commit_step is refused, not applied twice.
        let again = commit(&mut c, &run, 0, "tap right", out(0, &[3]));
        assert!(
            matches!(again, Err(CommitError::StaleSequence { head: 1 })),
            "{again:?}"
        );
        assert_eq!(rows(&c), [1, 1, 0, 0, 1]);
    }

    #[test]
    fn same_prior_race_returns_one_receipt() {
        let (d, mut c1, run) = db();
        let mut c2 = open_in(d.path());
        let barrier = std::sync::Barrier::new(2);
        let (r1, r2) = std::thread::scope(|s| {
            let a = s.spawn(|| {
                barrier.wait();
                commit(&mut c1, &run, 0, "tap right", out(0, &[3]))
            });
            let b = s.spawn(|| {
                barrier.wait();
                commit(&mut c2, &run, 0, "tap right", out(0, &[3]))
            });
            (a.join().unwrap(), b.join().unwrap())
        });
        let (won, lost) = match (&r1, &r2) {
            (Ok(w), Err(l)) | (Err(l), Ok(w)) => (w.clone(), l),
            other => panic!("exactly one commit must win: {other:?}"),
        };
        assert!(
            matches!(lost, CommitError::StaleSequence { head: 1 }),
            "{lost}"
        );
        assert_eq!(rows(&c1), [1, 1, 0, 0, 1]);
        for c in [&c1, &c2] {
            assert_eq!(
                lookup(c, &run, 0, "tap right").unwrap(),
                Lookup::Saved(won.clone())
            );
        }
    }

    #[test]
    fn other_action_at_same_prior_reports_head_moved() {
        let (_d, mut c, run) = db();
        let first = commit(&mut c, &run, 0, "tap right", out(0, &[3])).unwrap();
        match lookup(&c, &run, 0, "tap left").unwrap() {
            Lookup::HeadMoved { head, at_next } => assert_eq!((head, at_next), (1, first)),
            other => panic!("{other:?}"),
        }
        assert_eq!(lookup(&c, &run, 1, "tap left").unwrap(), Lookup::Free);
        assert!(
            lookup(&c, "0".repeat(32).as_str(), 0, "tap left").is_err(),
            "an unknown run is an error, not Free"
        );
    }

    #[test]
    fn commit_error_then_free_closes_run() {
        let (_d, mut c, run) = db();
        c.commit_hook(Some(|| true)).unwrap();
        assert!(commit(&mut c, &run, 0, "tap right", out(0, &[3])).is_err());
        assert_eq!(lookup(&c, &run, 0, "tap right").unwrap(), Lookup::Free);
        c.commit_hook(None::<fn() -> bool>).unwrap();
        assert!(close_run(&mut c, &run, EndReason::AdapterFailed).unwrap());
        let r = read_run(&c, &run).unwrap().unwrap();
        assert_eq!(
            (r.closed, r.end_reason),
            (true, Some(EndReason::AdapterFailed))
        );
        assert!(matches!(
            commit(&mut c, &run, 0, "tap right", out(0, &[3])),
            Err(CommitError::RunClosed)
        ));
        assert_eq!(rows(&c), [0; 5]);
    }

    #[test]
    fn stale_sequence_is_refused() {
        let (_d, mut c, run) = db();
        assert!(matches!(
            commit(&mut c, &run, 3, "tap right", out(0, &[3])),
            Err(CommitError::StaleSequence { head: 0 })
        ));
        assert_eq!(rows(&c), [0; 5]);
        commit(&mut c, &run, 0, "tap right", out(0, &[3])).unwrap();
        let before = rows(&c);
        assert!(matches!(
            commit(&mut c, &run, 0, "tap left", out(3, &[2])),
            Err(CommitError::StaleSequence { head: 1 })
        ));
        assert!(matches!(
            commit(&mut c, &run, 2, "tap left", out(3, &[2])),
            Err(CommitError::StaleSequence { head: 1 })
        ));
        assert_eq!((rows(&c), head(&c, &run)), (before, (1, 3)));
    }

    #[test]
    fn sequence_and_ticks_are_contiguous() {
        let (_d, mut c, run) = db();
        commit(&mut c, &run, 0, "tap right; wait 2", out(0, &[3, 2])).unwrap();
        let before = rows(&c);
        let mut wrong_end = out(5, &[2]);
        wrong_end.tick_after = 8;
        let mut empty_input = out(5, &[2]);
        empty_input.inputs.push(InputRow {
            start_tick: 7,
            ticks: 0,
            buttons: "[]".into(),
        });
        for (what, bad) in [
            ("gap", out(6, &[2])),
            ("overlap", out(4, &[2])),
            ("tick_after", wrong_end),
            ("zero-tick input", empty_input),
            (
                "inputs but no ticks",
                StepOutcome {
                    tick_after: 5,
                    ..out(5, &[2])
                },
            ),
        ] {
            let e = commit(&mut c, &run, 1, "tap right", bad).unwrap_err();
            assert!(matches!(e, CommitError::Invalid(_)), "{what}: {e}");
            assert_eq!((rows(&c), head(&c, &run)), (before, (1, 5)), "{what}");
        }
        commit(&mut c, &run, 1, "tap right", out(5, &[2])).unwrap();
        commit(&mut c, &run, 2, "wait 1", out(7, &[1])).unwrap();
        let steps: Vec<(u64, u64, u64)> = c
            .prepare("SELECT seq, tick_before, tick_after FROM steps ORDER BY seq")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(steps, [(1, 0, 5), (2, 5, 7), (3, 7, 8)]);
        let inputs: Vec<(u64, u64, u64)> = c
            .prepare("SELECT start_tick, ticks, step_seq FROM inputs ORDER BY start_tick")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(inputs, [(0, 3, 1), (3, 2, 1), (5, 2, 2), (7, 1, 3)]);
    }

    #[test]
    fn zero_tick_step_commits() {
        let (_d, mut c, run) = db();
        let ev = |tick| EventRow {
            tick,
            kind: "k".into(),
            standard_kind: Some("success".into()),
            span: Some("phase:a".into()),
            data: "{}".into(),
            sources: None,
        };
        for prior in 0..2 {
            let mut o = out(0, &[]);
            o.events.push(ev(0));
            o.hashes.push((0, "h0".into())); // the same hash at the same tick, twice: allowed
            let r = commit(&mut c, &run, prior, "wait 0", o).unwrap();
            assert_eq!((r.seq, r.tick_before, r.tick_after), (prior + 1, 0, 0));
        }
        assert_eq!(rows(&c), [2, 0, 2, 1, 2]);
        let ords: Vec<u64> = c
            .prepare("SELECT ordinal FROM events ORDER BY ordinal")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(ords, [0, 1]);
        // A different hash at a tick that has one is refused, and nothing of that step stays.
        let mut o = out(0, &[]);
        o.hashes.push((0, "other".into()));
        assert!(matches!(
            commit(&mut c, &run, 2, "x", o),
            Err(CommitError::Invalid(_))
        ));
        assert_eq!(rows(&c), [2, 0, 2, 1, 2]);
        commit(&mut c, &run, 2, "tap right", out(0, &[4])).unwrap();
        assert_eq!(head(&c, &run), (3, 4));
    }

    #[test]
    fn data_and_buttons_round_trip_verbatim() {
        let (_d, mut c, run) = db();
        let data = r#"{"b": 1,  "ö":[1.0, 2e3], "z":null}"#;
        let buttons = r#"[ "Right" , "A" ]"#;
        let mut o = out(0, &[2]);
        o.inputs[0].buttons = buttons.into();
        o.events.push(EventRow {
            tick: 1,
            kind: "k".into(),
            standard_kind: None,
            span: Some("dialogue:12".into()),
            data: data.into(),
            sources: None,
        });
        commit(&mut c, &run, 0, "hold Right 2", o).unwrap();
        let (b, d, s): (String, String, Option<String>) = c
            .query_row(
                "SELECT (SELECT buttons_json FROM inputs), data_json, span FROM events",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(
            (b.as_str(), d.as_str(), s.as_deref()),
            (buttons, data, Some("dialogue:12"))
        );
        let w: (String, String) = c
            .query_row("SELECT wall_start, wall_end FROM steps", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!(w, (wall().start, wall().end));
    }

    #[test]
    fn reads_make_no_step() {
        let (_d, mut c, run) = db();
        record_look(&mut c, &run, 0, "start").unwrap();
        commit(&mut c, &run, 0, "tap right", out(0, &[3])).unwrap();
        record_look(&mut c, &run, 3, "again").unwrap();
        assert!(matches!(
            record_look(&mut c, &run, 2, "wrong tick"),
            Err(CommitError::Invalid(_))
        ));
        assert_eq!(head(&c, &run), (1, 3));
        let obs: Vec<(u64, Option<u64>)> = c
            .prepare("SELECT n, step_seq FROM observations ORDER BY n")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(obs, [(1, None), (2, Some(1)), (3, None)]);
        assert_eq!(rows(&c)[0], 1);
    }

    #[test]
    fn resend_with_other_spacing_applies_once() {
        let (_d, mut c, run) = db();
        let r = commit(&mut c, &run, 0, "Tap  right ;  WAIT 3;;", out(0, &[1, 3])).unwrap();
        assert_eq!(r.action, "tap right; wait 3");
        assert_eq!(
            lookup(&c, &run, 0, " tap right;wait   3").unwrap(),
            Lookup::Saved(r)
        );
        assert!(commit(&mut c, &run, 0, "tap right;wait 3", out(0, &[1, 3])).is_err());
        assert_eq!(rows(&c)[0], 1);
    }

    #[test]
    fn button_case_is_kept() {
        assert_eq!(
            normalise_action("TAP Right;  Hold A  Up=Fast 3"),
            "tap Right; hold A Up=Fast 3"
        );
        assert_eq!(normalise_action(" ; ;"), "");
        let (_d, mut c, run) = db();
        commit(&mut c, &run, 0, "tap RIGHT", out(0, &[1])).unwrap();
        assert!(
            matches!(
                lookup(&c, &run, 0, "tap right").unwrap(),
                Lookup::HeadMoved { .. }
            ),
            "buttons are never case-folded"
        );
        assert!(matches!(
            lookup(&c, &run, 0, "TAP RIGHT").unwrap(),
            Lookup::Saved(_)
        ));
    }

    fn budget_run(budget: u64) -> (tempfile::TempDir, Connection, String) {
        db_with(NewRun {
            step_budget: Some(budget),
            ..NewRun::default()
        })
    }

    #[test]
    fn budget_step_closes_run() {
        let (_d, mut c, run) = budget_run(2);
        assert!(
            !commit(&mut c, &run, 0, "tap right", out(0, &[1]))
                .unwrap()
                .closed
        );
        let last = commit(&mut c, &run, 1, "tap right", out(1, &[1])).unwrap();
        assert_eq!(
            (last.closed, last.end_reason),
            (true, Some(EndReason::StepBudget))
        );
        let r = read_run(&c, &run).unwrap().unwrap();
        assert_eq!(
            (r.closed, r.end_reason, r.head_seq),
            (true, Some(EndReason::StepBudget), 2)
        );
    }

    #[test]
    fn budget_counts_played_steps_only() {
        let (_d, mut c, run) = db_with(NewRun {
            step_budget: Some(2),
            fork_seq: 2,
            ..NewRun::default()
        });
        // A fork that inherited two steps: only the steps it plays count.
        c.execute("UPDATE runs SET head_seq = 2", []).unwrap();
        assert!(
            !commit(&mut c, &run, 2, "tap right", out(0, &[1]))
                .unwrap()
                .closed
        );
        assert!(
            commit(&mut c, &run, 3, "tap right", out(1, &[1]))
                .unwrap()
                .closed
        );
    }

    #[test]
    fn retry_of_budget_step_returns_receipt() {
        let (_d, mut c, run) = budget_run(1);
        let last = commit(&mut c, &run, 0, "tap right", out(0, &[2])).unwrap();
        assert!(last.closed);
        // The daemon looks up first, so the resend gets the receipt even though the run is closed.
        assert_eq!(
            lookup(&c, &run, 0, "tap  right").unwrap(),
            Lookup::Saved(last)
        );
        assert!(matches!(
            commit(&mut c, &run, 0, "tap right", out(0, &[2])),
            Err(CommitError::RunClosed)
        ));
        assert_eq!(rows(&c)[0], 1);
    }

    #[test]
    fn restart_keeps_run_closed() {
        let (d, mut c, run) = budget_run(1);
        commit(&mut c, &run, 0, "tap right", out(0, &[2])).unwrap();
        drop(c);
        let mut c = open_in(d.path());
        let r = read_run(&c, &run).unwrap().unwrap();
        assert_eq!(
            (r.closed, r.end_reason),
            (true, Some(EndReason::StepBudget))
        );
        assert!(matches!(
            commit(&mut c, &run, 1, "tap right", out(2, &[1])),
            Err(CommitError::RunClosed)
        ));
        assert!(!close_run(&mut c, &run, EndReason::Quit).unwrap());
        assert_eq!(
            read_run(&c, &run).unwrap().unwrap().end_reason,
            Some(EndReason::StepBudget)
        );
    }

    #[test]
    fn closed_run_is_immutable() {
        let (_d, mut c, run) = db();
        commit(&mut c, &run, 0, "tap right", out(0, &[2])).unwrap();
        assert!(close_run(&mut c, &run, EndReason::Quit).unwrap());
        assert!(
            !close_run(&mut c, &run, EndReason::TurnCap).unwrap(),
            "already closed: false, reason unchanged"
        );
        assert!(matches!(
            commit(&mut c, &run, 1, "tap right", out(2, &[1])),
            Err(CommitError::RunClosed)
        ));
        assert!(matches!(
            record_look(&mut c, &run, 2, "x"),
            Err(CommitError::RunClosed)
        ));
        assert!(close_run(&mut c, "0".repeat(32).as_str(), EndReason::Quit).is_err());
        // The trigger is the backstop for anything that skips the checks above.
        let e = c.execute("INSERT INTO steps (run_id, seq, action, tick_before, tick_after) VALUES (?1, 2, 'x', 2, 2)", [&run]).unwrap_err().to_string();
        assert!(e.contains("closed_run_is_immutable"), "{e}");
        assert_eq!(
            (rows(&c), read_run(&c, &run).unwrap().unwrap().end_reason),
            ([1, 1, 0, 0, 1], Some(EndReason::Quit))
        );
    }

    #[test]
    fn sources_and_invocation_are_stored_and_bad_rows_refused() {
        let (_d, mut c, run) = db();
        let mut o = out(0, &[2]);
        let sources = r#"{"place":"authored"}"#;
        o.events.push(EventRow {
            tick: 1,
            kind: "area".into(),
            standard_kind: None,
            span: None,
            data: "{}".into(),
            sources: Some(sources.into()),
        });
        o.events.push(EventRow {
            tick: 1,
            kind: "coin".into(),
            standard_kind: None,
            span: None,
            data: "{}".into(),
            sources: None,
        });
        let inv = Invocation {
            command: Some("gruesight act r".into()),
            agent_session: Some("s".into()),
            tool_use_id: None,
        };
        commit_step(
            &mut c,
            &run,
            0,
            "hold right 2",
            StepWall {
                invocation: Some(inv),
                ..wall()
            },
            o,
        )
        .unwrap();
        let got: Vec<Option<String>> = c
            .prepare("SELECT sources_json FROM events ORDER BY ordinal")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(got, [Some(sources.to_string()), None]);
        let inv: String = c
            .query_row("SELECT invocation_json FROM steps", [], |r| r.get(0))
            .unwrap();
        assert_eq!(inv, r#"{"command":"gruesight act r","agent_session":"s"}"#);
        // No invocation is NULL, not "{}".
        commit(&mut c, &run, 1, "hold right 1", out(2, &[1])).unwrap();
        let none: Option<String> = c
            .query_row("SELECT invocation_json FROM steps WHERE seq = 2", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(none, None);

        // run_end is derived, never stored; sources must be a map of field to source.
        let before = rows(&c);
        for (what, kind, src) in [
            ("run_end", "run_end", None),
            ("sources not a map", "k", Some("[1]")),
            ("unknown source name", "k", Some(r#"{"a":"guessed"}"#)),
        ] {
            let mut o = out(3, &[1]);
            o.events.push(EventRow {
                tick: 3,
                kind: kind.into(),
                standard_kind: None,
                span: None,
                data: "{}".into(),
                sources: src.map(str::to_owned),
            });
            let e = commit(&mut c, &run, 2, "hold right 1", o).unwrap_err();
            assert!(matches!(e, CommitError::Invalid(_)), "{what}: {e}");
            assert_eq!(rows(&c), before, "{what}");
        }
    }

    #[test]
    fn input_needs_no_step() {
        let (_d, mut c, run) = db();
        write_tx(&mut c, |tx| Ok(tx.execute("INSERT INTO inputs (run_id, start_tick, ticks, buttons_json, step_seq) VALUES (?1, 0, 5, '[\"A\"]', NULL)", [&run])?)).unwrap();
        assert_eq!(rows(&c)[1], 1);
    }

    #[test]
    fn record_hash_refusals() {
        let (_d, mut c, run) = db();
        commit(&mut c, &run, 0, "hold right 5", out(0, &[5])).unwrap();
        // Stored once; the same hash again is accepted, a different one at that tick is refused.
        record_hash(&mut c, &run, 5, "aa").unwrap();
        record_hash(&mut c, &run, 5, "aa").unwrap();
        let e = record_hash(&mut c, &run, 5, "bb").unwrap_err().to_string();
        assert!(e.contains("already stored"), "{e}");
        // Only the run's current tick can be hashed this way.
        let e = record_hash(&mut c, &run, 4, "cc").unwrap_err().to_string();
        assert!(e.contains("the run is at tick 5"), "{e}");
        // A closed run takes no rows.
        assert!(close_run(&mut c, &run, EndReason::Quit).unwrap());
        let before = rows(&c);
        let e = record_hash(&mut c, &run, 5, "aa").unwrap_err().to_string();
        assert!(e.contains("is closed"), "{e}");
        assert_eq!(rows(&c), before);
    }
}
