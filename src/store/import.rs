//! Bring a legacy run directory (one with no `run.id`, recorded before the run store) into the store.
//!
//! The legacy directory is only read, never changed. `read_legacy` parses its files (the one reader of legacy
//! files for the store; `real_run` in the tests uses it too) and `insert_legacy` inserts the run and all its steps in ONE
//! write transaction. The CLI side (`gruesight import`: the verifying replay and the new run directory) is `crate::import`.
//!
//! **A legacy input is a step** (`step_grain = 'input'`): one step per line of `inputs.jsonl`, action text
//! `hold <buttons> <ticks>` or `wait <ticks>`. A record goes to the step whose ticks hold it:
//! - a game event at tick t > 0 goes to the input with start < t <= end; at tick 0 it is an opening event;
//! - `act`, `decision`, `goal` and `check_failed` rows go to the input with start <= t < end (they ride with the
//!   step that follows them); one at the run's last tick goes to the last input;
//! - a hash at tick t > 0 goes to the input with start < t <= end; the tick-0 hash is the opening hash;
//! - the wall stamp of an input (matched by its start tick) gives its step's wall times and invocation.
//!
//! A record that fits no step is refused, naming its line in `trace.jsonl`; the store's checks are not relaxed.
//! `run_end` closes the run (`quit` -> `quit`, `adapter_error` -> `adapter_failed`); a run without one is closed
//! `closed_by_harness`. If the last tick has no hash, the import takes it from the verifying replay's engine.

use anyhow::{Context, Result, bail, ensure};
use rusqlite::params;
use std::path::Path;

use super::commit::{EventRow, InputRow, StepOutcome, StepWall, apply, checkpoint, close_in};
use super::runs::{EndReason, NewRun, create_run_in};
use crate::protocol::{
    CoreKind, EndReason as FileEnd, EventKind, HashRecord, Header, InputRecord, TraceRecord,
    WallStamp,
};
use crate::run::{HASHES, INPUTS, Invocation, TRACE, WALL, read_jsonl};

/// One legacy input as a step.
#[derive(Debug, Clone)]
pub struct LegacyStep {
    pub input: InputRow,
    pub events: Vec<EventRow>,
    pub hashes: Vec<(u64, String)>,
    pub wall: StepWall,
}

/// A legacy directory read into rows.
#[derive(Debug, Clone)]
pub struct LegacyRun {
    pub header: Header,
    pub opening: Vec<EventRow>,
    pub hash0: String,
    pub steps: Vec<LegacyStep>,
    pub end: Option<FileEnd>,
}

impl LegacyRun {
    pub fn ticks(&self) -> u64 {
        self.steps
            .last()
            .map_or(0, |s| s.input.start_tick + s.input.ticks)
    }
}

/// The action text of one input, in the current grammar.
pub fn action_text(buttons: &[String], ticks: u64) -> String {
    if buttons.is_empty() {
        format!("wait {ticks}")
    } else {
        format!("hold {} {ticks}", buttons.join(" "))
    }
}

/// The step whose ticks hold tick `t`: with `end_side` the input with start < t <= end, else start <= t < end
/// (a record at the very last tick then goes to the last input).
fn find(steps: &[LegacyStep], total: u64, t: u64, end_side: bool) -> Option<usize> {
    let k = steps.partition_point(|s| {
        if end_side {
            s.input.start_tick + s.input.ticks < t
        } else {
            s.input.start_tick + s.input.ticks <= t
        }
    });
    if k < steps.len() {
        Some(k)
    } else if !end_side && t == total && k > 0 {
        Some(k - 1)
    } else {
        None
    }
}

/// Read `trace.jsonl`, `inputs.jsonl`, `hashes.jsonl` and `wall.jsonl` of a legacy directory (see the module doc).
pub fn read_legacy(dir: &Path) -> Result<LegacyRun> {
    let trace: Vec<TraceRecord> = read_jsonl(&dir.join(TRACE))?;
    let inputs: Vec<InputRecord> = read_jsonl(&dir.join(INPUTS))?;
    let hashes: Vec<HashRecord> = read_jsonl(&dir.join(HASHES))?;
    let wall: Vec<WallStamp> = if dir.join(WALL).exists() {
        read_jsonl(&dir.join(WALL))?
    } else {
        vec![]
    };
    let mut records = trace.into_iter();
    let Some(TraceRecord::Header(header)) = records.next() else {
        bail!("{}: first line is not a header", dir.join(TRACE).display())
    };

    let mut steps: Vec<LegacyStep> = vec![];
    let mut at = 0u64;
    for (n, i) in inputs.iter().enumerate() {
        ensure!(
            i.frames > 0,
            "{}: input {} has 0 ticks",
            dir.join(INPUTS).display(),
            n + 1
        );
        let ticks = u64::from(i.frames);
        let stamp = wall.iter().find(|w| w.tick == at);
        let wall = stamp.map_or(StepWall::default(), |w| StepWall {
            start: w.wall_start.clone(),
            end: w.wall_end.clone(),
            invocation: (w.command.is_some() || w.agent_session.is_some()).then(|| Invocation {
                command: w.command.clone(),
                agent_session: w.agent_session.clone(),
                tool_use_id: None,
            }),
            session: None,
        });
        steps.push(LegacyStep {
            input: InputRow {
                start_tick: at,
                ticks,
                buttons: serde_json::to_string(&i.buttons)?,
            },
            events: vec![],
            hashes: vec![],
            wall,
        });
        at += ticks;
    }
    let total = at;
    let (mut opening, mut end) = (vec![], None);
    for (n, r) in records.enumerate() {
        let line = n + 2;
        let TraceRecord::Event(e) = r else {
            bail!("{} line {line}: a second header", dir.join(TRACE).display())
        };
        let where_ = || {
            format!(
                "{} line {line} ({} at tick {})",
                dir.join(TRACE).display(),
                match &e.kind {
                    EventKind::Core(k) => k.name(),
                    EventKind::Game(g) => g.as_str(),
                },
                e.tick
            )
        };
        ensure!(end.is_none(), "{}: a record after the run_end", where_());
        let row = crate::run_store::event_row(&header, &e)?;
        match &e.kind {
            EventKind::Core(CoreKind::RunEnd) => {
                end = Some(
                    serde_json::from_value::<crate::protocol::RunEndData>(e.data.clone())
                        .with_context(|| format!("{}: the run_end data", where_()))?
                        .reason,
                )
            }
            EventKind::Game(_) if e.tick == 0 => opening.push(row),
            EventKind::Game(_) => {
                let k = find(&steps, total, e.tick, true).with_context(|| {
                    format!(
                        "{}: no input holds this tick (the inputs end at tick {total})",
                        where_()
                    )
                })?;
                steps[k].events.push(row)
            }
            EventKind::Core(_) => {
                let k = find(&steps, total, e.tick, false).with_context(|| {
                    format!(
                        "{}: no input holds this tick (the inputs end at tick {total})",
                        where_()
                    )
                })?;
                steps[k].events.push(row)
            }
        }
    }
    let hash0 = match hashes.first() {
        Some(h) if h.tick == 0 => h.hash.clone(),
        _ => bail!(
            "{}: the first hash is not at tick 0",
            dir.join(HASHES).display()
        ),
    };
    for h in &hashes[1..] {
        let k = find(&steps, total, h.tick, true).with_context(|| {
            format!(
                "{}: the hash at tick {} lies past the inputs (they end at tick {total})",
                dir.join(HASHES).display(),
                h.tick
            )
        })?;
        steps[k].hashes.push((h.tick, h.hash.clone()));
    }
    Ok(LegacyRun {
        header,
        opening,
        hash0,
        steps,
        end,
    })
}

/// What the store records for a legacy `run_end` reason; a run with none is closed by the harness.
pub fn end_reason(end: Option<FileEnd>) -> EndReason {
    match end {
        Some(FileEnd::Quit) => EndReason::Quit,
        Some(FileEnd::AdapterError) => EndReason::AdapterFailed,
        Some(FileEnd::GoalReached) => EndReason::GoalReached,
        Some(FileEnd::Lost) => EndReason::Lost,
        Some(FileEnd::TickBudget) => EndReason::TickBudget,
        Some(FileEnd::PlayerStuck) => EndReason::PlayerStuck,
        Some(FileEnd::StepBudget) => EndReason::StepBudget,
        Some(FileEnd::TurnCap) => EndReason::TurnCap,
        Some(FileEnd::ClosedByHarness) | None => EndReason::ClosedByHarness,
    }
}

/// The runs already in the database that are this legacy run: `input`-grain runs with the same header and every one of
/// the legacy file's hashes (the header and the hashes identify a run). `(run id, label)`.
pub fn find_imported(
    c: &rusqlite::Connection,
    l: &LegacyRun,
    header_json: &str,
) -> Result<Vec<(String, String)>> {
    let mut stmt = c.prepare("SELECT id, coalesce(label, '') FROM runs WHERE header_json = ?1 AND step_grain = 'input' AND tick = ?2 ORDER BY rowid")?;
    let same: Vec<(String, String)> = stmt
        .query_map(params![header_json, l.ticks()], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let mut own = vec![(0u64, l.hash0.clone())];
    own.extend(l.steps.iter().flat_map(|s| s.hashes.iter().cloned()));
    let mut q = c.prepare("SELECT 1 FROM hashes WHERE run_id = ?1 AND tick = ?2 AND hash = ?3")?;
    let mut found = vec![];
    for (id, label) in same {
        let mut all = true;
        for (t, h) in &own {
            all &= q.exists(params![id, t, h])?;
        }
        if all {
            found.push((id, label));
        }
    }
    Ok(found)
}

/// The run row, all its steps and its close, in ONE write transaction. `last_hash` is the hash of the last tick
/// when the legacy file has none. With `refuse_duplicate`, a run already imported from the same legacy record is refused (the caller has looked
/// already; this repeats the check inside the transaction). Returns the run id.
pub fn insert_legacy(
    c: &mut rusqlite::Connection,
    l: &LegacyRun,
    new: &NewRun,
    last_hash: Option<String>,
    refuse_duplicate: bool,
) -> Result<String> {
    let id = super::write_tx(c, |tx| {
        if refuse_duplicate
            && let Some((other, _)) = find_imported(tx, l, &new.header_json)?.first()
        {
            bail!("this legacy run is already imported as run {other}");
        }
        let id = create_run_in(tx, new)?;
        let n = l.steps.len();
        for (k, s) in l.steps.iter().enumerate() {
            let mut hashes = s.hashes.clone();
            if k + 1 == n
                && let Some(h) = &last_hash
            {
                hashes.push((l.ticks(), h.clone()));
            }
            let o = StepOutcome {
                inputs: vec![s.input.clone()],
                events: s.events.clone(),
                hashes,
                tick_after: s.input.start_tick + s.input.ticks,
                text: String::new(),
                dropped_inputs: 0,
                skills: vec![],
            };
            let buttons: Vec<String> = serde_json::from_str(&s.input.buttons)?;
            apply(
                tx,
                &id,
                k as u64,
                &action_text(&buttons, s.input.ticks),
                &s.wall,
                &o,
            )
            .map_err(|e| {
                e.context(format!(
                    "legacy input {} (tick {})",
                    k + 1,
                    s.input.start_tick
                ))
            })?;
        }
        close_in(tx, &id, end_reason(l.end))?;
        Ok(id)
    })?;
    checkpoint(c);
    Ok(id)
}
