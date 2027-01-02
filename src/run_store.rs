use crate::config::Game;
use crate::protocol::*;
use crate::run::Run;
use crate::store::commit::{
    CommitError, EventRow, InputRow, Lookup, Receipt, StepOutcome, StepWall,
};
use crate::store::lock::RunLock;
use crate::store::runs::{EndReason, Ends, NewRun, RunRefusal};
use crate::until::Until;
use anyhow::{Context, Result, anyhow, bail, ensure};
use rusqlite::Connection;
use std::path::Path;
use std::time::Duration;

pub const LOCK_WAIT: Duration = Duration::from_secs(60);

macro_rules! failpoint {
    ($name:literal, $then:expr) => {
        #[cfg(debug_assertions)]
        {
            if std::env::var("GRUESIGHT_FAILPOINT").as_deref() == Ok($name) {
                $then
            }
        }
    };
}

#[derive(Default)]
pub(crate) struct Pending {
    pub inputs: Vec<InputRow>,
    pub events: Vec<EventRow>,
    pub hashes: Vec<(u64, String)>,
    pub dropped: u32,
    /// Skill calls the step ran (`Run::ran_skill`).
    pub skills: Vec<crate::store::sessions::SkillCall>,
    pub wall_start: Option<String>,
    pub wall_end: Option<String>,
}

impl Pending {
    fn is_empty(&self) -> bool {
        self.inputs.is_empty() && self.events.is_empty() && self.hashes.is_empty()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProjectionState {
    Clean,
    Dirty,
    EngineStale,
}

pub(crate) struct Store {
    conn: Connection,
    id: String,
    _lock: RunLock,
    head_seq: u64,
    tick: u64,
    pub pending: Pending,
    pub last_receipt: Option<Receipt>,
    pub state: ProjectionState,
    pub ends: Endings,
}

#[derive(Default)]
pub(crate) struct Endings {
    pub events: Vec<Until>,
    pub last_tick: Option<u64>,
}

impl Endings {
    pub fn of(ends: &Ends, hello: &Hello, from: u64) -> Result<Endings> {
        ensure!(
            ends.goal.is_some() || ends.goal_text.is_none(),
            "store.goal_text needs store.goal, the event the game reports when it is reached"
        );
        let mut events = vec![];
        for (key, c) in [("goal", &ends.goal), ("lose", &ends.lose)] {
            if let Some(c) = c {
                let u = Until::parse(c, hello).with_context(|| format!("store.{key} = {c:?}"))?;
                ensure!(
                    !u.mapped.is_empty() || hello.event_kinds.iter().any(|k| k.kind == u.kind),
                    "store.{key} = {c:?}: this game never reports a `{}` event",
                    u.kind
                );
                events.push(u);
            }
        }
        Ok(Endings {
            events,
            last_tick: ends.tick_budget.map(|b| from.saturating_add(b)),
        })
    }
}

impl Store {
    pub fn new(
        conn: Connection,
        id: String,
        lock: RunLock,
        head_seq: u64,
        tick: u64,
        ends: Endings,
    ) -> Store {
        Store {
            conn,
            id,
            _lock: lock,
            head_seq,
            tick,
            pending: Pending::default(),
            last_receipt: None,
            state: ProjectionState::Clean,
            ends,
        }
    }

    pub fn mark_dirty(&mut self) {
        if self.state == ProjectionState::Clean {
            self.state = ProjectionState::Dirty;
        }
    }
}

pub(crate) fn fail_kinds(h: &Header) -> Vec<String> {
    h.event_kinds
        .iter()
        .filter(|d| d.standard == Some(StandardKind::Fail))
        .map(|d| d.kind.clone())
        .collect()
}

fn standard_of(h: &Header, kind: &str) -> Option<String> {
    let k: StandardKind = h.event_kinds.iter().find(|d| d.kind == kind)?.standard?;
    serde_json::to_value(k).ok()?.as_str().map(str::to_owned)
}

pub(crate) fn event_row(header: &Header, e: &TraceEvent) -> Result<EventRow> {
    let (kind, standard_kind) = match &e.kind {
        EventKind::Core(k) => (k.name().to_owned(), None),
        EventKind::Game(g) => (g.clone(), standard_of(header, g)),
    };
    Ok(EventRow {
        tick: e.tick,
        kind,
        standard_kind,
        span: e.span.clone(),
        data: serde_json::to_string(&e.data)?,
        sources: e.sources.as_ref().map(serde_json::to_string).transpose()?,
    })
}

pub(crate) fn new_run_row(
    header: &Header,
    dir: &Path,
    cfg: crate::settings::StoreCfg,
    opening_events: Vec<EventRow>,
    hash0: String,
) -> Result<NewRun> {
    let fingerprint = serde_json::to_string(
        &serde_json::json!({"game_version": header.game_version, "git": header.git, "build": header.build}),
    )?;
    Ok(NewRun {
        game_id: header.game.clone(),
        game_name: header.game.clone(),
        build_id: crate::notebook::sha_hex(fingerprint.as_bytes()),
        fingerprint_json: fingerprint,
        label: dir.file_name().map(|n| n.to_string_lossy().into_owned()),
        header_json: serde_json::to_string(header)?,
        clock: "stepped".into(),
        transport: cfg
            .transport
            .unwrap_or_else(|| crate::settings::transport_from_env().to_owned()),
        parent_run: None,
        parent_tick: None,
        fork_seq: 0,
        ends: Ends {
            goal: cfg.goal,
            goal_text: cfg.goal_text,
            lose: cfg.lose,
            tick_budget: cfg.tick_budget,
        },
        step_budget: cfg.step_budget,
        turn_cap: cfg.turn_cap,
        note_limit: cfg
            .note_limit
            .unwrap_or(crate::settings::DEFAULT_NOTE_LIMIT),
        budget_shown: cfg
            .budget_shown
            .unwrap_or_else(|| crate::settings::DEFAULT_BUDGET_SHOWN.into()),
        claims_told: cfg
            .claims_told
            .unwrap_or(crate::settings::DEFAULT_CLAIMS_TOLD),
        step_grain: "call".into(),
        opening_events,
        opening_hash: Some(hash0),
    })
}

pub(crate) fn closed_error(dir: &Path) -> anyhow::Error {
    let msg = if crate::outcome::role() {
        "this run is closed (run_end recorded)".to_string()
    } else {
        format!(
            "run {} is closed (run_end recorded); replay it or start a new one",
            dir.display()
        )
    };
    crate::outcome::coded("run_closed", msg)
}

#[derive(Clone, Copy)]
pub struct Acquire {
    pub wait: Option<Duration>,
    /// Loose only for a fork child between `fork_run` and its cut-tick hash.
    pub strict_tail: bool,
}

pub(crate) struct Held {
    pub workspace: std::path::PathBuf,
    pub conn: Connection,
    pub id: String,
    pub lock: RunLock,
    pub row: crate::store::runs::RunRow,
}

impl Held {
    pub(crate) fn take(dir: &Path, game: Option<&Path>, wait: Option<Duration>) -> Result<Held> {
        let workspace = crate::workspace::workspace_of(dir, game)?;
        let (conn, row) = open_stored(dir, &workspace)?;
        let id = row.id;
        let lock = RunLock::acquire(&workspace, &id, wait)?;
        // Re-read under the lock so no commit can land between this read and replay.
        let row = crate::store::runs::read_run(&conn, &id)?
            .with_context(|| format!("run {id} vanished from the database"))?;
        Ok(Held {
            workspace,
            conn,
            id,
            lock,
            row,
        })
    }
}

impl Run {
    pub fn acquire(dir: &Path, game: Option<&Path>, wait: Option<Duration>) -> Result<Run> {
        Run::acquire_with(
            dir,
            game,
            Acquire {
                wait,
                strict_tail: true,
            },
        )
    }

    pub(crate) fn acquire_with(dir: &Path, game: Option<&Path>, how: Acquire) -> Result<Run> {
        let held = Held::take(dir, game, how.wait)?;
        if held.row.closed {
            return Err(closed_error(dir));
        }
        Run::acquire_held(held, dir, game, how.strict_tail)
    }

    pub(crate) fn acquire_held(
        held: Held,
        dir: &Path,
        game: Option<&Path>,
        strict_tail: bool,
    ) -> Result<Run> {
        let Held {
            conn,
            id,
            lock,
            row,
            ..
        } = held;
        crate::store::export::project_run(&conn, &id, dir)?;
        let g = Game::for_run(dir, game)?;
        let (mut run, replayed) = Run::replay(dir, &g, &[])?;
        if strict_tail {
            replayed.require_hashed_tail()?;
        }
        ensure!(
            run.tick == row.tick,
            "run {id}: the database is at tick {} but its inputs replay to tick {}",
            row.tick,
            run.tick
        );
        run.closed = false;
        let ends = Endings::of(&row.ends, &run.hello, row.parent_tick.unwrap_or(0))?;
        run.store = Some(Store::new(conn, id, lock, row.head_seq, row.tick, ends));
        Ok(run)
    }

    pub(crate) fn take_receipt(&mut self) -> Option<Receipt> {
        self.store.as_mut()?.last_receipt.take()
    }

    pub(crate) fn goal_line(&self) -> Option<crate::player_text::PlayerText> {
        let (c, id) = self.store_ref()?;
        crate::player_text::Knobs::of(crate::store::runs::read_run(c, id).ok().flatten()?)
            .goal_line()
    }

    pub(crate) fn store_ref(&self) -> Option<(&Connection, &str)> {
        self.store.as_ref().map(|s| (&s.conn, s.id.as_str()))
    }

    pub(crate) fn watch(&mut self, w: std::sync::Arc<crate::deadline::Watch>) {
        if let Some(a) = self.adapter.as_mut() {
            a.watch(w.clone());
        }
        self.watch = Some(w);
    }

    pub(crate) fn deadline_passed(&mut self) -> anyhow::Error {
        self.fail(anyhow!("adapter killed by the step deadline"))
    }

    pub(crate) fn store_mut(&mut self) -> Result<&mut Store> {
        self.store
            .as_mut()
            .context("this run has no run store link: a replay cannot step")
    }

    pub(crate) fn ensure_steppable(&mut self) -> Result<()> {
        ensure!(!self.closed, "the run is closed");
        let st = self.store_mut()?;
        ensure!(
            st.state != ProjectionState::EngineStale,
            "the engine is ahead of the database after a call that did not commit; take the run again"
        );
        Ok(())
    }

    pub fn set_dropped(&mut self, n: usize) {
        if let Some(st) = self.store.as_mut() {
            st.pending.dropped = u32::try_from(n).unwrap_or(u32::MAX);
        }
    }

    pub fn commit_call(&mut self, action: &str, text: &str) -> Result<Receipt> {
        self.seal_tick()?;
        failpoint!("after_append_before_commit", std::process::abort());
        failpoint!(
            "slow_before_fence",
            std::thread::sleep(Duration::from_millis(6000))
        );
        // The deadline's fence: either the kill was already sent (nothing is committed; the run closes
        // `adapter_failed`), or the call can no longer be killed and the commit below stands.
        if self.watch.as_ref().is_some_and(|w| !w.fence()) {
            return Err(self.fail(anyhow!(
                "the step deadline passed before the call could be committed"
            )));
        }
        failpoint!(
            "slow_after_fence",
            std::thread::sleep(Duration::from_millis(6000))
        );
        let tick_after = self.tick;
        let session = self.session;
        let (head, id) = {
            let st = self.store_mut()?;
            (st.head_seq, st.id.clone())
        };
        let invocation = Some(self.invocation.clone())
            .filter(|i| i.command.is_some() || i.agent_session.is_some());
        let st = self.store_mut()?;
        let p = std::mem::take(&mut st.pending);
        ensure!(
            !p.inputs.is_empty(),
            "a call that ran no input has no step to commit"
        );
        let now = now_rfc3339();
        let wall = StepWall {
            start: p.wall_start.unwrap_or_else(|| now.clone()),
            end: p.wall_end.unwrap_or(now),
            invocation,
            session,
        };
        let outcome = StepOutcome {
            inputs: p.inputs,
            events: p.events,
            hashes: p.hashes,
            tick_after,
            text: text.to_owned(),
            dropped_inputs: p.dropped,
            skills: p.skills,
        };
        let committed = if failpoint_is("commit_error") {
            Err(CommitError::Database(anyhow!("failpoint commit_error")))
        } else {
            let r =
                crate::store::commit::commit_step(&mut st.conn, &id, head, action, wall, outcome);
            match r {
                Ok(_) if failpoint_is("commit_error_after_commit") => Err(CommitError::Database(
                    anyhow!("failpoint commit_error_after_commit"),
                )),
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

    fn landed(&mut self, receipt: &Receipt) -> Result<()> {
        let st = self.store_mut()?;
        st.state = ProjectionState::Clean;
        st.last_receipt = Some(receipt.clone());
        if receipt.closed {
            self.closed = true;
            if let Err(e) = self.rebuild_projection() {
                crate::lexicon::warn(&format!(
                    "warning: step {} is committed, but rewriting the run directory failed: {e:#}",
                    receipt.seq
                ));
            }
        }
        Ok(())
    }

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

    /// A skill ran inside this call: stored with the step, in its transaction.
    #[allow(dead_code)] // the first skill is `do` (issue 51)
    pub fn ran_skill(&mut self, call: crate::store::sessions::SkillCall) {
        if let Some(st) = self.store.as_mut() {
            st.pending.skills.push(call);
        }
    }

    /// A skill call that ran nothing: stored now, with no step. A failure is a warning.
    #[allow(dead_code)] // the first skill is `do` (issue 51)
    pub fn refused_skill(&mut self, call: &crate::store::sessions::SkillCall) {
        let session = self.session;
        let Some(st) = self.store.as_mut() else {
            return;
        };
        if let Err(e) =
            crate::store::sessions::refused_skill_call(&mut st.conn, &st.id, session, call)
        {
            crate::record::warn("a refused skill call was not recorded", &e);
        }
    }

    /// Record a call that ran nothing. A failure is a warning.
    pub fn refused(&mut self, line: &str, reason: &str) {
        let session = self.session;
        let Some(st) = self.store.as_mut() else {
            return;
        };
        if let Err(e) =
            crate::store::sessions::refused_call(&mut st.conn, &st.id, session, line, reason)
        {
            crate::record::warn("a refused call was not recorded", &e);
        }
    }

    pub fn record_look(&mut self, text: &str) -> Result<()> {
        let tick = self.tick;
        let st = self.store_mut()?;
        ensure!(
            st.pending.is_empty(),
            "a look inside a call that has uncommitted records"
        );
        crate::store::commit::record_look(&mut st.conn, &st.id, tick, text)
            .map_err(|e| anyhow!("{e}"))
    }

    pub fn rebuild_projection(&mut self) -> Result<()> {
        let dir = self.dir.clone();
        let st = self.store_mut()?;
        crate::store::export::project_run(&st.conn, &st.id, &dir)?;
        if st.state == ProjectionState::Dirty {
            st.state = ProjectionState::Clean;
        }
        Ok(())
    }

    pub fn rollback(&mut self) {
        let Some(st) = self.store.as_mut() else {
            return;
        };
        st.pending = Pending::default();
        if st.state == ProjectionState::Dirty {
            st.state = ProjectionState::EngineStale;
            self.tick = st.tick;
            let _ = self.rebuild_projection();
        }
    }

    pub fn discard_pending(&mut self, reason: &str) {
        let Some(st) = self.store.as_ref() else {
            return;
        };
        let (n, stepped) = (
            st.pending.inputs.len() + st.pending.events.len(),
            !st.pending.inputs.is_empty(),
        );
        if n > 0 {
            crate::lexicon::warn(&format!(
                "note: dropped {n} uncommitted record(s): {reason}"
            ));
            self.rollback();
            if let Some(st) = self.store.as_mut() {
                st.state = if stepped {
                    ProjectionState::EngineStale
                } else {
                    ProjectionState::Clean
                };
            }
        }
    }

    pub(crate) fn refuse_pending(&mut self) -> Result<()> {
        let Some(st) = self.store.as_mut() else {
            return Ok(());
        };
        if st.pending.is_empty() {
            return Ok(());
        }
        let n = st.pending.inputs.len() + st.pending.events.len() + st.pending.hashes.len();
        st.pending = Pending::default();
        bail!(
            "bug: {n} record(s) were appended to the run and never committed; this call site must commit_call or discard_pending"
        );
    }

    pub(crate) fn close_in_store(&mut self, reason: EndReason) -> Result<()> {
        failpoint!("close_error", return Err(anyhow!("failpoint close_error")));
        let st = self.store_mut()?;
        crate::store::commit::close_run(&mut st.conn, &st.id, reason)?;
        self.closed = true;
        failpoint!(
            "rebuild_error_after_close",
            return Err(anyhow!("failpoint rebuild_error_after_close"))
        );
        self.rebuild_projection()
    }

    pub(crate) fn close_failed(&mut self) -> Result<()> {
        let Some(st) = self.store.as_mut() else {
            return Ok(());
        };
        st.pending = Pending::default();
        self.tick = st.tick;
        failpoint!(
            "close_failed_error",
            return Err(anyhow!("failpoint close_failed_error"))
        );
        crate::store::commit::close_run(&mut st.conn, &st.id, EndReason::AdapterFailed)?;
        self.rebuild_projection()
    }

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
        let loud =
            self.store.as_ref().is_some_and(|s| !s.pending.is_empty()) && !std::thread::panicking();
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
        std::env::var("GRUESIGHT_FAILPOINT").as_deref() == Ok(name)
    }
    #[cfg(not(debug_assertions))]
    {
        let _ = name;
        false
    }
}

fn now_rfc3339() -> String {
    humantime::format_rfc3339_millis(std::time::SystemTime::now()).to_string()
}

pub(crate) fn open_stored(
    dir: &Path,
    workspace: &Path,
) -> Result<(Connection, crate::store::runs::RunRow)> {
    let Some(id) = crate::store::runs::read_run_id(dir)? else {
        ensure!(dir.is_dir(), "no such directory: {}", dir.display());
        return Err(RunRefusal::Legacy {
            dir: dir.to_path_buf(),
        }
        .into());
    };
    if !workspace.join(crate::store::DB_FILE).exists() {
        return Err(RunRefusal::NotInWorkspace {
            dir: dir.to_path_buf(),
            id,
            workspace: workspace.to_path_buf(),
        }
        .into());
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
        let mut run = Run::create(
            &game(root),
            7,
            None,
            Mode::Assisted,
            false,
            false,
            Extra::default(),
        )
        .unwrap();
        run.step(&["right".to_owned()], 5, None).unwrap();
        run
    }

    use crate::protocol::Mode;

    /// Records that were appended and never committed are a bug at the call site, never a silent loss.
    #[test]
    fn uncommitted_records_are_an_error() {
        let d = tempfile::tempdir().unwrap();
        // `finish` refuses, and says what to do about it.
        let e = stepped(&d.path().join("a"))
            .finish(false)
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("never committed") && e.contains("commit_call"),
            "{e}"
        );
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
        let extra = Extra {
            store: crate::settings::StoreCfg {
                step_budget: Some(1),
                ..Default::default()
            },
            ..Default::default()
        };
        let mut run = Run::create(
            &game(d.path()),
            7,
            None,
            Mode::Assisted,
            false,
            false,
            extra,
        )
        .unwrap();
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
        let mut run = Run::create(
            &game(d.path()),
            7,
            None,
            Mode::Assisted,
            false,
            false,
            Extra::default(),
        )
        .unwrap();
        run.step(&["right".to_owned()], 5, None).unwrap();
        run.commit_call("hold right 5", "text").unwrap();
        // The input file cannot be appended to: the adapter has stepped, the append fails.
        let inputs = run.dir.join(crate::run::INPUTS);
        std::fs::remove_file(&inputs).unwrap();
        std::fs::create_dir(&inputs).unwrap();
        assert!(run.step(&["right".to_owned()], 5, None).is_err());
        run.rollback();
        assert_eq!(
            run.store.as_ref().unwrap().state,
            super::ProjectionState::EngineStale,
            "the engine is ahead of the database"
        );
        assert_eq!(run.tick, 5, "back at the committed tick");
        assert!(
            run.step(&["right".to_owned()], 5, None).is_err(),
            "and it cannot step again"
        );
        std::fs::remove_dir(&inputs).unwrap();
        run.discard_pending("test");
        run.finish(false).unwrap();
    }
}
