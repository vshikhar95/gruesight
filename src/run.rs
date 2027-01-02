//! A run directory: create, resume (replay + verify), step, record, close.

use crate::adapter::Adapter;
use crate::config::Game;
use crate::protocol::*;
use crate::run_store::{Store, event_row};
use crate::store::commit::InputRow;
use anyhow::{Context, Result, bail};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

pub(crate) const INPUTS: &str = "inputs.jsonl";
pub const TRACE: &str = "trace.jsonl";
pub(crate) const HASHES: &str = "hashes.jsonl";

/// A stop condition for `step_until`: its name (recorded in the act event) and the predicate.
pub type Until<'a> = (&'a str, &'a dyn Fn(&Event) -> bool);

pub struct Run {
    pub dir: PathBuf,
    pub header: Header,
    pub hello: Hello,
    pub(crate) adapter: Option<Adapter>,
    pub tick: u64,
    pub(crate) last_hash_tick: Option<u64>,
    /// The run is closed in the store (the projection then ends with a derived `run_end`).
    pub closed: bool,
    /// Who is driving this process; stamped into wall.jsonl with every step.
    pub invocation: Invocation,
    /// The harness, not the agent or policy, is pressing buttons (`autoplay --auto-advance`): acts are tagged `source: harness`.
    pub harness: bool,
    /// Each `step` commits itself as its own step (autoplay, for now); otherwise the caller commits a call with `commit_call`.
    pub autocommit: bool,
    /// A death (an event of the standard kind `fail`) cut the latest step short: the rest of the call is dropped.
    pub died: bool,
    /// The run's goal, its loss or its last tick cut the latest step short: the rest of the call is dropped and its commit closes the run.
    pub over: bool,
    /// The call's `stop-if` conditions, and the event (kind, tick) that met one in the latest step: the rest of the call is dropped.
    pub(crate) stop_if: Vec<crate::until::Until>,
    pub(crate) stopped: Option<(String, u64)>,
    /// ... and the input that did so stopped short of the ticks it asked for (so its own rest was not run).
    pub cut: bool,
    /// The run store this engine commits to; `None` for a read-only replay, which cannot step.
    pub(crate) store: Option<Store>,
    /// The step deadline's watch (the daemon's engine only): `commit_call` asks it for the commit fence.
    pub(crate) watch: Option<std::sync::Arc<crate::deadline::Watch>>,
}

/// What a new run records beyond the basics: the fact channels (`--facts`, else the mode's default)
/// and the `--auto-advance` button.
#[derive(Debug, Clone, Default)]
pub struct Extra {
    pub facts: Option<crate::facts::Facts>,
    pub auto_advance: Option<String>,
    /// `--told-file` contents: replaces the adapter's `told:` hints in the header.
    pub told_file: Option<Vec<u8>>,
    /// The run-settings header fields; default = none (a v1 run).
    pub fields: crate::settings::NewFields,
    /// The loaded lexicon of a new run: checked against the adapter's buttons and event kinds once `hello` is known.
    pub lexicon: Option<crate::lexicon::Lexicon>,
    /// The config's `[store]` settings for the run's row (budget, caps, transport); default = the schema's defaults.
    pub store: crate::settings::StoreCfg,
}

/// The command line and agent session recorded with each act's wall-clock stamp.
#[derive(Debug, Clone, Default, Serialize, serde::Deserialize)]
pub struct Invocation {
    pub command: Option<String>,
    pub agent_session: Option<String>,
    /// The client's own id of the tool call that made the step (Claude Code sends it with each MCP call). Kept in the step's row only: no file has it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_use_id: Option<String>,
}

impl Invocation {
    pub fn from_env() -> Invocation {
        Invocation {
            command: Some(std::env::args().collect::<Vec<_>>().join(" ")),
            agent_session: std::env::var("CLAUDE_CODE_SESSION_ID")
                .ok()
                .filter(|s| !s.is_empty()),
            tool_use_id: None,
        }
    }
}

pub const WALL: &str = "wall.jsonl";

fn now_ms() -> String {
    humantime::format_rfc3339_millis(std::time::SystemTime::now()).to_string()
}

/// `agent` header pointer from the environment. The transcript is looked up by file name only, never opened.
pub(crate) fn agent_ref() -> Option<AgentRef> {
    let session_id = std::env::var("CLAUDE_CODE_SESSION_ID")
        .ok()
        .filter(|s| !s.is_empty())?;
    let transcript = transcript_path(&session_id);
    Some(AgentRef {
        source: "claude-code".into(),
        session_id,
        transcript,
    })
}

/// `<config dir>/projects/*/<session>.jsonl` if that file exists (checked by name only, never opened).
pub(crate) fn transcript_path(session_id: &str) -> Option<String> {
    if session_id.contains(['/', '\\']) {
        return None;
    }
    let cfg = std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".claude")))?;
    fs::read_dir(cfg.join("projects"))
        .ok()?
        .flatten()
        .map(|d| d.path().join(format!("{session_id}.jsonl")))
        .find(|p| p.is_file())
        .map(|p| p.to_string_lossy().into_owned())
}

/// What a replay checked.
pub struct Replayed {
    pub ticks: u64,
    pub hashes: usize,
    /// Observations at the requested ticks, in tick order.
    pub observed: Vec<Sample>,
    /// Experimental flight events the adapter emitted that the recorded run does not declare (a newer adapter
    /// than the recording): per kind, how many. They are "added", never a divergence.
    pub added: BTreeMap<String, usize>,
    /// The last hash tick, when inputs run past it: the ticks after it are replayed but not hash-verified
    /// (a run killed mid-command, or an inputs file with a tail added). `None` when the last tick is hashed
    /// or the run was closed by an adapter error (which never hashes the failed step's tick).
    pub unhashed_tail: Option<u64>,
}

impl Replayed {
    /// A replay is only `ok` when the run's last tick is hashed; `act` resumes a run regardless (it hashes the tick).
    pub fn require_hashed_tail(&self) -> Result<()> {
        match self.unhashed_tail {
            Some(h) => bail!(
                "inputs run to tick {} but the last hash is at tick {h}: ticks {}..{} are not hash-verified",
                self.ticks,
                h + 1,
                self.ticks
            ),
            None => Ok(()),
        }
    }
}

/// What the adapter reported at one tick of a replay.
pub struct Sample {
    pub tick: u64,
    pub perception: Perception,
    /// `None` without the layout capability.
    pub layout: Option<LayoutResponse>,
}

/// What one input did (`Run::drive`).
struct Driven {
    tick: u64,
    events: Vec<Event>,
    hashes: Vec<HashRecord>,
    died: bool,
    /// The run's goal, its loss or its last tick was reached.
    over: bool,
    stopped: Option<(String, u64)>,
}

impl Run {
    /// Start a new run: hello, reset, header, hash at tick 0.
    pub fn create(
        game: &Game,
        seed: u32,
        start: Option<String>,
        mode: Mode,
        allow_dirty: bool,
        strict: bool,
        extra: Extra,
    ) -> Result<Run> {
        let live = game.live_workdir();
        let plan = crate::pin::plan(&live, allow_dirty, game)?;
        let created = humantime::format_rfc3339_seconds(std::time::SystemTime::now()).to_string();
        let dir = new_run_dir(
            &game.runs_dir(),
            &format!("{}-s{seed}", created.replace(['-', ':'], "")),
        )?;
        let made = Run::create_in(game, &dir, plan, seed, start, mode, created, strict, extra);
        if made.is_err() {
            let _ = fs::remove_dir_all(&dir);
            let _ = fs::remove_dir(game.runs_dir()); // only if now empty
        }
        made
    }

    #[allow(clippy::too_many_arguments)]
    fn create_in(
        game: &Game,
        dir: &Path,
        plan: Option<crate::pin::Plan>,
        seed: u32,
        start: Option<String>,
        mode: Mode,
        created: String,
        strict: bool,
        extra: Extra,
    ) -> Result<Run> {
        let (build, workdir) = match plan {
            Some(p) => {
                let (b, w) = p.materialize(dir)?;
                (Some(b), w)
            }
            None => (None, game.live_workdir()),
        };
        let (mut adapter, hello) = Adapter::spawn(&game.cfg.adapter, &workdir)?;
        check_mode(&hello, mode)?;
        if let Some(l) = &extra.lexicon {
            l.check_hello(&hello)?;
        }
        let start = start.unwrap_or_else(|| hello.starts[0].clone());
        if !hello.starts.contains(&start) {
            bail!(
                "unknown start {start:?}; the adapter offers {:?}",
                hello.starts
            );
        }
        let settings = merge_settings(&hello, &game.cfg.settings)?;
        let st = &extra.store;
        let ends = crate::run_store::Endings::of(
            &crate::store::runs::Ends {
                goal: st.goal.clone(),
                goal_text: st.goal_text.clone(),
                lose: st.lose.clone(),
                tick_budget: st.tick_budget,
            },
            &hello,
            0,
        )?;
        let opening = adapter.reset(seed, &start, &settings)?;
        let (hints, told_override) =
            crate::facts::override_told(&hello.hints, extra.told_file.as_deref());
        let nf = extra.fields;
        let header = Header {
            protocol: PROTOCOL.into(),
            game: hello.game.clone(),
            game_version: hello.game_version.clone(),
            git: git_rev(&game.live_workdir()),
            seed,
            start,
            settings,
            tick_rate: hello.tick_rate,
            screen: hello.screen,
            mode,
            hash_interval: game.cfg.hash_interval,
            strict,
            created,
            event_kinds: hello.event_kinds.clone(),
            hints,
            turn_based: hello.turn_based,
            build,
            core: Some(CoreStamp::current()),
            agent: agent_ref(),
            parent: None,
            facts: Some(
                extra
                    .facts
                    .unwrap_or_else(|| crate::facts::Facts::default_for(mode, strict))
                    .names(),
            ),
            profile: crate::facts::infer_profile(game.cfg.profile.as_deref(), &hello.event_kinds),
            auto_advance: extra.auto_advance,
            told_override,
            experience_window: nf.experience_window,
            memory: nf.memory,
            who: nf.who,
            preset: nf.preset,
            config: nf.config,
            overrides: nf.overrides,
            lexicon: nf.lexicon,
        };
        // The run is created in the database first; the directory is then written by the projection writer, so a
        // fresh run's files come from the database from the first moment. A crash leaves an empty directory, one
        // with only `run.id` (the next acquire writes the files), or nothing.
        let opening_events = opening
            .into_iter()
            .map(|e| {
                event_row(
                    &header,
                    &TraceEvent {
                        tick: 0,
                        t_ms: 0,
                        kind: EventKind::Game(e.kind),
                        span: e.span,
                        data: e.data,
                        sources: e.sources,
                    },
                )
            })
            .collect::<Result<Vec<_>>>()?;
        let hash0 = adapter.state_hash()?;
        if hash0.tick != 0 {
            bail!("adapter hashed tick {}, expected 0", hash0.tick);
        }
        let workspace = crate::store::workspace_for(&game.runs_dir())?;
        let mut conn = crate::store::open(&workspace)?;
        let row =
            crate::run_store::new_run_row(&header, dir, extra.store, opening_events, hash0.hash)?;
        let id = crate::store::runs::create_run(&mut conn, &row)?;
        let linked = (|| -> Result<crate::store::lock::RunLock> {
            crate::store::runs::write_run_id(dir, &id)?;
            let lock = crate::store::lock::RunLock::acquire(&workspace, &id, None)?;
            crate::store::export::project_run(&conn, &id, dir)?;
            Ok(lock)
        })();
        let lock = match linked {
            Ok(l) => l,
            Err(e) => {
                let _ = crate::store::commit::close_run(
                    &mut conn,
                    &id,
                    crate::store::runs::EndReason::ClosedByHarness,
                ); // no orphan stays open
                return Err(e);
            }
        };
        let mut run = Run::engine(dir, header, hello, adapter, 0);
        run.last_hash_tick = Some(0);
        run.store = Some(Store::new(conn, id, lock, 0, 0, ends));
        Ok(run)
    }

    /// A run around a live adapter at `tick`, with no store link (the callers add it).
    pub(crate) fn engine(
        dir: &Path,
        header: Header,
        hello: Hello,
        adapter: Adapter,
        tick: u64,
    ) -> Run {
        Run {
            dir: dir.to_path_buf(),
            header,
            hello,
            adapter: Some(adapter),
            tick,
            last_hash_tick: None,
            closed: false,
            invocation: Invocation::from_env(),
            harness: false,
            autocommit: false,
            died: false,
            over: false,
            stop_if: vec![],
            stopped: None,
            cut: false,
            store: None,
            watch: None,
        }
    }

    /// Spawn a fresh adapter, reset with the header's parameters and replay every input,
    /// verifying every recorded hash and each tick's events. Perceives at each `observe` tick
    /// (in the run's mode). Writes nothing.
    pub fn replay(dir: &Path, game: &Game, observe: &[u64]) -> Result<(Run, Replayed)> {
        Run::replay_with(dir, game, observe, false)
    }

    /// `replay`, also calling `layout` at each observed tick when the adapter has the capability.
    pub fn replay_with(
        dir: &Path,
        game: &Game,
        observe: &[u64],
        layout: bool,
    ) -> Result<(Run, Replayed)> {
        Run::replay_as(dir, game, observe, layout, None)
    }

    /// `replay_with`, perceiving in `mode` instead of the run's own when given.
    pub fn replay_as(
        dir: &Path,
        game: &Game,
        observe: &[u64],
        layout: bool,
        mode: Option<Mode>,
    ) -> Result<(Run, Replayed)> {
        let trace = read_jsonl(&dir.join(TRACE))?;
        Self::replay_records(dir, game, observe, layout, mode, &trace)
    }

    /// Verify exactly these trace records so a score can consume the same snapshot.
    pub fn replay_records(
        dir: &Path,
        game: &Game,
        observe: &[u64],
        layout: bool,
        mode: Option<Mode>,
        trace: &[TraceRecord],
    ) -> Result<(Run, Replayed)> {
        let e = match Run::replay_inner(dir, game, observe, layout, mode, trace) {
            Ok(r) => return Ok(r),
            Err(e) => e,
        };
        // On a hash mismatch with a state_dump adapter, say what differs.
        match e
            .downcast_ref::<HashMismatch>()
            .and_then(|m| crate::dump::diagnose(dir, game, m.tick, m.last_ok))
        {
            Some(d) => Err(anyhow::anyhow!("{e:#}\n{d}")),
            None => Err(e),
        }
    }

    fn replay_inner(
        dir: &Path,
        game: &Game,
        observe: &[u64],
        layout: bool,
        mode: Option<Mode>,
        trace: &[TraceRecord],
    ) -> Result<(Run, Replayed)> {
        let Some(TraceRecord::Header(header)) = trace.first().cloned() else {
            bail!("{}: first line is not a header", dir.join(TRACE).display());
        };
        let closed = trace.iter().any(
            |r| matches!(r, TraceRecord::Event(e) if e.kind == EventKind::Core(CoreKind::RunEnd)),
        );
        let inputs: Vec<InputRecord> = read_jsonl(&dir.join(INPUTS))?;
        let hashes: Vec<HashRecord> = read_jsonl(&dir.join(HASHES))?;
        if hashes.is_empty() {
            bail!("{}: no hashes recorded, nothing to verify", dir.display());
        }
        if hashes.windows(2).any(|w| w[1].tick <= w[0].tick) {
            bail!(
                "{}: hash ticks are not increasing",
                dir.join(HASHES).display()
            );
        }

        let (mut adapter, hello) = Adapter::spawn(&game.cfg.adapter, &game.workdir())?;
        if hello.game != header.game {
            bail!(
                "run is for game {:?}, adapter is {:?}",
                header.game,
                hello.game
            );
        }
        if hello.game_version != header.game_version || hello.tick_rate != header.tick_rate {
            crate::lexicon::warn(&format!(
                "warning: recorded with {} v{} at {} Hz, replaying with v{} at {} Hz",
                header.game,
                header.game_version,
                header.tick_rate,
                hello.game_version,
                hello.tick_rate
            ));
        }
        let git = git_rev(&game.workdir());
        if header.build.is_none() && git != header.git {
            crate::lexicon::warn(&format!(
                "warning: recorded at git {:?}, replaying at {:?}",
                header.git, git
            ));
        }
        let mode = mode.unwrap_or(header.mode);
        check_mode(&hello, mode)?;
        let opening = adapter.reset(header.seed, &header.start, &header.settings)?;
        // A recording that does not declare the experimental flight kinds ignores them in the replay (11.3, replay consumers).
        let undeclared: Vec<&str> = crate::facts::EXPERIENCE_KINDS
            .into_iter()
            .filter(|k| !header.event_kinds.iter().any(|d| d.kind == *k))
            .collect();
        let mut added: BTreeMap<String, usize> = BTreeMap::new();
        let mut drop_added = |evs: Vec<Event>| -> Vec<Event> {
            evs.into_iter()
                .filter(|e| {
                    let new = undeclared.contains(&e.kind.as_str());
                    if new {
                        *added.entry(e.kind.clone()).or_default() += 1;
                    }
                    !new
                })
                .collect()
        };
        let opening = drop_added(opening);

        // Recorded game events per tick, as sorted canonical strings (order within a tick is free).
        let mut recorded: BTreeMap<u64, Vec<String>> = BTreeMap::new();
        for r in trace {
            if let TraceRecord::Event(e) = r
                && let EventKind::Game(kind) = &e.kind
            {
                recorded
                    .entry(e.tick)
                    .or_default()
                    .push(canonical(kind, &e.span, &e.data));
            }
        }
        recorded.values_mut().for_each(|v| v.sort());
        compare_events(&recorded, &opening, 0, 0)?;

        let mut stops: BTreeSet<u64> = hashes.iter().map(|h| h.tick).collect();
        stops.extend(observe.iter().copied());
        let mut observed = vec![];
        let mut tick = 0u64;
        let mut next = 0usize; // index of the next hash to verify
        let mut last_ok: Option<u64> = None;
        let layout = layout && hello.capabilities.contains(&Capability::Layout);
        let mut at_stop =
            |adapter: &mut Adapter, tick: u64, observed: &mut Vec<Sample>| -> Result<()> {
                verify(adapter, &hashes, &mut next, &mut last_ok, tick)
                    .with_context(|| format!("verifying tick {tick}"))?;
                if observe.binary_search(&tick).is_ok() {
                    let perception = adapter
                        .perceive(mode)
                        .with_context(|| format!("perceiving tick {tick}"))?;
                    let layout = if layout {
                        Some(
                            adapter
                                .layout()
                                .with_context(|| format!("layout at tick {tick}"))?,
                        )
                    } else {
                        None
                    };
                    observed.push(Sample {
                        tick,
                        perception,
                        layout,
                    });
                }
                Ok(())
            };
        at_stop(&mut adapter, 0, &mut observed)?;
        for input in &inputs {
            let mut left = u64::from(input.frames);
            while left > 0 {
                let chunk = match stops.range(tick + 1..).next() {
                    Some(&s) => (s - tick).min(left),
                    None => left,
                };
                let events = adapter
                    .step(&hello, &input.buttons, chunk as u32, tick)
                    .with_context(|| format!("replaying from tick {tick}"))?;
                let events = drop_added(events);
                compare_events(&recorded, &events, tick + 1, tick + chunk)?;
                tick += chunk;
                left -= chunk;
                at_stop(&mut adapter, tick, &mut observed)?;
            }
        }
        if let Some(h) = hashes.get(next) {
            bail!(
                "hash recorded at tick {} but inputs end at tick {tick}",
                h.tick
            );
        }
        if let Some((&t, _)) = recorded.range(tick + 1..).next() {
            bail!("trace has events at tick {t} but inputs end at tick {tick}");
        }
        let last_hash_tick = hashes.last().map(|h| h.tick);
        // hashes.jsonl must hold every multiple of hash_interval (PROTOCOL: hashes.jsonl); a deleted line is a deleted check
        let n = header.hash_interval;
        if n > 0 {
            let have: BTreeSet<u64> = hashes.iter().map(|h| h.tick).collect();
            if let Some(t) = (0..=tick).step_by(n as usize).find(|t| !have.contains(t)) {
                bail!(
                    "{}: no hash recorded at tick {t} (hash_interval {n}): the hash file is missing lines",
                    dir.join(HASHES).display()
                );
            }
        }
        check_acts(trace, &inputs, tick)?;
        let failed = trace.iter().any(|r| matches!(r, TraceRecord::Event(e) if e.kind == EventKind::Core(CoreKind::RunEnd) && e.data["reason"] == "adapter_error"));
        let unhashed_tail = last_hash_tick.filter(|&h| h < tick && !failed);
        let replayed = Replayed {
            ticks: tick,
            hashes: hashes.len(),
            observed,
            added,
            unhashed_tail,
        };
        let mut run = Run::engine(dir, header, hello, adapter, tick);
        run.last_hash_tick = last_hash_tick;
        run.closed = closed;
        Ok((run, replayed))
    }

    /// A fresh adapter replayed through tick `until` (inputs split as needed, nothing verified),
    /// with the game events of ticks after `collect_after`.
    pub fn replay_prefix(
        dir: &Path,
        game: &Game,
        until: u64,
        collect_after: u64,
    ) -> Result<(Adapter, Hello, Vec<Event>)> {
        let Some(TraceRecord::Header(header)) = read_jsonl::<TraceRecord>(&dir.join(TRACE))?
            .into_iter()
            .next()
        else {
            bail!("{}: first line is not a header", dir.join(TRACE).display());
        };
        let inputs: Vec<InputRecord> = read_jsonl(&dir.join(INPUTS))?;
        let (mut adapter, hello) = Adapter::spawn(&game.cfg.adapter, &game.workdir())?;
        let opening = adapter.reset(header.seed, &header.start, &header.settings)?;
        let (mut tick, mut events) = (0u64, vec![]);
        events.extend(opening.into_iter().filter(|e| e.tick > collect_after));
        for input in &inputs {
            if tick >= until {
                break;
            }
            let frames = u64::from(input.frames).min(until - tick);
            events.extend(
                adapter
                    .step(&hello, &input.buttons, frames as u32, tick)?
                    .into_iter()
                    .filter(|e| e.tick > collect_after),
            );
            tick += frames;
        }
        if tick < until {
            bail!("inputs end at tick {tick}, before {until}");
        }
        Ok((adapter, hello, events))
    }

    fn adapter(&mut self) -> &mut Adapter {
        self.adapter
            .as_mut()
            .expect("adapter alive while the run is open")
    }

    /// Consecutive buttonless steps of at most 2 frames at the end of inputs.jsonl.
    pub fn trailing_idle_steps(&self) -> Result<usize> {
        let inputs: Vec<InputRecord> = read_jsonl(&self.dir.join(INPUTS))?;
        Ok(inputs
            .iter()
            .rev()
            .take_while(|i| i.buttons.is_empty() && i.frames <= 2)
            .count())
    }

    /// Whether the last recorded input held `button`, so that holding it now would not be a new press.
    pub fn holds(&self, button: &str) -> Result<bool> {
        // only the end of the file: this is asked before every press, and a run can be long
        let mut file = std::fs::File::open(self.dir.join(INPUTS))?;
        let len = file.metadata()?.len();
        file.seek(SeekFrom::Start(len.saturating_sub(65_536)))?;
        let mut tail = vec![];
        file.read_to_end(&mut tail)?;
        let tail = String::from_utf8_lossy(&tail);
        let Some(line) = tail.lines().rfind(|l| !l.trim().is_empty()) else {
            return Ok(false);
        };
        let last: InputRecord = serde_json::from_str(line)?;
        Ok(last.buttons.iter().any(|b| b == button))
    }

    /// Nothing more of the call may run: the player died, the run met its end, the call's own `stop-if` was met, or the run is closed.
    pub fn halted(&self) -> bool {
        self.died || self.over || self.stopped.is_some() || self.closed
    }

    pub(crate) fn clear_halt(&mut self) {
        (self.died, self.over, self.stopped, self.cut) = (false, false, None, false);
    }

    /// `tip` names a harness hint shown with this step; it is recorded in the act event.
    pub fn step(
        &mut self,
        buttons: &[String],
        frames: u32,
        tip: Option<&str>,
    ) -> Result<Vec<Event>> {
        self.step_until(buttons, frames, None, tip)
    }

    /// Step up to `frames`, stopping early after the first tick with an event matching `until`
    /// (`(name, predicate)`) or after a death. Recorded as one plain input of the frames actually stepped.
    ///
    /// The records are appended to the run directory (the observation is built from them) and collected in the
    /// store link's pending outcome; nothing is in the database until `commit_call` (or, with `autocommit`, until
    /// this method returns). On adapter failure nothing of the step is kept and the run is closed.
    pub fn step_until(
        &mut self,
        buttons: &[String],
        frames: u32,
        until: Option<Until>,
        tip: Option<&str>,
    ) -> Result<Vec<Event>> {
        self.ensure_steppable()?;
        self.clear_halt();
        // Mark before stepping so any failure below leaves the engine stale on rollback.
        self.store_mut()?.mark_dirty();
        let start = self.tick;
        let requested = u64::from(frames);
        let wall_start = now_ms();
        match self.drive(buttons, frames, until.map(|u| u.1)) {
            Ok(Driven {
                tick,
                events,
                hashes,
                died,
                over,
                stopped,
            }) => {
                let frames = (tick - start) as u32;
                let mut data = json!({"buttons": buttons, "frames": frames});
                if let Some((name, _)) = until {
                    data["until"] = json!(name);
                }
                if let Some(t) = tip {
                    data["tip"] = json!(t);
                }
                if self.harness {
                    data["source"] = json!("harness");
                }
                let act = self.event(self.tick, EventKind::Core(CoreKind::Act), data);
                let mut trace = vec![TraceRecord::Event(act)];
                for e in &events {
                    trace.push(TraceRecord::Event(
                        self.event(e.tick, EventKind::Game(e.kind.clone()), e.data.clone())
                            .span(e.span.clone())
                            .sources(e.sources.clone()),
                    ));
                }
                let rows = trace
                    .iter()
                    .map(|r| {
                        if let TraceRecord::Event(e) = r {
                            event_row(&self.header, e)
                        } else {
                            unreachable!("only events")
                        }
                    })
                    .collect::<Result<Vec<_>>>()?;
                let input = InputRow {
                    start_tick: start,
                    ticks: u64::from(frames),
                    buttons: serde_json::to_string(buttons)?,
                };
                append(
                    &self.dir.join(INPUTS),
                    &[InputRecord {
                        buttons: buttons.to_vec(),
                        frames,
                    }],
                )?;
                append(&self.dir.join(TRACE), &trace)?;
                append(&self.dir.join(HASHES), &hashes)?;
                let wall_end = now_ms();
                let stamp = WallStamp {
                    tick: start,
                    frames,
                    wall_start: wall_start.clone(),
                    wall_end: wall_end.clone(),
                    command: self.invocation.command.clone(),
                    agent_session: self.invocation.agent_session.clone(),
                };
                append(&self.dir.join(WALL), &[stamp])?;
                if let Some(h) = hashes.last() {
                    self.last_hash_tick = Some(h.tick);
                }
                self.tick = tick;
                (self.died, self.over, self.stopped) = (died, over, stopped);
                self.cut = self.halted() && u64::from(frames) < requested;
                let st = self.store_mut()?;
                st.pending.inputs.push(input);
                st.pending.events.extend(rows);
                st.pending
                    .hashes
                    .extend(hashes.into_iter().map(|h| (h.tick, h.hash)));
                st.pending.wall_start.get_or_insert(wall_start);
                st.pending.wall_end = Some(wall_end);
                if self.autocommit {
                    let action = autocommit_action(buttons, frames, until.map(|u| u.0));
                    self.commit_call(&action, "")?;
                }
                Ok(events)
            }
            Err(e) => Err(self.fail(e)),
        }
    }

    /// Run the step in chunks that stop at every multiple of hash_interval.
    /// With `until`, steps one frame at a time and stops after the first tick with a matching event.
    /// A chunk that holds a death (an event of the standard kind `fail`, by the header's mapping, never by the
    /// raw kind name) is the last one: the input stops there and the last flag is true. This is the single rule
    /// for what a step is, so it applies to every step: a player's, autoplay's and `--auto-advance`'s.
    /// The same holds for what ends the run: with a goal or a losing event the step also goes one frame at a time and stops on the tick
    /// of that event, and no step passes the run's last tick (`over`; the commit then closes the run).
    fn drive(
        &mut self,
        buttons: &[String],
        frames: u32,
        until: Option<&dyn Fn(&Event) -> bool>,
    ) -> Result<Driven> {
        let n = self.header.hash_interval;
        let ends = std::mem::take(&mut self.store_mut()?.ends);
        let r = self.drive_to(buttons, frames, until, &ends, n);
        self.store_mut()?.ends = ends;
        r
    }

    fn drive_to(
        &mut self,
        buttons: &[String],
        frames: u32,
        until: Option<&dyn Fn(&Event) -> bool>,
        ends: &crate::run_store::Endings,
        n: u64,
    ) -> Result<Driven> {
        let (mut tick, mut left) = (self.tick, u64::from(frames));
        if let Some(last) = ends.last_tick {
            left = left.min(last.saturating_sub(tick));
        }
        let (mut events, mut hashes) = (vec![], vec![]);
        let hello = self.hello.clone();
        let fail_kinds = crate::run_store::fail_kinds(&self.header);
        let (mut died, mut over, mut stopped) = (false, false, None);
        while left > 0 {
            let chunk = if until.is_some() || !ends.events.is_empty() || !self.stop_if.is_empty() {
                1
            } else {
                ((tick / n + 1) * n - tick).min(left)
            };
            let got = self.adapter().step(&hello, buttons, chunk as u32, tick)?;
            let hit = until.is_some_and(|f| got.iter().any(f));
            died = got.iter().any(|e| fail_kinds.contains(&e.kind));
            over = got.iter().any(|e| ends.events.iter().any(|u| u.matches(e)));
            stopped = got
                .iter()
                .find(|e| self.stop_if.iter().any(|u| u.matches(e)))
                .map(|e| (e.kind.clone(), e.tick));
            events.extend(got);
            tick += chunk;
            left -= chunk;
            over |= ends.last_tick == Some(tick);
            if tick % n == 0 {
                hashes.push(self.fetch_hash(tick)?);
            }
            if hit || died || over || stopped.is_some() {
                break;
            }
        }
        Ok(Driven {
            tick,
            events,
            hashes,
            died,
            over,
            stopped,
        })
    }

    pub fn perceive(&mut self) -> Result<Perception> {
        let mode = self.header.mode;
        self.adapter().perceive(mode).map_err(|e| self.fail(e))
    }

    pub fn layout(&mut self) -> Result<LayoutResponse> {
        self.adapter().layout().map_err(|e| self.fail(e))
    }

    /// The state hash of the current tick, recorded nowhere (`hash`).
    pub fn current_hash(&mut self) -> Result<HashRecord> {
        let tick = self.tick;
        self.fetch_hash(tick).map_err(|e| self.fail(e))
    }

    /// Hash the current tick for the step being built, unless this tick is already hashed. Every committed step
    /// carries the hash at its last tick, so a run closed at any step replays with no unhashed tail.
    pub(crate) fn seal_tick(&mut self) -> Result<()> {
        let tick = self.tick;
        if self.last_hash_tick == Some(tick) {
            return Ok(());
        }
        let h = self.fetch_hash(tick).map_err(|e| self.fail(e))?;
        self.store_mut()?.mark_dirty();
        append(&self.dir.join(HASHES), std::slice::from_ref(&h))?;
        self.store_mut()?.pending.hashes.push((h.tick, h.hash));
        self.last_hash_tick = Some(tick);
        Ok(())
    }

    fn fetch_hash(&mut self, tick: u64) -> Result<HashRecord> {
        let r = self.adapter().state_hash()?;
        if r.tick != tick {
            bail!("adapter hashed tick {}, expected {tick}", r.tick);
        }
        Ok(HashRecord { tick, hash: r.hash })
    }

    /// Stop driving the run: `quit` also closes it (reason `quit`). A run with records that were never
    /// committed is an error, not a silent loss.
    pub fn finish(self, quit: bool) -> Result<()> {
        self.finish_as(quit.then_some(crate::store::runs::EndReason::Quit))
    }

    /// `finish`, closing the run with `reason` first when one is given and the run is still open.
    pub fn finish_as(mut self, reason: Option<crate::store::runs::EndReason>) -> Result<()> {
        self.refuse_pending()?;
        if let Some(r) = reason.filter(|_| !self.closed) {
            self.close_in_store(r)?;
        }
        // A run the adapter failed in has no adapter left (it was killed when the run was closed).
        match self.adapter.take() {
            Some(a) => a.quit(),
            None => Ok(()),
        }
    }

    /// Stop the adapter; anything not committed is dropped (and the run directory rebuilt from the database).
    pub fn abandon(mut self) {
        self.discard_pending("the run was abandoned");
        if let Some(a) = self.adapter.take() {
            let _ = a.quit();
        }
    }

    /// The adapter failed: it is killed, the call's uncommitted records are dropped, and the run is closed
    /// `adapter_failed` in the store (the projection then ends with a `run_end` of reason `adapter_error`).
    pub(crate) fn fail(&mut self, err: anyhow::Error) -> anyhow::Error {
        self.adapter = None; // kills it
        let closed = self.close_failed();
        self.closed = true;
        match closed {
            Ok(()) => err.context(format!("run closed at tick {}", self.tick)),
            Err(w) => err.context(format!("also failed to record the close: {w:#}")),
        }
    }

    /// Append a core event (`decision`, `goal`) at the current tick; it is committed with the next step.
    /// Replay ignores core kinds.
    pub fn record_core(&mut self, kind: CoreKind, data: serde_json::Value) -> Result<()> {
        self.ensure_steppable()?;
        let e = self.event(self.tick, EventKind::Core(kind), data);
        let row = event_row(&self.header, &e)?;
        self.store_mut()?.mark_dirty();
        append(&self.dir.join(TRACE), &[TraceRecord::Event(e)])?;
        self.store_mut()?.pending.events.push(row);
        Ok(())
    }

    fn event(&self, tick: u64, kind: EventKind, data: serde_json::Value) -> TraceEvent {
        TraceEvent {
            tick,
            t_ms: tick * 1000 / u64::from(self.header.tick_rate),
            kind,
            span: None,
            data,
            sources: None,
        }
    }
}

/// The step text of a step that is its own call (autoplay): the same words a player would send.
fn autocommit_action(buttons: &[String], frames: u32, until: Option<&str>) -> String {
    match (buttons.is_empty(), until) {
        (_, Some(u)) => format!("wait-until {u} --max {frames}"),
        (true, None) => format!("wait {frames}"),
        (false, None) => format!("hold {} {frames}", buttons.join(" ")),
    }
}

impl TraceEvent {
    fn span(mut self, span: Option<String>) -> Self {
        self.span = span;
        self
    }

    fn sources(mut self, sources: Option<Sources>) -> Self {
        self.sources = sources;
        self
    }
}

/// The trace's `act` events must tile the ticks exactly as inputs.jsonl does (start tick, frames, buttons): every
/// input is written together with its act, so a changed input or act cannot pass unnoticed even when the
/// change leaves the game state alone (an unused button).
fn check_acts(trace: &[TraceRecord], inputs: &[InputRecord], total: u64) -> Result<()> {
    let mut held: Vec<(u64, &[String])> = vec![]; // (end tick, buttons) per input
    let mut end = 0u64;
    for i in inputs {
        end += u64::from(i.frames);
        held.push((end, &i.buttons));
    }
    let mut next = 0u64;
    for r in trace {
        let TraceRecord::Event(e) = r else { continue };
        if e.kind != EventKind::Core(CoreKind::Act) {
            continue;
        }
        let frames = e.data["frames"].as_u64().unwrap_or(0);
        if e.tick != next {
            bail!(
                "act at tick {} but the previous acts end at tick {next}: trace.jsonl and inputs.jsonl disagree",
                e.tick
            );
        }
        let want: Vec<&str> = e.data["buttons"]
            .as_array()
            .map_or(vec![], |b| b.iter().filter_map(|x| x.as_str()).collect());
        let mut at = e.tick;
        while at < e.tick + frames {
            let Some((end, got)) = held.iter().find(|(end, _)| *end > at) else {
                bail!("act at tick {} runs past the inputs", e.tick)
            };
            if got.iter().map(String::as_str).collect::<Vec<_>>() != want {
                bail!(
                    "act at tick {} says buttons {want:?} but inputs.jsonl holds {got:?} at tick {at}",
                    e.tick
                );
            }
            at = (*end).min(e.tick + frames);
        }
        next += frames;
    }
    if next != total {
        bail!(
            "acts cover {next} ticks, inputs.jsonl {total}: trace.jsonl and inputs.jsonl disagree"
        );
    }
    Ok(())
}

fn canonical(kind: &str, span: &Option<String>, data: &serde_json::Value) -> String {
    json!([kind, span, data]).to_string() // serde_json maps are sorted: canonical
}

/// Compare replayed events in `lo..=hi` with the recorded ones, per tick, as multisets.
fn compare_events(
    recorded: &BTreeMap<u64, Vec<String>>,
    events: &[Event],
    lo: u64,
    hi: u64,
) -> Result<()> {
    let mut replayed: BTreeMap<u64, Vec<String>> = BTreeMap::new();
    for e in events {
        replayed
            .entry(e.tick)
            .or_default()
            .push(canonical(&e.kind, &e.span, &e.data));
    }
    replayed.values_mut().for_each(|v| v.sort());
    let ticks: BTreeSet<u64> = recorded
        .range(lo..=hi)
        .map(|(t, _)| *t)
        .chain(replayed.keys().copied())
        .collect();
    for t in ticks {
        let (a, b) = (recorded.get(&t), replayed.get(&t));
        if a != b {
            let show = |v: Option<&Vec<String>>| v.map_or("[]".to_string(), |v| v.join(", "));
            bail!(
                "event mismatch at tick {t}: recorded {}, replayed {}",
                show(a),
                show(b)
            );
        }
    }
    Ok(())
}

/// A replayed hash differing from the recorded one (kept typed so `replay` can diagnose it).
#[derive(Debug)]
struct HashMismatch {
    tick: u64,
    last_ok: Option<u64>,
    msg: String,
}

impl std::fmt::Display for HashMismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.msg)
    }
}

impl std::error::Error for HashMismatch {}

/// Verify every recorded hash at `tick`, advancing `next`.
fn verify(
    adapter: &mut Adapter,
    hashes: &[HashRecord],
    next: &mut usize,
    last_ok: &mut Option<u64>,
    tick: u64,
) -> Result<()> {
    while let Some(h) = hashes.get(*next).filter(|h| h.tick == tick) {
        let got = adapter.state_hash()?;
        if got.hash != h.hash {
            let since = last_ok.map_or("none".to_string(), |t| format!("tick {t}"));
            let msg = format!(
                "hash mismatch at tick {tick} (last match: {since}): recorded {}, replayed {}",
                h.hash, got.hash
            );
            return Err(HashMismatch {
                tick,
                last_ok: *last_ok,
                msg,
            }
            .into());
        }
        *last_ok = Some(tick);
        *next += 1;
    }
    Ok(())
}

/// The adapter's declared defaults overlaid with gruesight.toml; unknown keys are refused.
pub fn merge_settings(hello: &Hello, overrides: &Object) -> Result<Object> {
    let Some(defaults) = &hello.settings else {
        return Ok(overrides.clone());
    };
    if let Some(k) = overrides.keys().find(|k| !defaults.contains_key(*k)) {
        let known: Vec<&String> = defaults.keys().collect();
        bail!("unknown setting {k:?} in gruesight.toml; the adapter accepts {known:?}");
    }
    let mut merged = defaults.clone();
    merged.extend(overrides.clone());
    Ok(merged)
}

fn check_mode(hello: &Hello, mode: Mode) -> Result<()> {
    if !hello.capabilities.contains(&mode.capability()) {
        bail!("adapter lacks the {:?} capability", mode.capability());
    }
    Ok(())
}

pub(crate) fn new_run_dir(runs: &Path, base: &str) -> Result<PathBuf> {
    fs::create_dir_all(runs).with_context(|| format!("creating {}", runs.display()))?;
    for n in 1.. {
        let dir = runs.join(if n == 1 {
            base.to_string()
        } else {
            format!("{base}-{n}")
        });
        match fs::create_dir(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e).with_context(|| format!("creating {}", dir.display())),
        }
    }
    unreachable!()
}

fn git_rev(dir: &Path) -> Option<String> {
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
    };
    let rev = git(&["rev-parse", "HEAD"])?;
    let dirty = !git(&["status", "--porcelain", "--untracked-files=no"])?.is_empty();
    Some(if dirty { format!("{rev}-dirty") } else { rev })
}

pub(crate) fn append<T: Serialize>(path: &Path, records: &[T]) -> Result<()> {
    let mut f = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .with_context(|| crate::player_text::opening(path))?;
    let mut buf = String::new();
    for r in records {
        buf += &serde_json::to_string(r)?;
        buf.push('\n');
    }
    f.write_all(buf.as_bytes())
        .with_context(|| format!("writing {}", path.display()))
}

pub fn read_jsonl<T: DeserializeOwned>(path: &Path) -> Result<Vec<T>> {
    let f = fs::File::open(path).with_context(|| crate::player_text::opening(path))?;
    let mut out = vec![];
    for (i, line) in BufReader::new(f).lines().enumerate() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        out.push(
            serde_json::from_str(&line).with_context(|| format!("{}:{}", path.display(), i + 1))?,
        );
    }
    Ok(out)
}
