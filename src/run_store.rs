//! The run path on the workspace database: who may hold a run's engine, how a call becomes one step row, and how
//! the run directory is rebuilt from the database.
//!
//! May depend on `store`, `run` and `config`. Engine-free workspace operations (`locate`, `close_command`, `workspace_check`) are in `workspace.rs`.
//!
//! The database is the record; the run directory is a projection of it (`store::export::project_run`). The
//! rules, in the words of the design (D1-D3, D9) and the controller rulings W1-W8:
//!
//! - **One acquire** (`Run::acquire`). Everything that holds a stored run's engine (a one-shot `act`, `session`,
//!   `autoplay`, the daemon) takes the run lock (`<workspace>/locks/<run id>.lock`), checks the directory's
//!   `run.id` against the database, rebuilds the directory from the database, then replays it into a live
//!   engine. A new run (`Run::create`) is the same thing for a run that did not exist yet.
//! - **Append, commit, reply.** While a call runs, `Run` appends to the directory's files as ever (the
//!   observation is built from them) and collects every appended record in the store link's *pending outcome*.
//!   `Run::commit_call` then commits the whole call as one step row (`store::commit_step`); only after that does
//!   a caller show anything. Reads (`look`, `help`, `hash`, `layout`) append nothing and commit no step.
//! - **Recovery is one action**: `rebuild_projection` rewrites `inputs.jsonl`, `trace.jsonl`, `hashes.jsonl` and
//!   `wall.jsonl` whole from the database. It runs on every acquire and after any call that did not commit.
//! - **Uncommitted records are loud.** Dropping or finishing a `Run` that still holds pending records is a bug at
//!   some call site: `finish` returns an error, and dropping panics under `debug_assertions` (an error exit
//!   otherwise). Code that really means to drop them says so with `discard_pending(reason)`.
//!
//! Failpoints (`PLAYTRACE_FAILPOINT`, debug builds only; the macro expands to nothing in a release build):
//! `after_append_before_commit` aborts the process once a call's records are appended and not yet committed;
//! `commit_error` makes the commit fail before anything is written; `commit_error_after_commit` makes it fail
//! after it landed (the store's lookup then answers from the saved step); `close_error` makes closing a run
//! fail (`close_failed_error` makes the `adapter_failed` close fail; `rebuild_error_after_close` makes the directory rebuild after a close fail) (a `quit` or a `close` that the store refuses); `abort_after_commit` aborts the process once the commit has
//! landed and before anything is answered (a daemon killed with the reply unsent); `slow_before_fence` and `slow_after_fence` sleep 6 s
//! around the step deadline's fence (before it the kill wins, after it the commit wins).

use crate::config::Game;
use crate::protocol::*;
use crate::run::Run;
use crate::store::commit::{CommitError, EventRow, InputRow, Lookup, Receipt, StepOutcome, StepWall};
use crate::store::lock::RunLock;
use crate::store::runs::{EndReason, Ends, NewRun, RunRefusal};
use crate::until::Until;
use anyhow::{Context, Result, anyhow, bail, ensure};
use rusqlite::Connection;
use std::path::Path;
use std::time::Duration;

/// How long a one-shot call waits for another holder of the run before `run_busy` (as the old `run.lock` did).
pub const LOCK_WAIT: Duration = Duration::from_secs(60);

/// A failpoint, compiled only under `debug_assertions` (see the module doc).
macro_rules! failpoint {
    ($name:literal, $then:expr) => {
        #[cfg(debug_assertions)]
        {
            if std::env::var("PLAYTRACE_FAILPOINT").as_deref() == Ok($name) {
                $then
            }
        }
    };
}

/// Everything one call has appended to the run directory and not yet committed.
#[derive(Default)]
pub(crate) struct Pending {
    pub inputs: Vec<InputRow>,
    pub events: Vec<EventRow>,
    pub hashes: Vec<(u64, String)>,
    /// Inputs a death dropped from the end of the call.
    pub dropped: u32,
    pub wall_start: Option<String>,
    pub wall_end: Option<String>,
}

impl Pending {
    fn is_empty(&self) -> bool {
        self.inputs.is_empty() && self.events.is_empty() && self.hashes.is_empty()
    }
}

/// The engine holder's link to the database: the connection, the run's id, its lock and what is committed.
pub(crate) struct Store {
    conn: Connection,
    id: String,
    _lock: RunLock,
    /// The run's head and tick as the database has them.
    head_seq: u64,
    tick: u64,
    pub pending: Pending,
    /// The receipt of the latest step this holder committed (or found already committed), for the daemon's reply.
    pub last_receipt: Option<Receipt>,
    /// Files were appended since the last commit or rebuild.
    pub dirty: bool,
    /// The engine is ahead of the database (a call failed after stepping): it must not step again.
    stale: bool,
    /// What ends this run inside the game.
    pub ends: Endings,
}

/// The run row's `goal`, `lose` and `tick_budget`, ready for the engine to stop on.
#[derive(Default)]
pub(crate) struct Endings {
    pub events: Vec<Until>,
    /// The tick the run may not pass.
    pub last_tick: Option<u64>,
}

impl Endings {
    /// Refuses a goal or losing event the game cannot report. `from`: the tick the run's own play starts at (a fork's cut).
    pub fn of(ends: &Ends, hello: &Hello, from: u64) -> Result<Endings> {
        ensure!(ends.goal.is_some() || ends.goal_text.is_none(), "store.goal_text needs store.goal, the event the game reports when it is reached");
        let mut events = vec![];
        for (key, c) in [("goal", &ends.goal), ("lose", &ends.lose)] {
            if let Some(c) = c {
                let u = Until::parse(c, hello).with_context(|| format!("store.{key} = {c:?}"))?;
                ensure!(!u.mapped.is_empty() || hello.event_kinds.iter().any(|k| k.kind == u.kind), "store.{key} = {c:?}: this game never reports a `{}` event", u.kind);
                events.push(u);
            }
        }
        Ok(Endings { events, last_tick: ends.tick_budget.map(|b| from.saturating_add(b)) })
    }
}

impl Store {
    pub fn new(conn: Connection, id: String, lock: RunLock, head_seq: u64, tick: u64, ends: Endings) -> Store {
        Store { conn, id, _lock: lock, head_seq, tick, pending: Pending::default(), last_receipt: None, dirty: false, stale: false, ends }
    }
}

/// The game kinds the header maps to the standard kind `fail` (a death).
pub(crate) fn fail_kinds(h: &Header) -> Vec<String> {
    h.event_kinds.iter().filter(|d| d.standard == Some(StandardKind::Fail)).map(|d| d.kind.clone()).collect()
}

/// The standard kind a game kind maps onto, by the header's declarations.
fn standard_of(h: &Header, kind: &str) -> Option<String> {
    let k: StandardKind = h.event_kinds.iter().find(|d| d.kind == kind)?.standard?;
    serde_json::to_value(k).ok()?.as_str().map(str::to_owned)
}

/// One trace event as the store holds it: core kinds under their names, game kinds with their standard kind.
pub(crate) fn event_row(header: &Header, e: &TraceEvent) -> Result<EventRow> {
    let (kind, standard_kind) = match &e.kind {
        EventKind::Core(k) => (k.name().to_owned(), None),
        EventKind::Game(g) => (g.clone(), standard_of(header, g)),
    };
    Ok(EventRow { tick: e.tick, kind, standard_kind, span: e.span.clone(), data: serde_json::to_string(&e.data)?, sources: e.sources.as_ref().map(serde_json::to_string).transpose()? })
}

/// The row of a new run: the game and build the header names (the build id is the sha256 of its fingerprint, so
/// one build id is always one fingerprint), the settings from the run config's `[store]`, and the opening rows.
pub(crate) fn new_run_row(header: &Header, dir: &Path, cfg: crate::settings::StoreCfg, opening_events: Vec<EventRow>, hash0: String) -> Result<NewRun> {
    let fingerprint = serde_json::to_string(&serde_json::json!({"game_version": header.game_version, "git": header.git, "build": header.build}))?;
    Ok(NewRun {
        game_id: header.game.clone(),
        game_name: header.game.clone(),
        build_id: crate::notebook::sha_hex(fingerprint.as_bytes()),
        fingerprint_json: fingerprint,
        label: dir.file_name().map(|n| n.to_string_lossy().into_owned()),
        header_json: serde_json::to_string(header)?,
        clock: "stepped".into(),
        transport: cfg.transport.unwrap_or_else(|| crate::settings::transport_from_env().to_owned()),
        parent_run: None,
        parent_tick: None,
        fork_seq: 0,
        ends: Ends { goal: cfg.goal, goal_text: cfg.goal_text, lose: cfg.lose, tick_budget: cfg.tick_budget },
        step_budget: cfg.step_budget,
        turn_cap: cfg.turn_cap,
        note_limit: cfg.note_limit.unwrap_or(500),
        budget_shown: cfg.budget_shown.unwrap_or_else(|| "hidden".into()),
        claims_told: cfg.claims_told.unwrap_or(false),
        step_grain: "call".into(),
        opening_events,
        opening_hash: Some(hash0),
    })
}

/// `run_closed`, in the words `resume` always used.
pub(crate) fn closed_error(dir: &Path) -> anyhow::Error {
    let msg = if crate::outcome::role() { "this run is closed (run_end recorded)".to_string() } else { format!("run {} is closed (run_end recorded); replay it or start a new one", dir.display()) };
    crate::outcome::coded("run_closed", msg)
}

/// What `acquire_with` insists on.
#[derive(Clone, Copy)]
pub struct Acquire {
    /// How long to wait for another holder of the run (`None`: fail at once).
    pub wait: Option<Duration>,
    /// Refuse a run whose last hash is before its last tick. Only a fork's child, between `fork_run` and its
    /// cut-tick hash, is allowed to be loose.
    pub strict_tail: bool,
}

/// What holding a stored run takes before any engine exists: the run's lock, a connection to its database and its
/// row as read under the lock. A closed run can be held too (the daemon answers lookups for it with no engine);
/// only `Run::acquire_held` turns a held open run into a steppable `Run`.
pub(crate) struct Held {
    /// The realpath of the workspace the database is in.
    pub workspace: std::path::PathBuf,
    pub conn: Connection,
    pub id: String,
    pub lock: RunLock,
    pub row: crate::store::runs::RunRow,
}

impl Held {
    /// Open the database the run lives in, check the sidecar, take the lock (`wait = None`: fail at once with
    /// `run_busy`), then read the row. Nothing is rebuilt or replayed before the lock is held.
    pub(crate) fn take(dir: &Path, game: Option<&Path>, wait: Option<Duration>) -> Result<Held> {
        let workspace = crate::workspace::workspace_of(dir, game)?;
        let (conn, row) = open_stored(dir, &workspace)?;
        let id = row.id;
        let lock = RunLock::acquire(&workspace, &id, wait)?;
        // What the database says now, under the lock: nobody can commit between this read and our replay.
        let row = crate::store::runs::read_run(&conn, &id)?.with_context(|| format!("run {id} vanished from the database"))?;
        Ok(Held { workspace, conn, id, lock, row })
    }
}

impl Run {
    /// The one way to hold a stored run's engine: lock, check the sidecar against the database, rebuild the
    /// directory from the database, replay it. See the module doc. `wait`: `Some(LOCK_WAIT)` for a one-shot call.
    pub fn acquire(dir: &Path, game: Option<&Path>, wait: Option<Duration>) -> Result<Run> {
        Run::acquire_with(dir, game, Acquire { wait, strict_tail: true })
    }

    pub(crate) fn acquire_with(dir: &Path, game: Option<&Path>, how: Acquire) -> Result<Run> {
        let held = Held::take(dir, game, how.wait)?;
        if held.row.closed {
            return Err(closed_error(dir));
        }
        Run::acquire_held(held, dir, game, how.strict_tail)
    }

    /// The rest of acquire, for a holder that has the lock and found the run open: rebuild the directory, replay.
    pub(crate) fn acquire_held(held: Held, dir: &Path, game: Option<&Path>, strict_tail: bool) -> Result<Run> {
        let Held { conn, id, lock, row, .. } = held;
        crate::store::export::project_run(&conn, &id, dir)?; // recovery: the files are whatever the database says
        let g = Game::for_run(dir, game)?;
        let (mut run, replayed) = Run::replay(dir, &g, &[])?;
        if strict_tail {
            replayed.require_hashed_tail()?;
        }
        ensure!(run.tick == row.tick, "run {id}: the database is at tick {} but its inputs replay to tick {}", row.tick, run.tick);
        run.closed = false;
        let ends = Endings::of(&row.ends, &run.hello, row.parent_tick.unwrap_or(0))?;
        run.store = Some(Store::new(conn, id, lock, row.head_seq, row.tick, ends));
        Ok(run)
    }

    /// The receipt of the step the latest call committed (the daemon's reply), once.
    pub(crate) fn take_receipt(&mut self) -> Option<Receipt> {
        self.store.as_mut()?.last_receipt.take()
    }

    /// The run's goal and how it is lost, as every player of the run reads it; `None` without either.
    pub(crate) fn goal_line(&self) -> Option<crate::player_text::PlayerText> {
        let (c, id) = self.store_ref()?;
        crate::player_text::Knobs::of(crate::store::runs::read_run(c, id).ok().flatten()?).goal_line()
    }

    /// The database connection and run id, for the daemon's lookups and head reads.
    pub(crate) fn store_ref(&self) -> Option<(&Connection, &str)> {
        self.store.as_ref().map(|s| (&s.conn, s.id.as_str()))
    }

    /// Put the engine's adapter under the step deadline's watch (the daemon only).
    pub(crate) fn watch(&mut self, w: std::sync::Arc<crate::deadline::Watch>) {
        if let Some(a) = self.adapter.as_mut() {
            a.watch(w.clone());
        }
        self.watch = Some(w);
    }

    /// The step deadline killed the adapter during a call that nothing else turned into a failure (a `look`):
    /// the run closes `adapter_failed` like any adapter failure.
    pub(crate) fn deadline_passed(&mut self) -> anyhow::Error {
        self.fail(anyhow!("adapter killed by the step deadline"))
    }

    pub(crate) fn store_mut(&mut self) -> Result<&mut Store> {
        self.store.as_mut().context("this run has no run store link: a replay cannot step")
    }

    /// An engine that may step: open, linked to the store, and not ahead of it.
    pub(crate) fn ensure_steppable(&mut self) -> Result<()> {
        ensure!(!self.closed, "the run is closed");
        let st = self.store_mut()?;
        ensure!(!st.stale, "the engine is ahead of the database after a call that did not commit; take the run again");
        Ok(())
    }

    /// The call's inputs after a death were not run: stored with the step (`steps.dropped_inputs`).
    pub fn set_dropped(&mut self, n: usize) {
        if let Some(st) = self.store.as_mut() {
            st.pending.dropped = u32::try_from(n).unwrap_or(u32::MAX);
        }
    }

    /// Commit everything the call appended as ONE step row: `action` is the call's text, `text` what the player
    /// is shown. Nothing may be shown before this returns `Ok`. On a commit error the store's rule applies: a
    /// fresh lookup answers `Saved` (the step landed after all) or the engine has moved on without the store, and
    /// the run is closed `adapter_failed`.
    pub fn commit_call(&mut self, action: &str, text: &str) -> Result<Receipt> {
        self.seal_tick()?;
        failpoint!("after_append_before_commit", std::process::abort());
        failpoint!("slow_before_fence", std::thread::sleep(Duration::from_millis(6000)));
        // The deadline's fence: either the kill was already sent (nothing is committed; the run closes
        // `adapter_failed`), or the call can no longer be killed and the commit below stands.
        if self.watch.as_ref().is_some_and(|w| !w.fence()) {
            return Err(self.fail(anyhow!("the step deadline passed before the call could be committed")));
        }
        failpoint!("slow_after_fence", std::thread::sleep(Duration::from_millis(6000)));
        let tick_after = self.tick;
        let (head, id) = {
            let st = self.store_mut()?;
            (st.head_seq, st.id.clone())
        };
        let invocation = Some(self.invocation.clone()).filter(|i| i.command.is_some() || i.agent_session.is_some());
        let st = self.store_mut()?;
        let p = std::mem::take(&mut st.pending);
        ensure!(!p.inputs.is_empty(), "a call that ran no input has no step to commit");
        let now = now_rfc3339();
        let wall = StepWall { start: p.wall_start.unwrap_or_else(|| now.clone()), end: p.wall_end.unwrap_or(now), invocation };
        let outcome = StepOutcome { inputs: p.inputs, events: p.events, hashes: p.hashes, tick_after, text: text.to_owned(), dropped_inputs: p.dropped };
        let committed = if failpoint_is("commit_error") {
            Err(CommitError::Database(anyhow!("failpoint commit_error")))
        } else {
            let r = crate::store::commit::commit_step(&mut st.conn, &id, head, action, wall, outcome);
            match r {
                Ok(_) if failpoint_is("commit_error_after_commit") => Err(CommitError::Database(anyhow!("failpoint commit_error_after_commit"))),
                r => r,
            }
        };
        match committed {
            Ok(receipt) => {
                st.head_seq = receipt.seq;
                st.tick = receipt.tick_after;
                debug_assert_eq!(st.tick, tick_after);
                failpoint!("abort_after_commit", std::process::abort());
                self.landed(&receipt)?;
                Ok(receipt)
            }
            Err(e) => self.commit_failed(action, e),
        }
    }

    /// A step is in the database: the run directory is then already the projection, except that a step that
    /// closed the run (the budget) also gets its derived `run_end`.
    fn landed(&mut self, receipt: &Receipt) -> Result<()> {
        let st = self.store_mut()?;
        st.dirty = false;
        st.last_receipt = Some(receipt.clone());
        if receipt.closed {
            self.closed = true;
            // The step is committed and stands whatever happens to the files: a failed rebuild is told on stderr
            // and the next acquire rebuilds the directory.
            if let Err(e) = self.rebuild_projection() {
                crate::lexicon::warn(&format!("warning: step {} is committed, but rewriting the run directory failed: {e:#}", receipt.seq));
            }
        }
        Ok(())
    }

    /// `commit_step` failed (and rolled back). Ask the database whether the step is there after all.
    fn commit_failed(&mut self, action: &str, e: CommitError) -> Result<Receipt> {
        let found = {
            let st = self.store_mut()?;
            crate::store::commit::lookup(&st.conn, &st.id, st.head_seq, action)
        };
        if let Ok(Lookup::Saved(receipt)) = found {
            let st = self.store_mut()?;
            st.head_seq = receipt.seq;
            st.tick = receipt.tick_after;
            self.landed(&receipt)?;
            return Ok(receipt);
        }
        // The engine has stepped and the database has not: close the run and make the files say so.
        self.adapter = None;
        let closed = self.close_failed();
        self.closed = true;
        let why = format!("the step could not be committed: {e}");
        Err(match closed {
            Ok(()) => anyhow!("{why}; run closed at tick {}", self.tick),
            Err(w) => anyhow!("{why}; also failed to record the close: {w:#}"),
        })
    }

    /// A `look`'s observation, in its own short transaction (never a step).
    pub fn record_look(&mut self, text: &str) -> Result<()> {
        let tick = self.tick;
        let st = self.store_mut()?;
        ensure!(st.pending.is_empty(), "a look inside a call that has uncommitted records");
        crate::store::commit::record_look(&mut st.conn, &st.id, tick, text).map_err(|e| anyhow!("{e}"))
    }

    /// Rewrite `inputs.jsonl`, `trace.jsonl`, `hashes.jsonl` and `wall.jsonl` whole from the database.
    pub fn rebuild_projection(&mut self) -> Result<()> {
        let dir = self.dir.clone();
        let st = self.store_mut()?;
        crate::store::export::project_run(&st.conn, &st.id, &dir)?;
        st.dirty = false;
        Ok(())
    }

    /// A call failed after the engine may have stepped: drop what it collected, make the files the database's
    /// again, and keep this engine from stepping on (it is ahead of the database; the next acquire replays).
    pub fn rollback(&mut self) {
        let Some(st) = self.store.as_mut() else { return };
        st.pending = Pending::default();
        if st.dirty {
            st.stale = true;
            self.tick = st.tick;
            let _ = self.rebuild_projection(); // best effort: the next acquire rebuilds it anyway
        }
    }

    /// Drop pending records on purpose, with the reason (autoplay ends after a decision with no step after it).
    /// Core rows alone leave the engine where the database is; a dropped input leaves it ahead.
    pub fn discard_pending(&mut self, reason: &str) {
        let Some(st) = self.store.as_ref() else { return };
        let (n, stepped) = (st.pending.inputs.len() + st.pending.events.len(), !st.pending.inputs.is_empty());
        if n > 0 {
            crate::lexicon::warn(&format!("note: dropped {n} uncommitted record(s): {reason}"));
            self.rollback();
            if let Some(st) = self.store.as_mut() {
                st.stale = stepped;
            }
        }
    }

    pub(crate) fn refuse_pending(&mut self) -> Result<()> {
        let Some(st) = self.store.as_mut() else { return Ok(()) };
        if st.pending.is_empty() {
            return Ok(());
        }
        let n = st.pending.inputs.len() + st.pending.events.len() + st.pending.hashes.len();
        st.pending = Pending::default();
        bail!("bug: {n} record(s) were appended to the run and never committed; this call site must commit_call or discard_pending");
    }

    /// Close the run in the store with `reason` and rebuild the directory (it then ends with the derived `run_end`).
    pub(crate) fn close_in_store(&mut self, reason: EndReason) -> Result<()> {
        failpoint!("close_error", return Err(anyhow!("failpoint close_error")));
        let st = self.store_mut()?;
        crate::store::commit::close_run(&mut st.conn, &st.id, reason)?;
        self.closed = true;
        failpoint!("rebuild_error_after_close", return Err(anyhow!("failpoint rebuild_error_after_close")));
        self.rebuild_projection()
    }

    /// The adapter failed or a commit was lost: the run closes `adapter_failed` at the database's head.
    pub(crate) fn close_failed(&mut self) -> Result<()> {
        let Some(st) = self.store.as_mut() else { return Ok(()) };
        st.pending = Pending::default();
        self.tick = st.tick;
        failpoint!("close_failed_error", return Err(anyhow!("failpoint close_failed_error")));
        crate::store::commit::close_run(&mut st.conn, &st.id, EndReason::AdapterFailed)?;
        self.rebuild_projection()
    }

    /// Store the hash of the run's current tick when no step ends there (the cut tick of a fork), then rebuild.
    pub fn record_head_hash(&mut self) -> Result<()> {
        let h = self.current_hash()?;
        let st = self.store_mut()?;
        crate::store::commit::record_hash(&mut st.conn, &st.id, h.tick, &h.hash)?;
        self.last_hash_tick = Some(h.tick);
        self.rebuild_projection()
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        let loud = self.store.as_ref().is_some_and(|s| !s.pending.is_empty()) && !std::thread::panicking();
        if !loud {
            return;
        }
        let msg = "bug: a Run was dropped holding records that were never committed (commit_call, or discard_pending with a reason)";
        #[cfg(debug_assertions)]
        panic!("{msg}");
        #[cfg(not(debug_assertions))]
        {
            eprintln!("error: {msg}");
            std::process::exit(70);
        }
    }
}

fn failpoint_is(name: &str) -> bool {
    #[cfg(debug_assertions)]
    {
        std::env::var("PLAYTRACE_FAILPOINT").as_deref() == Ok(name)
    }
    #[cfg(not(debug_assertions))]
    {
        let _ = name;
        false
    }
}

/// Now, RFC 3339 with milliseconds (for a step whose inputs carry no wall times).
fn now_rfc3339() -> String {
    humantime::format_rfc3339_millis(std::time::SystemTime::now()).to_string()
}

/// The workspace database and the row of the run in `dir`, or the refusal: a directory with no `run.id` is a
/// legacy run, a `run.id` this workspace does not hold belongs to another workspace. A refusal creates no
/// database: only a workspace that already has one can hold the run.
pub(crate) fn open_stored(dir: &Path, workspace: &Path) -> Result<(Connection, crate::store::runs::RunRow)> {
    let Some(id) = crate::store::runs::read_run_id(dir)? else {
        ensure!(dir.is_dir(), "no such directory: {}", dir.display());
        return Err(RunRefusal::Legacy { dir: dir.to_path_buf() }.into());
    };
    if !workspace.join(crate::store::DB_FILE).exists() {
        return Err(RunRefusal::NotInWorkspace { dir: dir.to_path_buf(), id, workspace: workspace.to_path_buf() }.into());
    }
    let conn = crate::store::open(workspace)?;
    let row = crate::store::runs::require_run(&conn, dir)?;
    Ok((conn, row))
}

#[cfg(test)]
mod tests {
    use crate::run::{Extra, Run};
    use crate::store::real_run::game;

    fn stepped(root: &std::path::Path) -> Run {
        let mut run = Run::create(&game(root), 7, None, Mode::Assisted, false, false, Extra::default()).unwrap();
        run.step(&["right".to_owned()], 5, None).unwrap();
        run
    }

    use crate::protocol::Mode;

    /// W6: records that were appended and never committed are a bug at the call site, never a silent loss.
    #[test]
    fn uncommitted_records_are_an_error() {
        let d = tempfile::tempdir().unwrap();
        // `finish` refuses, and says what to do about it.
        let e = stepped(&d.path().join("a")).finish(false).unwrap_err().to_string();
        assert!(e.contains("never committed") && e.contains("commit_call"), "{e}");
        // Dropping one is loud too (a panic under debug_assertions, an error exit otherwise).
        #[cfg(debug_assertions)]
        {
            let run = stepped(&d.path().join("b"));
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || drop(run)));
            assert!(r.is_err(), "dropping a Run with pending records must panic");
        }
        // Committing, or discarding with a reason, is fine.
        let mut run = stepped(&d.path().join("c"));
        run.commit_call("hold right 5", "text").unwrap();
        run.finish(false).unwrap();
        let mut run = stepped(&d.path().join("d"));
        run.discard_pending("test");
        run.finish(false).unwrap();
    }

    /// Review fix 3: a budget-closing step is committed, so a failed rebuild of the run directory afterwards
    /// must not turn it into an error (the next acquire rebuilds).
    #[test]
    fn a_failed_rebuild_after_the_budget_step_does_not_undo_the_step() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let extra = Extra { store: crate::settings::StoreCfg { step_budget: Some(1), ..Default::default() }, ..Default::default() };
        let mut run = Run::create(&game(d.path()), 7, None, Mode::Assisted, false, false, extra).unwrap();
        run.step(&["right".to_owned()], 5, None).unwrap();
        // No new file can be made in the run directory, so the rebuild (a temporary file, then a rename) fails.
        std::fs::set_permissions(&run.dir, std::fs::Permissions::from_mode(0o500)).unwrap();
        let r = run.commit_call("hold right 5", "text");
        std::fs::set_permissions(&run.dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let receipt = r.expect("the step is committed, whatever the files do");
        assert!(receipt.closed && run.closed);
        run.finish(false).unwrap();
    }

    /// Review fix 2 (the rule it protects): a call that fails after the engine stepped leaves the engine marked
    /// stale and at the database's tick, so it cannot step on ahead of the store.
    #[test]
    fn a_call_that_fails_after_the_engine_stepped_leaves_it_stale() {
        let d = tempfile::tempdir().unwrap();
        let mut run = Run::create(&game(d.path()), 7, None, Mode::Assisted, false, false, Extra::default()).unwrap();
        run.step(&["right".to_owned()], 5, None).unwrap();
        run.commit_call("hold right 5", "text").unwrap();
        // The input file cannot be appended to: the adapter has stepped, the append fails.
        let inputs = run.dir.join(crate::run::INPUTS);
        std::fs::remove_file(&inputs).unwrap();
        std::fs::create_dir(&inputs).unwrap();
        assert!(run.step(&["right".to_owned()], 5, None).is_err());
        run.rollback();
        assert!(run.store.as_ref().unwrap().stale, "the engine is ahead of the database");
        assert_eq!(run.tick, 5, "back at the committed tick");
        assert!(run.step(&["right".to_owned()], 5, None).is_err(), "and it cannot step again");
        std::fs::remove_dir(&inputs).unwrap();
        run.discard_pending("test");
        run.finish(false).unwrap();
    }
}
