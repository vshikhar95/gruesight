//! `run.timeline`, `run.observations` and `run.group` (backend.md §3.3, §3.4; hux §2.3-§2.5, §3.4a). Everything
//! here is derived from files: `trace.jsonl`, `wall.jsonl`, `agent.jsonl`, `feedback.jsonl`, `checks.json`, the
//! notebook and `frames/`. Nothing replays.
//!
//! # What B2 must add
//!
//! B1 reports `not_replayed` for every reconstructible group and `text: None`. B2 fills the same shapes:
//! - one `Run::replay_with` pass over all observation ticks (`Group::observation_tick`), not one replay per group;
//! - the observation text through `View::of_run`, with `strict` and `facts` parsed from the group's argv
//!   (`--strict`, `--facts`), so the text is the one the agent saw;
//! - the observation cache, keyed by (inode, size, mtime_ns) of `inputs.jsonl` and `trace.jsonl` plus the core sha;
//! - the replay semaphore (one replay at a time, `busy` otherwise);
//! - `obs_sha256` of the observation, to tell `identical` from `differs` against the recorded `look`
//!   (hux §6), which replaces `not_replayed` by `reconstructed|identical|differs|replay_failed`.
//!
//! # Spec gaps
//!
//! - `not_replayed` is not in backend.md §3.4's status list; it is the B1 status of a reconstructible group.
//! - `kind` of a note (the judge label) is always `None`: no `.kinds.jsonl` exists yet.
//! - A feedback tick belongs to the first group whose `tick_to` is at or past it (the last group takes the rest),
//!   so a boundary tick is in one group only; the spec does not say.
//! - Model requests of tool calls with no `acts` (`look`, `help`) are in no group: the timeline's `unattributed`
//!   holds them, so the group costs plus `unattributed` are `rules::cost`. Two tool calls of one request share it:
//!   only the first group lists it.
//! - Model turns come from the database (`model_turns`, `turn_calls`) for every kind of player. A turn belongs to the step its first call
//!   made (a planner's goal: to the step that began at its tick); the timeline's `other_turns` lists the rest (looks, closing words, the
//!   note writer). Without stored turns the requests come from agent.jsonl, which has no text (`not_stored`). The reasoning a
//!   provider returned comes from the player's `log.jsonl`, not the database.

use super::Ctx;
use super::author::{Author, Authored, NO_REASONING, REASONING, authored, not_stored};
use super::envelope::{ApiError, Untrusted, UntrustedJson, limit, page, strip_paths};
use super::ids::{RunRef, numbered};
use super::rules::{self, Feedback, Trace};
use super::stored;
use crate::protocol::{
    AgentEvent, AgentKind, CoreKind, EventKind, StandardKind, WallStamp, Window,
};
use crate::settings::{RunSettings, confine};
use crate::store::turns::Turn;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;

const PAGE: usize = 500;
const MAX_PAGE: usize = 1000;
/// Rule 2's merge window (hux §2.3): the next line starts at least 0 and less than this many ms after the previous one ended.
const MERGE_GAP_MS: i64 = 50;

// ---------------------------------------------------------------- grouping

/// Model requests that are in no group, and their cost (8 decimal places).
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct Unattributed {
    pub requests: u64,
    pub cost_usd: f64,
}

/// One group before it is rendered: its wall lines (by tick), the `tool_call` that claimed them, and that call's
/// model requests.
#[derive(Debug, Clone)]
struct G {
    /// A stored step: its `lines[0].command` is what the agent typed, never a harness argv.
    stored: bool,
    lines: Vec<WallStamp>,
    call: Option<AgentEvent>,
    reqs: Vec<AgentEvent>,
    /// Indexes into the stored turns: those this step belongs to, and whether it is the turn's first step (the one its cost counts on).
    turns: Vec<(usize, bool)>,
}

impl G {
    fn from(&self) -> u64 {
        self.lines[0].tick
    }
    fn to(&self) -> u64 {
        self.lines.last().map_or(0, |l| l.tick + l.frames as u64)
    }
    fn argv(&self) -> Option<&str> {
        self.lines[0].command.as_deref()
    }
}

/// The token after the playtrace binary in an argv.
fn subcommand(argv: &str) -> Option<&str> {
    let mut it = argv.split_whitespace();
    it.find(|t| t.rsplit('/').next() == Some("playtrace"))?;
    it.next()
}

/// A path token (or a `--flag=<path>` token): a `;` in it is part of a name, not a step separator.
fn is_path(t: &str) -> bool {
    let v = if t.starts_with("--") {
        t.split_once('=').map_or(t, |(_, v)| v)
    } else {
        t
    };
    v.starts_with('/') || v.starts_with("…/")
}

/// An `act` argv that runs several steps: a `;` outside a path token (`;`, `step;`, `30 right;step`), or the
/// flag `--until` (exact, or `--until=`). Tokens, not substrings: a `;` in a notebook path is not a batch.
fn is_batch(c: &str) -> bool {
    let mut it = c.split_whitespace();
    if it
        .find(|t| t.rsplit('/').next() == Some("playtrace"))
        .is_none()
        || it.next() != Some("act")
    {
        return false;
    }
    it.any(|t| t == "--until" || t.starts_with("--until=") || (t.contains(';') && !is_path(t)))
}

/// `session` and `autoplay` groups, and lines with no command, can't be rebuilt from `act` argv.
fn reconstructible(argv: Option<&str>) -> bool {
    argv.is_some_and(|c| !matches!(subcommand(c), Some("session" | "autoplay")))
}

fn gap_ms(prev: &WallStamp, next: &WallStamp) -> Option<i64> {
    Some(
        crate::agent::wall_ms(&next.wall_start).ok()?
            - crate::agent::wall_ms(&prev.wall_end).ok()?,
    )
}

/// hux §2.3: with agent.jsonl one group per `tool_call` that has `acts` (joined by wall tick, never by time);
/// lines no call claims, and runs without agent.jsonl, get one group per line, where a `;` or `--until` line
/// takes the following lines of the same `(command, agent_session)` that start within 50 ms.
fn group_lines(wall: &[WallStamp], agent: &[AgentEvent]) -> Vec<G> {
    let mut by_req: HashMap<&str, Vec<&AgentEvent>> = HashMap::new();
    for a in agent.iter().filter(|a| a.kind == AgentKind::ModelRequest) {
        if let Some(r) = a.request_id.as_deref() {
            by_req.entry(r).or_default().push(a);
        }
    }
    let mut out: Vec<G> = vec![];
    let mut owner: HashMap<u64, usize> = HashMap::new();
    for a in agent
        .iter()
        .filter(|a| a.kind == AgentKind::ToolCall && !a.acts.is_empty())
    {
        let reqs = a
            .request_id
            .as_deref()
            .and_then(|r| by_req.get(r))
            .map(|v| v.iter().map(|e| (*e).clone()).collect())
            .unwrap_or_default();
        for t in &a.acts {
            owner.entry(*t).or_insert(out.len());
        }
        out.push(G {
            stored: false,
            lines: vec![],
            call: Some(a.clone()),
            reqs,
            turns: vec![],
        });
    }
    let mut open: Option<usize> = None;
    for w in wall {
        if let Some(&i) = owner.get(&w.tick) {
            out[i].lines.push(w.clone());
            open = None;
            continue;
        }
        let merge = open.filter(|&i| {
            let prev = out[i].lines.last().expect("an open group has a line");
            prev.command.as_deref().is_some_and(is_batch)
                && prev.command == w.command
                && prev.agent_session == w.agent_session
                && gap_ms(prev, w).is_some_and(|g| (0..MERGE_GAP_MS).contains(&g))
        });
        match merge {
            Some(i) => out[i].lines.push(w.clone()),
            None => {
                open = Some(out.len());
                out.push(G {
                    stored: false,
                    lines: vec![w.clone()],
                    call: None,
                    reqs: vec![],
                    turns: vec![],
                });
            }
        }
    }
    out.retain(|g| !g.lines.is_empty());
    out.sort_by_key(G::from);
    // A request shared by several tool calls belongs to the first group only.
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for g in &mut out {
        let mine: BTreeSet<String> = g.reqs.iter().filter_map(|r| r.request_id.clone()).collect();
        g.reqs
            .retain(|r| r.request_id.as_ref().is_none_or(|id| !seen.contains(id)));
        seen.extend(mine);
    }
    out
}

/// A stored step as a one-line group: its action is the command, its ticks are the group's.
fn step_group(s: &stored::Step) -> G {
    let line = WallStamp {
        tick: s.tick_before,
        frames: u32::try_from(s.tick_after - s.tick_before).unwrap_or(u32::MAX),
        wall_start: s.wall_start.clone().unwrap_or_default(),
        wall_end: s.wall_end.clone().unwrap_or_default(),
        command: Some(s.action.clone()),
        agent_session: None,
    };
    G {
        stored: true,
        lines: vec![line],
        call: None,
        reqs: vec![],
        turns: vec![],
    }
}

/// The model that answered, else the one that was asked for.
fn turn_model(t: &Turn) -> Option<&String> {
    t.model_reported.as_ref().or(t.model_requested.as_ref())
}

/// A stored run's groups, one per step, each with the turns that made it, and the turns that made none.
fn join_turns(s: &stored::StoredRun) -> (Vec<G>, Vec<usize>) {
    let mut groups: Vec<G> = s.steps.iter().map(step_group).collect();
    let mut other = vec![];
    for (i, t) in s.turns.iter().enumerate() {
        let mut steps: Vec<u64> = t
            .calls
            .iter()
            .filter_map(|c| c.step.map(|(n, _)| n))
            .chain(t.step_seq)
            .collect();
        steps.sort_unstable();
        steps.dedup();
        let mut of: Vec<usize> = steps
            .iter()
            .filter_map(|n| s.steps.iter().position(|x| x.seq == *n))
            .collect();
        if of.is_empty() {
            of.extend(t.tick.and_then(|k| {
                s.steps
                    .iter()
                    .position(|x| x.tick_before == k && x.tick_after > k)
            }));
        }
        if of.is_empty() {
            other.push(i);
        }
        for (k, g) in of.into_iter().enumerate() {
            groups[g].turns.push((i, k == 0));
        }
    }
    (groups, other)
}

// ---------------------------------------------------------------- the run, read once

/// The reasoning in the tool loop's logs, by turn. The k-th turn of a role is the k-th line of its log (`turns ingest` made it from that line);
/// a log with another number of lines is not the one the turns came from, and gives nothing.
fn returned_reasoning(
    run: &RunRef,
    turns: &[Turn],
) -> Result<Vec<Option<Option<String>>>, ApiError> {
    let mut out = vec![None; turns.len()];
    for (role, log) in [
        ("player", "play/log.jsonl"),
        ("note_writer", "cycle/note/log.jsonl"),
        ("probe", "cycle/probe/log.jsonl"),
    ] {
        let of: Vec<usize> = (0..turns.len())
            .filter(|&i| turns[i].source == "tool_loop" && turns[i].role == role)
            .collect();
        let text = if of.is_empty() { None } else { run.read(log)? };
        let lines: Vec<Value> = text
            .iter()
            .flat_map(|t| numbered(t))
            .filter_map(|(_, l)| serde_json::from_str(l).ok())
            .filter(|l: &Value| l["event"].is_null())
            .collect();
        if lines.len() == of.len() {
            for (i, l) in of.into_iter().zip(lines) {
                out[i] = l.get("reasoning").map(|r| r.as_str().map(str::to_owned));
            }
        }
    }
    Ok(out)
}

struct Built {
    run: RunRef,
    trace: Trace,
    agent: Vec<AgentEvent>,
    groups: Vec<G>,
    /// Per stored turn: the reasoning its log line has (`Some(None)`: the provider returned none), or `None` when it was not recorded.
    reasoning: Vec<Option<Option<String>>>,
    /// Stored turns that belong to no step.
    other_turns: Vec<usize>,
    models: Vec<String>,
    human: bool,
    live: bool,
    end_tick: u64,
    /// A base-layer run's steps and observations from the workspace database; its groups are those steps.
    stored: Option<stored::StoredRun>,
    /// A run with a `run.id` whose rows could not be read: the groups below are the file-derived ones.
    store_warning: Option<String>,
}

impl Built {
    fn of(ctx: &Ctx, run_id: &str) -> Result<Built, ApiError> {
        let run = ctx.roots.run(run_id)?;
        let trace = rules::trace(&run)?;
        let (stored, store_warning) = match stored::run(&run) {
            Some(Ok(s)) => (Some(s), None),
            Some(Err(w)) => (None, Some(w)),
            None => (None, None),
        };
        let reasoning = stored
            .as_ref()
            .map_or(Ok(vec![]), |s| returned_reasoning(&run, &s.turns))?;
        let agent = rules::agent(&run)?;
        let (groups, other_turns) = match &stored {
            Some(s) => join_turns(s),
            None => (group_lines(&rules::wall(&run)?, &agent), vec![]),
        };
        let mut models = rules::models(&run, &agent)?;
        if models.is_empty() {
            let by: BTreeSet<&String> = stored
                .iter()
                .flat_map(|s| &s.turns)
                .filter(|t| t.role == "player" || t.role == "policy")
                .filter_map(turn_model)
                .collect();
            models = by.into_iter().cloned().collect();
        }
        let b = Built {
            models,
            human: rules::human(&run)?.is_some(),
            live: rules::live(&run),
            end_tick: rules::end_tick(&run)?,
            run,
            trace,
            agent,
            groups,
            reasoning,
            other_turns,
            stored,
            store_warning,
        };
        Ok(b)
    }

    fn turns(&self) -> &[Turn] {
        self.stored.as_ref().map_or(&[], |s| &s.turns)
    }

    /// Model requests that no group lists: the stored turns', else `agent.jsonl`'s.
    fn unattributed(&self) -> Unattributed {
        if !self.turns().is_empty() {
            let cost = self
                .other_turns
                .iter()
                .filter_map(|&i| ModelRequest::of_turn(&self.turns()[i]).cost_usd)
                .map(rules::units)
                .sum();
            return Unattributed {
                requests: self.other_turns.len() as u64,
                cost_usd: rules::usd(cost),
            };
        }
        let attributed: BTreeSet<&str> = self
            .groups
            .iter()
            .flat_map(|g| g.reqs.iter().filter_map(|r| r.request_id.as_deref()))
            .collect();
        let free: Vec<&AgentEvent> = self
            .agent
            .iter()
            .filter(|a| {
                a.kind == AgentKind::ModelRequest
                    && a.request_id
                        .as_deref()
                        .is_none_or(|r| !attributed.contains(r))
            })
            .collect();
        Unattributed {
            requests: free.len() as u64,
            cost_usd: rules::usd(
                free.iter()
                    .filter_map(|a| a.cost_usd)
                    .map(rules::units)
                    .sum(),
            ),
        }
    }

    fn id(&self, i: usize) -> String {
        format!("{}#{i}", self.run.id())
    }

    fn command(&self, g: &G) -> Authored {
        let Some(text) = g
            .call
            .as_ref()
            .and_then(|c| c.command.as_deref())
            .or(g.argv())
        else {
            return not_stored(None, "no command recorded");
        };
        self.written(Some(g), strip_paths(text))
    }

    /// Who wrote the group's text (`None`: a look before any group).
    fn author<'a>(&'a self, g: Option<&'a G>) -> Author<'a> {
        let stored = g.map_or(self.stored.is_some(), |g| g.stored);
        if stored {
            // Typed text is never parsed as an argv (`session ...` must not become a harness label): the run's recorded model, else unknown.
            return if let [m] = &self.models[..] {
                Author::Model(m)
            } else {
                Author::Unknown
            };
        }
        let sub = g.and_then(G::argv).and_then(subcommand);
        let models: BTreeSet<&str> = g
            .into_iter()
            .flat_map(|g| g.reqs.iter())
            .filter_map(|r| r.model.as_deref())
            .collect();
        // The group's own model requests decide first, so a planted human.json can't relabel a model's text;
        // several models in one group is unknown.
        if let [m] = models.iter().copied().collect::<Vec<&str>>()[..] {
            Author::Model(m)
        } else if models.len() > 1 {
            Author::Unknown
        } else if self.human && self.models.is_empty() {
            // Human and harness labels only for runs with no model on record: a planted human.json, or a
            // model-typed `playtrace session` argv, must not relabel a model's text.
            Author::Human
        } else if self.models.is_empty() && matches!(sub, Some("session" | "autoplay")) {
            Author::Harness
        } else if let [m] = &self.models[..] {
            Author::Model(m)
        } else {
            Author::Unknown
        }
    }

    fn written(&self, g: Option<&G>, text: String) -> Authored {
        authored(self.author(g), text)
    }

    fn look(&self, g: Option<&G>, o: &stored::Obs) -> Look {
        // strip_paths: a game's text could carry a path; a lone `/` in it reads as one (ponytail: accepted).
        let text = self.written(g, strip_paths(&o.text));
        Look {
            n: o.n,
            tick: o.tick,
            sha256: text.text.is_some().then(|| o.sha256.clone()),
            text,
        }
    }

    fn looks(&self, i: usize) -> Vec<Look> {
        self.stored
            .iter()
            .flat_map(|s| &s.looks[i])
            .map(|o| self.look(Some(&self.groups[i]), o))
            .collect()
    }

    fn start_looks(&self) -> Vec<Look> {
        self.stored
            .iter()
            .flat_map(|s| &s.start)
            .map(|o| self.look(None, o))
            .collect()
    }

    fn summary(&self, i: usize) -> GroupSummary {
        let g = &self.groups[i];
        let (first, last) = (&g.lines[0], g.lines.last().expect("a group has a line"));
        GroupSummary {
            group: self.id(i),
            index: i,
            tick_from: g.from(),
            tick_to: g.to(),
            wall_start: first.wall_start.clone(),
            wall_end: last.wall_end.clone(),
            command: self.command(g),
            agent_session: first.agent_session.clone(),
            steps: g.lines.len(),
            model_requests: g
                .reqs
                .iter()
                .map(ModelRequest::of)
                .chain(
                    g.turns
                        .iter()
                        .filter(|(_, first)| *first)
                        .map(|&(i, _)| ModelRequest::of_turn(&self.turns()[i])),
                )
                .collect(),
            reconstructible: !g.stored && reconstructible(g.argv()),
            observation_tick: g.to(),
        }
    }

    /// A stored turn, its texts with the model that wrote them.
    fn turn(&self, i: usize) -> ModelTurn {
        let t = &self.turns()[i];
        let model = turn_model(t);
        let author = model.map_or(Author::Unknown, |m| Author::Model(m));
        let show = |s: &str| authored(author, strip_paths(s));
        let m = ModelRequest::of_turn(t);
        ModelTurn {
            n: Some(i as u64 + 1),
            role: Some(t.role.clone()),
            source: Some(t.source.clone()),
            wall: t.t_wall.clone(),
            model: m.model,
            request_id: None,
            input_tokens: m.input_tokens,
            output_tokens: m.output_tokens,
            cost_usd: m.cost_usd,
            latency_ms: m.latency_ms,
            finish_reason: t.finish_reason.clone(),
            text: match t.reply.as_deref() {
                Some("") => not_stored(model.cloned(), "no words, only tool calls"),
                Some(s) => show(s),
                None if t.source == "autoplay" => not_stored(
                    model.cloned(),
                    "the reply was not usable, so its text was not kept",
                ),
                None => not_stored(model.cloned(), "not captured by this player"),
            },
            calls: t
                .calls
                .iter()
                .map(|c| TurnCall {
                    tool: show(&c.tool), // a model can ask for a tool that does not exist: the name is its text too
                    args: c.args.as_ref().map(|a| show(&a.to_string())),
                    // a step's result is the group's observation; what the game said to a look or a note is not the model's text, but is labelled like it
                    result: c.result.as_deref().filter(|_| c.step.is_none()).map(show),
                    is_error: c.is_error,
                    step: c.step.map(|(s, _)| s),
                    step_link: c.step.map(|(_, l)| l.as_str().into()),
                })
                .collect(),
            reasoning: match &self.reasoning[i] {
                Some(Some(r)) => show(r),
                Some(None) => not_stored(model.cloned(), NO_REASONING),
                None => not_stored(model.cloned(), REASONING),
            },
        }
    }

    fn observation(&self, i: usize) -> Observation {
        if let Some(s) = &self.stored {
            return match &s.obs[i] {
                Some(o) => {
                    let l = self.look(Some(&self.groups[i]), o);
                    Observation {
                        status: ObsStatus::Stored,
                        text: Some(l.text),
                        sha256: l.sha256,
                    }
                }
                None => Observation {
                    status: ObsStatus::NotReplayed,
                    text: None,
                    sha256: None,
                },
            };
        }
        let status = if self.groups[i].stored || !reconstructible(self.groups[i].argv()) {
            ObsStatus::NotReconstructible
        } else if self.live {
            ObsStatus::Live
        } else {
            ObsStatus::NotReplayed
        };
        Observation {
            status,
            text: None,
            sha256: None,
        }
    }

    /// Every group's observation. File-only `act` groups are rebuilt by ONE replay of the run that perceives at
    /// every group's end tick (hux §2.4); a replay error marks them all `replay_failed`, with no partial text.
    fn replayed(&self) -> (Vec<Observation>, Option<String>) {
        let mut obs: Vec<Observation> = (0..self.groups.len())
            .map(|i| self.observation(i))
            .collect();
        let todo: Vec<usize> = (0..obs.len())
            .filter(|&i| obs[i].status == ObsStatus::NotReplayed && self.stored.is_none())
            .collect();
        if todo.is_empty() {
            return (obs, None);
        }
        match self.replay_texts(&todo) {
            Ok(texts) => {
                for (&i, t) in todo.iter().zip(texts) {
                    let t = strip_paths(&t);
                    let text = self.written(Some(&self.groups[i]), t.clone());
                    obs[i] = Observation {
                        status: ObsStatus::Reconstructed,
                        sha256: text
                            .text
                            .is_some()
                            .then(|| crate::notebook::sha_hex(t.as_bytes())),
                        text: Some(text),
                    };
                }
                (obs, None)
            }
            Err(e) => {
                for &i in &todo {
                    obs[i].status = ObsStatus::ReplayFailed;
                }
                (obs, Some(strip_paths(&e)))
            }
        }
    }

    /// The text `act` printed after each group in `todo`, through the run's own view (`--strict`, `--facts` of
    /// the group's argv). Not the NOTES block (`notes_shown` has it). Builds or pins the game like `replay`.
    /// ponytail: no observation cache and no replay semaphore (hux §6); the experience lines re-read the trace per group.
    fn replay_texts(&self, todo: &[usize]) -> Result<Vec<String>, String> {
        let e = |e: anyhow::Error| format!("{e:#}");
        let (h, dir) = (&self.trace.header, &self.run.dir);
        let game = crate::config::Game::for_run(dir, Some(&self.run.game.dir)).map_err(e)?;
        let mut ticks: Vec<u64> = todo.iter().map(|&i| self.groups[i].to()).collect();
        ticks.sort_unstable();
        ticks.dedup();
        let (r, done) = crate::run::Run::replay(dir, &game, &ticks).map_err(e)?;
        r.abandon();
        let since_fork = RunSettings::of(h).window == Window::Fork;
        todo.iter()
            .map(|&i| {
                let (g, t) = (&self.groups[i], self.groups[i].to());
                let argv = g.argv().unwrap_or("");
                let view = crate::facts::View::of_run(
                    h,
                    argv.split_whitespace().any(|a| a == "--strict"),
                    flag_value(argv, "--facts"),
                )
                .map_err(e)?;
                let p = &done
                    .observed
                    .iter()
                    .find(|s| s.tick == t)
                    .ok_or_else(|| format!("no observation at tick {t}"))?
                    .perception;
                let exp =
                    crate::experience::lines_since(dir, h, view.facts, t, since_fork).map_err(e)?;
                Ok(crate::provenance::view_text(p, &view, &exp))
            })
            .collect()
    }

    /// Events of group `i`: `tick_from <= tick < tick_to`, and `tick_to` too for the last group.
    fn in_range(&self, i: usize, tick: u64) -> bool {
        let g = &self.groups[i];
        tick >= g.from() && (tick < g.to() || (i + 1 == self.groups.len() && tick == g.to()))
    }

    /// The group a feedback tick belongs to: the first whose `tick_to` is at or past it, else the last.
    fn feedback_group(&self, tick: u64) -> Option<usize> {
        let last = self.groups.len().checked_sub(1)?;
        Some(
            self.groups
                .iter()
                .position(|g| tick <= g.to())
                .unwrap_or(last),
        )
    }
}

// ---------------------------------------------------------------- shared shapes

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ModelRequest {
    pub model: Option<String>,
    pub request_id: Option<String>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cost_usd: Option<f64>,
    pub latency_ms: Option<u64>,
}

impl ModelRequest {
    fn of_turn(t: &Turn) -> ModelRequest {
        ModelRequest {
            model: turn_model(t).cloned(),
            request_id: None,
            input_tokens: t.input_tokens,
            output_tokens: t.output_tokens,
            cost_usd: t.cost_micro_usd.map(|c| c as f64 / 1e6),
            latency_ms: t.latency_ms,
        }
    }

    fn of(a: &AgentEvent) -> ModelRequest {
        ModelRequest {
            model: a.model.clone(),
            request_id: a.request_id.clone(),
            input_tokens: a.input_tokens,
            output_tokens: a.output_tokens,
            cost_usd: a.cost_usd,
            latency_ms: a.duration_ms,
        }
    }
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct GroupSummary {
    /// `game/run#N`, N the 0-based index in the timeline's groups.
    pub group: String,
    pub index: usize,
    /// The first line's tick.
    pub tick_from: u64,
    /// The last line's tick plus its frames.
    pub tick_to: u64,
    pub wall_start: String,
    pub wall_end: String,
    pub command: Authored,
    pub agent_session: Option<String>,
    /// Wall lines in the group.
    pub steps: usize,
    pub model_requests: Vec<ModelRequest>,
    pub reconstructible: bool,
    /// Where the observation is taken: `tick_to`.
    pub observation_tick: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ObsStatus {
    Reconstructed,
    #[allow(dead_code)] // ponytail: set once the core records obs_sha256 (core §6)
    Identical,
    #[allow(dead_code)] // ponytail: as Identical
    Differs,
    NotReconstructible,
    ReplayFailed,
    Live,
    /// B1 only (a spec gap): reconstructible, but nothing replays yet.
    NotReplayed,
    /// The text the player received, as the workspace database stored it (`observations.text`).
    Stored,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct Observation {
    pub status: ObsStatus,
    /// `None` unless `stored` (from the database) or `reconstructed` (by `run_page`'s replay).
    pub text: Option<Authored>,
    /// `stored`: the database's `observations.sha256`; `reconstructed`: sha256 of the text shown. `None` when the text is hidden.
    pub sha256: Option<String>,
}

/// A `look` the player made: a stored observation that no step returned.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct Look {
    /// `observations.n`: the order of everything the player saw.
    pub n: u64,
    pub tick: u64,
    pub text: Authored,
    /// Only when the text is shown (a hidden look's hash would still identify it).
    pub sha256: Option<String>,
}

// ---------------------------------------------------------------- run.timeline

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MarkKind {
    Death,
    Setback,
    Place,
    Takeoff,
    Land,
    CheckFailed,
    Fork,
    Feedback,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct Mark {
    pub tick: u64,
    pub kind: MarkKind,
    pub label: Option<Untrusted>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TimelineReq {
    pub run: String,
    pub cursor: Option<String>,
    /// Default 500, at most 1000.
    pub limit: Option<usize>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Timeline {
    pub run: String,
    pub end_tick: u64,
    /// `None` for a run that is not a fork.
    pub fork_tick: Option<u64>,
    /// Not paged.
    pub marks: Vec<Mark>,
    pub groups: Vec<GroupSummary>,
    /// Model requests in no group (tool calls without `acts`, such as look and help). The groups' costs plus this
    /// one are `rules::cost`'s agent.jsonl sum.
    pub unattributed: Unattributed,
    pub next_cursor: Option<String>,
    /// Stored model turns that made no step, in order: looks, closing words, the note writer's and the probe's calls.
    pub other_turns: Vec<ModelTurn>,
    /// Looks made before the first step (stored runs only).
    pub start_looks: Vec<Look>,
    /// The run has a `run.id` but its rows were not found or readable: `groups` are the file-derived ones, not the player's steps.
    pub store_warning: Option<String>,
}

/// The data field that names a place: `place`, else `challenge`, else `room`.
fn place_label(data: &Value) -> Option<Untrusted> {
    ["place", "challenge", "room"]
        .iter()
        .find_map(|k| match data.get(*k)? {
            Value::String(s) => Some(Untrusted(s.clone())),
            Value::Number(n) => Some(Untrusted(n.to_string())),
            _ => None,
        })
}

fn marks(trace: &Trace, fb: &[Feedback]) -> Vec<Mark> {
    let h = &trace.header;
    let fails = rules::fail_kinds(h);
    let scenes: BTreeSet<&str> = h
        .event_kinds
        .iter()
        .filter(|k| k.standard == Some(StandardKind::Scene))
        .map(|k| k.kind.as_str())
        .collect();
    let mut out = vec![];
    let mut mark = |tick, kind, label: Option<Untrusted>| out.push(Mark { tick, kind, label });
    if let Some(p) = &h.parent {
        mark(p.tick, MarkKind::Fork, Some(Untrusted(p.run.clone())));
    }
    for e in rules::own_events(h, &trace.events) {
        if let Some(k) = rules::death_kind(&fails, e) {
            mark(
                e.tick,
                if k == "setback" {
                    MarkKind::Setback
                } else {
                    MarkKind::Death
                },
                None,
            );
            continue;
        }
        match &e.kind {
            EventKind::Core(CoreKind::CheckFailed) => mark(
                e.tick,
                MarkKind::CheckFailed,
                e.data["check"].as_str().map(Untrusted::from),
            ),
            EventKind::Game(k) if scenes.contains(k.as_str()) => {
                mark(e.tick, MarkKind::Place, place_label(&e.data))
            }
            EventKind::Game(k) if k == "takeoff" => mark(e.tick, MarkKind::Takeoff, None),
            EventKind::Game(k) if k == "land" => mark(e.tick, MarkKind::Land, None),
            _ => {}
        }
    }
    for f in fb {
        if let Some(t) = f.tick {
            mark(t, MarkKind::Feedback, Some(Untrusted(f.id.clone())));
        }
    }
    out.sort_by_key(|m| m.tick);
    out
}

pub fn timeline(ctx: &Ctx, req: TimelineReq) -> Result<Timeline, ApiError> {
    let n = limit(req.limit, PAGE, MAX_PAGE)?;
    let b = Built::of(ctx, &req.run)?;
    let fb = rules::feedback(&b.run)?;
    let all: Vec<usize> = (0..b.groups.len()).collect();
    let (idx, next_cursor) = page(all, req.cursor.as_deref(), n, |i| json!(i))?;
    Ok(timeline_of(&b, &fb, idx, next_cursor))
}

fn timeline_of(
    b: &Built,
    fb: &[Feedback],
    idx: Vec<usize>,
    next_cursor: Option<String>,
) -> Timeline {
    Timeline {
        run: b.run.id(),
        end_tick: b.end_tick,
        fork_tick: rules::fork_tick(&b.trace.header),
        marks: marks(&b.trace, fb),
        groups: idx.into_iter().map(|i| b.summary(i)).collect(),
        unattributed: b.unattributed(),
        next_cursor,
        other_turns: b.other_turns.iter().map(|&i| b.turn(i)).collect(),
        start_looks: b.start_looks(),
        store_warning: b.store_warning.clone(),
    }
}

/// A run page's data in one read (`view`): the whole timeline, every group with its observation, and why the
/// observations are missing when a replay failed. Replays at most once.
pub(crate) struct RunPage {
    pub timeline: Timeline,
    pub groups: Vec<Group>,
    /// Set when `replay_failed` is on the groups: the replay's error, path-free.
    pub replay_error: Option<String>,
}

pub(crate) fn run_page(ctx: &Ctx, run: &str) -> Result<RunPage, ApiError> {
    let b = Built::of(ctx, run)?;
    let fb = rules::feedback(&b.run)?;
    let (obs, replay_error) = b.replayed();
    let groups = obs
        .into_iter()
        .enumerate()
        .map(|(i, o)| build_group(&b, i, o, &fb))
        .collect::<Result<Vec<_>, _>>()?;
    let timeline = timeline_of(&b, &fb, (0..b.groups.len()).collect(), None);
    Ok(RunPage {
        timeline,
        groups,
        replay_error,
    })
}

// ---------------------------------------------------------------- run.observations

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ObservationsReq {
    pub run: String,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ObservationRow {
    pub group: String,
    pub observation_tick: u64,
    pub observation: Observation,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Observations {
    pub run: String,
    pub observations: Vec<ObservationRow>,
}

pub fn observations(ctx: &Ctx, req: ObservationsReq) -> Result<Observations, ApiError> {
    let b = Built::of(ctx, &req.run)?;
    let observations = (0..b.groups.len())
        .map(|i| ObservationRow {
            group: b.id(i),
            observation_tick: b.groups[i].to(),
            observation: b.observation(i),
        })
        .collect();
    Ok(Observations {
        run: b.run.id(),
        observations,
    })
}

// ---------------------------------------------------------------- run.group

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GroupReq {
    pub run: String,
    /// The full id, `game/run#N`.
    pub group: String,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct NoteShown {
    pub id: String,
    pub fact: Authored,
    pub created: String,
    /// The reader's status tag as of now, e.g. `[unchecked]`.
    pub status_now: String,
    pub author_model: Option<String>,
    /// The judge label slot; always `None` in B1.
    pub kind: Option<Untrusted>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct EventOut {
    pub tick: u64,
    pub kind: String,
    pub data: UntrustedJson,
}

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct CheckFinding {
    pub check: String,
    pub severity: Option<String>,
    pub status: Option<String>,
    pub tick: u64,
    /// The evidence's last tick, when the finding spans ticks.
    pub last_tick: Option<u64>,
    pub reason: Option<Untrusted>,
    pub evidence: Option<UntrustedJson>,
}

/// One tool call of a model turn.
#[derive(Debug, Serialize, JsonSchema)]
pub struct TurnCall {
    pub tool: Authored,
    /// `None` when the player's own record has no arguments.
    pub args: Option<Authored>,
    /// What the tool answered, for a call that made no step (a step's answer is its group's observation).
    pub result: Option<Authored>,
    pub is_error: Option<bool>,
    /// The step (`steps.seq`) this call made.
    pub step: Option<u64>,
    /// How that is known: `envelope` or `tool_use_id` (exact), `wall_window` (from the clock times: best effort).
    pub step_link: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ModelTurn {
    /// The turn's number in the run; `None` when it comes from agent.jsonl.
    pub n: Option<u64>,
    /// player, planner, policy, note_writer or probe.
    pub role: Option<String>,
    /// Which player's record it was read from (tool_loop, codex_rollout, claude_otel, autoplay).
    pub source: Option<String>,
    pub wall: Option<String>,
    pub model: Option<String>,
    pub request_id: Option<String>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cost_usd: Option<f64>,
    pub latency_ms: Option<u64>,
    pub finish_reason: Option<String>,
    /// What the model said, or why there is no text.
    pub text: Authored,
    /// Every tool call of this turn, in order (one turn can make several).
    pub calls: Vec<TurnCall>,
    /// The reasoning the provider returned as text, or why there is none.
    pub reasoning: Authored,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Frame {
    pub tick: u64,
    /// Relative to the run.
    pub path: String,
    pub sha256: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Group {
    pub run: String,
    pub summary: GroupSummary,
    pub observation: Observation,
    pub notes_shown: Vec<NoteShown>,
    /// The notebook's path relative to the game's runs dir, or why there are no notes (`notebook not found`,
    /// `notes off`).
    pub notes_source: String,
    pub events: Vec<EventOut>,
    pub checks: Vec<CheckFinding>,
    pub model_turns: Vec<ModelTurn>,
    pub feedback: Vec<Feedback>,
    pub frames: Vec<Frame>,
    /// Looks made after this step's observation and before the next step (stored runs only), in order.
    pub looks: Vec<Look>,
}

/// The value of `--flag v` or `--flag=v` in an argv.
fn flag_value<'a>(argv: &'a str, flag: &str) -> Option<&'a str> {
    let mut it = argv.split_whitespace();
    while let Some(t) = it.next() {
        if t == flag {
            return it.next();
        }
        if let Some(v) = t.strip_prefix(flag).and_then(|r| r.strip_prefix('=')) {
            return Some(v);
        }
    }
    None
}

/// The notes the group's reader saw: entries created at or before the group started that the run's reader
/// allows. Never opens a notebook outside the game's runs dir.
fn notes(b: &Built, g: &G) -> (Vec<NoteShown>, String) {
    let argv = g.argv().unwrap_or("");
    let s = RunSettings::of(&b.trace.header);
    let on = if s.fresh {
        s.read
    } else {
        matches!(flag_value(argv, "--notes"), Some("planner" | "both"))
    };
    if !on {
        return (vec![], "notes off".into());
    }
    let runs = &b.run.game.runs_dir;
    let wanted: PathBuf = match flag_value(argv, "--notebook") {
        Some(p) => runs.join(p), // an absolute argv path replaces the base, so it is checked below like any other
        None => s
            .notebook_path(runs)
            .ok()
            .flatten()
            .unwrap_or_else(|| runs.join(crate::notebook::FILE)),
    };
    let Some(path) = confine(&wanted, &[runs.as_path()], "notebook")
        .ok()
        .filter(|p| p.is_file())
    else {
        return (vec![], "notebook not found".into());
    };
    let started = crate::agent::wall_ms(&g.lines[0].wall_start).ok();
    let (all, _) = crate::notebook::read(&path);
    let before: Vec<_> = all
        .into_iter()
        .filter(|(e, _)| {
            started.is_some_and(|t| crate::agent::wall_ms(&e.created).is_ok_and(|c| c <= t))
        })
        .collect();
    let reader = crate::notebook::Reader::new(path.clone(), runs.clone(), &b.trace.header)
        .strict(argv.split_whitespace().any(|t| t == "--strict"));
    let out = crate::notebook::current(&before)
        .into_iter()
        .map(|(e, _)| e)
        .filter(|e| reader.allows(e))
        .map(|e| {
            let author = match (&e.model, e.by.as_str()) {
                (Some(m), _) => Author::Model(m),
                (None, "human") => Author::Human,
                _ => Author::Unknown,
            };
            NoteShown {
                id: e.id.clone(),
                fact: authored(author, e.fact.clone()),
                created: e.created.clone(),
                status_now: reader.status(e).tag().into_string(),
                author_model: e.model.clone(),
                kind: None,
            }
        })
        .collect();
    (out, crate::api::ids::rel(runs, &path))
}

/// The findings of a `checks.json` whose tick range `[tick, evidence.last_tick]` overlaps `[lo, hi]`.
fn findings_in(checks: &Value, lo: u64, hi: u64) -> Vec<CheckFinding> {
    let mut out = vec![];
    for c in checks["checks"].as_array().into_iter().flatten() {
        for f in c["findings"].as_array().into_iter().flatten() {
            let Some(tick) = f["tick"].as_u64() else {
                continue;
            };
            let last = f["evidence"]["last_tick"].as_u64().filter(|l| *l >= tick);
            if tick <= hi && last.unwrap_or(tick) >= lo {
                let s = |v: &Value| v.as_str().map(String::from);
                out.push(CheckFinding {
                    check: s(&c["name"]).unwrap_or_default(),
                    severity: s(&c["severity"]),
                    status: s(&c["status"]),
                    tick,
                    last_tick: last,
                    reason: s(&f["reason"]).map(Untrusted),
                    evidence: f
                        .get("evidence")
                        .filter(|v| !v.is_null())
                        .cloned()
                        .map(UntrustedJson),
                });
            }
        }
    }
    out
}

/// `frames/<tick>.png` and `private/frames/<tick>.png` with `lo <= tick <= hi`. A read never renders.
fn frames(run: &RunRef, lo: u64, hi: u64) -> Result<Vec<Frame>, ApiError> {
    let mut out = vec![];
    for dir in ["frames", "private/frames"] {
        let Some(d) = run.file(dir)? else { continue };
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let Some(tick) = name
                .strip_suffix(".png")
                .and_then(|t| t.parse::<u64>().ok())
                .filter(|t| (lo..=hi).contains(t))
            else {
                continue;
            };
            let rel = format!("{dir}/{name}");
            let sha256 = run
                .file(&rel)?
                .and_then(|p| std::fs::read(p).ok())
                .map(|bytes| crate::notebook::sha_hex(&bytes));
            out.push(Frame {
                tick,
                path: rel,
                sha256,
            });
        }
    }
    out.sort_by(|a, b| (a.tick, &a.path).cmp(&(b.tick, &b.path)));
    Ok(out)
}

pub fn group(ctx: &Ctx, req: GroupReq) -> Result<Group, ApiError> {
    let bad = || {
        ApiError::usage(
            format!("group id {:?} is not {}#N", req.group, req.run),
            "pass a group id as run.timeline printed it",
        )
    };
    let (rid, n) = req.group.rsplit_once('#').ok_or_else(bad)?;
    let n: usize = n.parse().map_err(|_| bad())?;
    if rid != req.run {
        return Err(bad());
    }
    let b = Built::of(ctx, &req.run)?;
    if n >= b.groups.len() {
        return Err(ApiError::not_found(
            format!("no group {} ({} groups)", req.group, b.groups.len()),
            format!(
                "list them with run.timeline {{\"run\": \"{}\"}}",
                b.run.id()
            ),
        ));
    }
    let fb = rules::feedback(&b.run)?;
    build_group(&b, n, b.observation(n), &fb)
}

fn build_group(
    b: &Built,
    n: usize,
    observation: Observation,
    fb: &[Feedback],
) -> Result<Group, ApiError> {
    let g = &b.groups[n];
    let last = n + 1 == b.groups.len();
    let (notes_shown, notes_source) = notes(b, g);
    let events = rules::own_events(&b.trace.header, &b.trace.events)
        .iter()
        .filter(|e| b.in_range(n, e.tick))
        .map(|e| EventOut {
            tick: e.tick,
            kind: serde_json::to_value(&e.kind)
                .ok()
                .and_then(|v| v.as_str().map(String::from))
                .unwrap_or_default(),
            data: UntrustedJson(e.data.clone()),
        })
        .collect();
    let checks = b
        .run
        .read("checks.json")?
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .map(|v| {
            findings_in(
                &v,
                g.from(),
                if last {
                    g.to()
                } else {
                    g.to().saturating_sub(1).max(g.from())
                },
            )
        })
        .unwrap_or_default();
    let model_turns = g
        .reqs
        .iter()
        .map(|r| {
            let author = r.model.as_deref().map_or(Author::Unknown, Author::Model);
            let calls = b
                .agent
                .iter()
                .filter(|a| {
                    a.kind == AgentKind::ToolCall
                        && a.request_id.is_some()
                        && a.request_id == r.request_id
                })
                .map(|a| TurnCall {
                    tool: authored(
                        author,
                        a.tool_name.clone().unwrap_or_else(|| "unknown".into()),
                    ),
                    args: a
                        .command
                        .as_deref()
                        .map(|c| authored(author, strip_paths(c))),
                    result: None,
                    is_error: a.success.map(|s| !s),
                    step: None,
                    step_link: None,
                })
                .collect();
            let m = ModelRequest::of(r);
            ModelTurn {
                n: None,
                role: None,
                source: None,
                wall: Some(r.t_wall.clone()),
                finish_reason: None,
                model: m.model.clone(),
                request_id: m.request_id,
                input_tokens: m.input_tokens,
                output_tokens: m.output_tokens,
                cost_usd: m.cost_usd,
                latency_ms: m.latency_ms,
                text: not_stored(m.model.clone(), "not stored: no turn log yet"),
                calls,
                reasoning: not_stored(m.model, REASONING),
            }
        })
        .chain(g.turns.iter().map(|&(i, _)| b.turn(i)))
        .collect();
    let feedback = fb
        .iter()
        .filter(|f| f.tick.and_then(|t| b.feedback_group(t)) == Some(n))
        .cloned()
        .collect();
    Ok(Group {
        run: b.run.id(),
        summary: b.summary(n),
        observation,
        looks: b.looks(n),
        notes_shown,
        notes_source,
        events,
        checks,
        model_turns,
        feedback,
        frames: frames(&b.run, g.from(), g.to())?,
    })
}

#[cfg(test)]
mod tests {
    use super::super::Role;
    use super::super::tests::ok;
    use super::*;
    use serde_json::json;

    const P01: &str = "mari0/probe-ckB-p01";
    const K02: &str = "mari0/20261127T215720Z-s7-R-none-k02-nr";
    const ACT: &str = "sdlpop/20261125T045824Z-s0";
    const AUTO: &str = "sdlpop/20261125T052912Z-s0";
    const HUMAN: &str = "sdlpop/20261128T104424Z-s3039323710";

    fn tl(role: Role, run: &str) -> Value {
        ok(role, "run.timeline", json!({"run": run}))
    }
    fn marks_of<'a>(t: &'a Value, kind: &str) -> Vec<&'a Value> {
        t["marks"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["kind"] == kind)
            .collect()
    }
    fn stamp(tick: u64, frames: u32, start_ms: u32, cmd: &str) -> WallStamp {
        let t = |ms: u32| format!("2026-11-28T10:00:00.{ms:03}Z");
        WallStamp {
            tick,
            frames,
            wall_start: t(start_ms),
            wall_end: t(start_ms + 5),
            command: Some(cmd.into()),
            agent_session: Some("s".into()),
        }
    }

    #[test]
    fn probe_groups_follow_acts() {
        let t = tl(Role::Owner, P01);
        let groups = t["groups"].as_array().unwrap();
        assert_eq!(
            (
                groups.len(),
                t["end_tick"].as_u64(),
                t["fork_tick"].as_u64()
            ),
            (47, Some(4197), Some(1885))
        );
        assert_eq!(t["next_cursor"], Value::Null);
        assert_eq!(
            groups
                .iter()
                .map(|g| g["steps"].as_u64().unwrap())
                .sum::<u64>(),
            47,
            "every wall line is in exactly one group"
        );
        let g0 = &groups[0];
        assert_eq!(
            (
                g0["group"].as_str(),
                g0["tick_from"].as_u64(),
                g0["tick_to"].as_u64(),
                g0["observation_tick"].as_u64()
            ),
            (
                Some("mari0/probe-ckB-p01#0"),
                Some(1885),
                Some(1915),
                Some(1915)
            )
        );
        assert_eq!(g0["command"]["text"], "playtrace act step 30 right");
        assert_eq!(g0["command"]["author"], "claude-haiku-5-5");
        assert_eq!(g0["reconstructible"], true);
        assert_eq!(
            g0["model_requests"][0]["request_id"],
            "req_011ChUjqhzyLmTRFxVAShEVW"
        );
        assert_eq!(g0["model_requests"][0]["latency_ms"], 2835);
        let last = groups.last().unwrap();
        assert_eq!(
            last["tick_to"].as_u64(),
            t["end_tick"].as_u64(),
            "the last group ends at the end tick"
        );
        // Groups are ordered and contiguous.
        for w in groups.windows(2) {
            assert!(w[0]["tick_from"].as_u64() < w[1]["tick_from"].as_u64());
        }
    }

    #[test]
    fn probe_costs_and_deaths() {
        let t = tl(Role::Owner, P01);
        let mut seen = BTreeSet::new();
        let mut cost = 0.0;
        for g in t["groups"].as_array().unwrap() {
            for r in g["model_requests"].as_array().unwrap() {
                if seen.insert(r["request_id"].as_str().unwrap().to_string()) {
                    cost += r["cost_usd"].as_f64().unwrap();
                }
            }
        }
        // 52 requests in agent.jsonl; the 5 calls without acts (look, help, ...) are in no group, so the group
        // sum (47 requests, 0.02510915) is below the run's cost (0.02750828).
        assert_eq!((seen.len(), (cost * 1e8).round() as i64), (47, 2_510_915));
        let run = super::super::tests::ctx(Role::Owner)
            .roots
            .run(P01)
            .unwrap();
        let total = rules::cost(&run, &rules::agent(&run).unwrap())
            .unwrap()
            .0
            .unwrap();
        assert_eq!((total * 1e8).round() as i64, 2_750_828);
        let deaths = marks_of(&t, "death");
        assert_eq!(
            deaths
                .iter()
                .map(|m| m["tick"].as_u64().unwrap())
                .collect::<Vec<_>>(),
            vec![1917, 3024, 3538]
        );
        assert!(deaths.iter().all(|m| m["tick"].as_u64().unwrap() > 1885));
        let kinds = |k: &str| marks_of(&t, k).len();
        assert_eq!(
            (
                kinds("place"),
                kinds("takeoff"),
                kinds("land"),
                kinds("fork"),
                kinds("setback"),
                kinds("feedback")
            ),
            (2, 14, 9, 1, 0, 0)
        );
        assert_eq!(marks_of(&t, "fork")[0]["tick"], 1885);
        assert_eq!(marks_of(&t, "place")[0]["label"], "WORLD 1-1");
        // Marks are ordered by tick.
        let ticks: Vec<u64> = t["marks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["tick"].as_u64().unwrap())
            .collect();
        assert!(ticks.windows(2).all(|w| w[0] <= w[1]));
    }

    #[test]
    fn group_costs_plus_unattributed_are_the_run_cost() {
        let t = tl(Role::Owner, P01);
        let mut seen = BTreeSet::new();
        let mut units = 0;
        for g in t["groups"].as_array().unwrap() {
            for r in g["model_requests"].as_array().unwrap() {
                assert!(
                    seen.insert(r["request_id"].as_str().unwrap().to_string()),
                    "a request is in one group only"
                );
                units += rules::units(r["cost_usd"].as_f64().unwrap());
            }
        }
        let u = &t["unattributed"];
        assert!(u["requests"].as_u64().unwrap() > 0);
        let run = super::super::tests::ctx(Role::Owner)
            .roots
            .run(P01)
            .unwrap();
        let total = rules::cost(&run, &rules::agent(&run).unwrap())
            .unwrap()
            .0
            .unwrap();
        assert_eq!(
            rules::usd(units + rules::units(u["cost_usd"].as_f64().unwrap())),
            total
        );
        assert_eq!(total, 0.02750828);
    }

    #[test]
    fn fork_k02_has_no_parent_deaths() {
        let t = tl(Role::Owner, K02);
        assert_eq!(t["fork_tick"], 2037);
        let groups = t["groups"].as_array().unwrap();
        assert_eq!(
            (groups.len(), groups[0]["tick_from"].as_u64()),
            (34, Some(2037))
        );
        assert!(
            marks_of(&t, "death")
                .iter()
                .all(|m| m["tick"].as_u64().unwrap() >= 2037)
        );
        assert_eq!(
            marks_of(&t, "death")
                .iter()
                .map(|m| m["tick"].as_u64().unwrap())
                .collect::<Vec<_>>(),
            vec![2898]
        );
        // The parent's run_end@2037 is inherited: group 0 starts with the child's own act.
        let g0 = ok(
            Role::Owner,
            "run.group",
            json!({"run": K02, "group": format!("{K02}#0")}),
        );
        assert_eq!(g0["events"][0]["kind"], "act");
        assert!(
            g0["events"]
                .as_array()
                .unwrap()
                .iter()
                .all(|e| e["kind"] != "run_end")
        );
    }

    #[test]
    fn act_without_agent_groups_by_line() {
        let t = tl(Role::Owner, ACT);
        let groups = t["groups"].as_array().unwrap();
        assert_eq!(groups.len(), 8);
        assert!(groups.iter().all(|g| g["steps"] == 1
            && g["reconstructible"] == true
            && g["model_requests"].as_array().unwrap().is_empty()));
        assert_eq!(
            (
                groups[7]["tick_from"].as_u64(),
                groups[7]["tick_to"].as_u64(),
                t["end_tick"].as_u64()
            ),
            (Some(30), Some(33), Some(33))
        );
        assert_eq!(marks_of(&t, "place")[0]["label"], "Level 1, room 1");
        // No author on record: the command is shown, labelled.
        assert_eq!(groups[0]["command"]["author_unknown"], true);
        assert_eq!(
            groups[0]["command"]["text"],
            "…/playtrace act …/20261125T045824Z-s0 step 12"
        );
        assert_eq!(tl(Role::Operator, ACT)["groups"], t["groups"]);
    }

    #[test]
    fn operator_sees_known_authors() {
        let (o, p) = (tl(Role::Owner, P01), tl(Role::Operator, P01));
        assert_eq!(o["groups"], p["groups"]);
    }

    #[test]
    fn rule_two_merges_batches() {
        let batch = "playtrace act r hold right 3; wait 4";
        let wall = vec![
            stamp(0, 3, 0, batch),
            stamp(3, 4, 30, batch),
            stamp(7, 2, 200, batch),
            stamp(9, 1, 210, "playtrace act r wait 1"),
            stamp(10, 1, 215, "playtrace act r wait 1"),
        ];
        let g = group_lines(&wall, &[]);
        assert_eq!(
            g.iter()
                .map(|g| (g.from(), g.to(), g.lines.len()))
                .collect::<Vec<_>>(),
            vec![(0, 7, 2), (7, 9, 1), (9, 10, 1), (10, 11, 1)]
        );
        let until = "playtrace act r wait-until retry --until x";
        let w = vec![
            stamp(0, 1, 0, until),
            stamp(1, 1, 10, until),
            stamp(2, 1, 20, "playtrace act r look"),
        ];
        assert_eq!(
            group_lines(&w, &[])
                .iter()
                .map(|g| g.lines.len())
                .collect::<Vec<_>>(),
            vec![2, 1]
        );
        // A `;` inside a notebook path is not a batch, a negative gap never merges, `--until=` and `a;b` tokens are.
        let nb = "playtrace act r wait 3 --notebook /a/b;c.jsonl";
        let w = vec![stamp(0, 3, 0, nb), stamp(3, 3, 30, nb)];
        assert_eq!(group_lines(&w, &[]).len(), 2);
        let fwd = "playtrace act r hold right 30;wait 2";
        let w = vec![stamp(0, 3, 40, fwd), stamp(3, 3, 30, fwd)];
        assert_eq!(
            group_lines(&w, &[]).len(),
            2,
            "next starts before the previous ended"
        );
        assert!(
            is_batch(fwd)
                && is_batch("playtrace act r wait-until x --until=y")
                && !is_batch("playtrace act r wait 3 --notebook …/a;b.jsonl")
                && !is_batch("playtrace act r wait 3 --notebook=/a;b")
                && !is_batch("playtrace act r step --untilx")
        );
        assert_eq!(
            subcommand("/a/b/playtrace session /g --seed 1"),
            Some("session")
        );
        assert!(
            !reconstructible(None)
                && !reconstructible(Some("x/playtrace autoplay g"))
                && reconstructible(Some("playtrace act r"))
        );
    }

    #[test]
    fn autoplay_is_not_reconstructible() {
        let t = tl(Role::Owner, AUTO);
        let groups = t["groups"].as_array().unwrap();
        assert_eq!(groups.len(), 240);
        assert!(groups.iter().all(|g| g["reconstructible"] == false));
        assert_eq!(
            groups[0]["command"]["author"], "kev:0.8b-mlx-bf16",
            "a run with a model on record never labels its argv harness"
        );
        let obs = ok(Role::Owner, "run.observations", json!({"run": AUTO}));
        let rows = obs["observations"].as_array().unwrap();
        assert_eq!(rows.len(), 240);
        assert!(
            rows.iter()
                .all(|r| r["observation"]["status"] == "not_reconstructible"
                    && r["observation"]["text"].is_null())
        );
    }

    #[test]
    fn observations_are_not_replayed_in_b1() {
        let obs = ok(Role::Owner, "run.observations", json!({"run": P01}));
        let rows = obs["observations"].as_array().unwrap();
        assert_eq!(rows.len(), 47);
        assert!(
            rows.iter()
                .all(|r| r["observation"]["status"] == "not_replayed")
        );
        assert_eq!(
            (
                rows[0]["group"].as_str(),
                rows[0]["observation_tick"].as_u64()
            ),
            (Some("mari0/probe-ckB-p01#0"), Some(1915))
        );
    }

    #[test]
    fn human_run_and_feedback_placement() {
        assert_eq!(
            tl(Role::Operator, HUMAN)["groups"]
                .as_array()
                .unwrap()
                .len(),
            500,
            "the default page"
        );
        let t = ok(
            Role::Operator,
            "run.timeline",
            json!({"run": HUMAN, "limit": 1000}),
        );
        let groups = t["groups"].as_array().unwrap();
        assert_eq!((groups.len(), t["end_tick"].as_u64()), (569, Some(3333)));
        assert_eq!(groups[0]["command"]["author"], "human");
        assert_eq!(
            groups[0]["command"]["text"],
            "…/playtrace session …/sdlpop --seed 3039323710 --start 2 --mode blind"
        );
        assert!(groups.iter().all(|g| g["reconstructible"] == false));
        let ids: Vec<String> =
            ok(Role::Operator, "feedback.list", json!({"run": HUMAN}))["feedback"]
                .as_array()
                .unwrap()
                .iter()
                .map(|f| f["id"].as_str().unwrap().to_string())
                .collect();
        assert!(ids.iter().all(|i| i.starts_with(&format!("{HUMAN}/fb-"))));
        let fb: Vec<_> = marks_of(&t, "feedback")
            .iter()
            .map(|m| (m["tick"].as_u64().unwrap(), m["label"].as_str().unwrap()))
            .collect();
        assert_eq!(
            fb,
            vec![
                (3323, ids[0].as_str()),
                (3333, ids[1].as_str()),
                (3333, ids[2].as_str()),
                (3333, ids[3].as_str())
            ]
        );
        let g = |n: usize| {
            ok(
                Role::Operator,
                "run.group",
                json!({"run": HUMAN, "group": format!("{HUMAN}#{n}")}),
            )
        };
        let at3323 = groups
            .iter()
            .position(|g| g["tick_to"].as_u64() >= Some(3323))
            .unwrap();
        assert_eq!(at3323, 568, "3323 is in the last group's range");
        let last = g(568);
        assert_eq!(
            last["feedback"]
                .as_array()
                .unwrap()
                .iter()
                .map(|f| f["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ids.iter().map(String::as_str).collect::<Vec<_>>(),
            "the same ids in feedback.list, the marks and run.group"
        );
        assert_eq!(last["observation"]["status"], "not_reconstructible");
        assert!(g(0)["feedback"].as_array().unwrap().is_empty());
        let dumped = serde_json::to_string(&last).unwrap();
        assert!(!dumped.contains("/Users/") && !dumped.contains("/private/"));
    }

    #[test]
    fn group_detail_for_probe() {
        let v = ok(
            Role::Owner,
            "run.group",
            json!({"run": P01, "group": format!("{P01}#0")}),
        );
        assert_eq!(v["summary"]["tick_from"], 1885);
        assert_eq!(v["observation"]["status"], "not_replayed");
        // No --notebook the game can reach (an absolute scratch path), so no notes.
        assert_eq!(
            (
                v["notes_shown"].as_array().unwrap().len(),
                v["notes_source"].as_str()
            ),
            (0, Some("notebook not found"))
        );
        let events: Vec<(u64, &str)> = v["events"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| (e["tick"].as_u64().unwrap(), e["kind"].as_str().unwrap()))
            .collect();
        assert!(
            events.iter().all(|(t, _)| (1885..1915).contains(t)) && events.contains(&(1885, "act")),
            "{events:?}"
        );
        assert_eq!(v["checks"].as_array().unwrap().len(), 0);
        assert_eq!(v["frames"].as_array().unwrap().len(), 0);
        let turn = &v["model_turns"][0];
        assert_eq!(
            (
                turn["model"].as_str(),
                turn["input_tokens"].as_u64(),
                turn["output_tokens"].as_u64()
            ),
            (Some("claude-haiku-5-5"), Some(2), Some(472))
        );
        assert_eq!(turn["text"]["hidden_reason"], "not stored: no turn log yet");
        assert_eq!(turn["reasoning"]["hidden_reason"], REASONING);
        assert_eq!(
            turn["calls"][0]["args"]["text"],
            "playtrace act step 30 right"
        );
        assert_eq!(turn["calls"][0]["args"]["author"], "claude-haiku-5-5");
        let dumped = serde_json::to_string(&v).unwrap();
        assert!(!dumped.contains("/Users/") && !dumped.contains("/private/"));
    }

    #[test]
    fn paths_are_clean_everywhere() {
        for run in [P01, K02, ACT, AUTO, HUMAN] {
            for role in [Role::Owner, Role::Operator] {
                let s = serde_json::to_string(&tl(role, run)).unwrap()
                    + &serde_json::to_string(&ok(role, "run.observations", json!({"run": run})))
                        .unwrap();
                assert!(!s.contains("/Users/") && !s.contains("/private/"), "{run}");
            }
        }
    }

    #[test]
    fn paging_and_errors() {
        let first = ok(
            Role::Owner,
            "run.timeline",
            json!({"run": P01, "limit": 20}),
        );
        assert_eq!(first["groups"].as_array().unwrap().len(), 20);
        assert_eq!(
            first["marks"].as_array().unwrap().len(),
            tl(Role::Owner, P01)["marks"].as_array().unwrap().len(),
            "marks are not paged"
        );
        let c = first["next_cursor"].as_str().unwrap();
        let second = ok(
            Role::Owner,
            "run.timeline",
            json!({"run": P01, "limit": 20, "cursor": c}),
        );
        assert_eq!(second["groups"][0]["index"], 20);
        let e = |req: Value| {
            super::super::call(&super::super::tests::ctx(Role::Owner), "run.group", req)
                .error
                .unwrap()
        };
        assert_eq!(
            e(json!({"run": P01, "group": "mari0/other#1"})).code,
            super::super::Code::Usage
        );
        assert_eq!(
            e(json!({"run": P01, "group": "mari0/probe-ckB-p01"})).code,
            super::super::Code::Usage
        );
        assert_eq!(
            e(json!({"run": P01, "group": "mari0/probe-ckB-p01#x"})).code,
            super::super::Code::Usage
        );
        assert_eq!(
            e(json!({"run": P01, "group": "mari0/probe-ckB-p01#999"})).code,
            super::super::Code::NotFound
        );
        let over = super::super::call(
            &super::super::tests::ctx(Role::Owner),
            "run.timeline",
            json!({"run": P01, "limit": 1001}),
        );
        assert_eq!(over.error.unwrap().code, super::super::Code::Usage);
    }

    #[test]
    fn checks_overlap_the_group() {
        let v = json!({"checks": [{"name": "overlap", "severity": "fail", "status": "fail", "findings": [
            {"tick": 10, "reason": "a", "evidence": {"last_tick": 50}}, {"tick": 70, "reason": "b"}, {"reason": "no tick"}]}]});
        let got = |lo, hi| {
            findings_in(&v, lo, hi)
                .iter()
                .map(|f| f.tick)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            (got(0, 9), got(20, 30), got(51, 69), got(70, 70)),
            (vec![], vec![10], vec![], vec![70])
        );
        assert_eq!(findings_in(&v, 20, 30)[0].last_tick, Some(50));
    }

    /// A copy of the probe run in a scratch game with a notebook in its runs dir, whose wall lines name that
    /// notebook (inside the root) or one outside it.
    fn scratch_game(tag: &str, notebook_arg: impl Fn(&std::path::Path) -> String) -> Ctx {
        let fx = super::super::tests::fixtures();
        let game =
            std::env::temp_dir().join(format!("pt-api-tl-{tag}-{}/mari0", std::process::id()));
        let _ = std::fs::remove_dir_all(&game);
        let run = game.join("runs/probe-ckB-p01");
        std::fs::create_dir_all(&run).unwrap();
        std::fs::copy(fx.join("mari0/playtrace.toml"), game.join("playtrace.toml")).unwrap();
        let src = fx.join("mari0/runs/probe-ckB-p01");
        for f in ["trace.jsonl", "inputs.jsonl", "agent.jsonl"] {
            std::fs::copy(src.join(f), run.join(f)).unwrap();
        }
        let nb = game.canonicalize().unwrap().join("runs/notebook.jsonl");
        std::fs::copy(
            fx.join("mari0/runs/notebook.smoke.jsonl"),
            game.join("runs/notebook.jsonl"),
        )
        .unwrap();
        let wall = std::fs::read_to_string(src.join("wall.jsonl")).unwrap();
        let old = wall
            .split_whitespace()
            .skip_while(|t| *t != "--notebook")
            .nth(1)
            .unwrap()
            .trim_end_matches('"')
            .to_string();
        std::fs::write(
            run.join("wall.jsonl"),
            wall.replace(&old, &notebook_arg(&nb)),
        )
        .unwrap();
        Ctx {
            role: Role::Owner,
            roots: super::super::Roots::new(&[game], &[]),
        }
    }

    #[test]
    fn notes_shown_come_from_a_notebook_inside_the_game() {
        let get = |ctx: &Ctx| {
            super::super::call(
                ctx,
                "run.group",
                json!({"run": P01, "group": format!("{P01}#0")}),
            )
            .data
            .unwrap()
        };
        let inside = get(&scratch_game("in", |nb| nb.display().to_string()));
        assert_eq!(inside["notes_source"], "notebook.jsonl");
        let n = inside["notes_shown"].as_array().unwrap();
        assert_eq!(n.len(), 1);
        assert_eq!(
            (
                n[0]["id"].as_str(),
                n[0]["created"].as_str(),
                n[0]["status_now"].as_str()
            ),
            (
                Some("0bf528b0"),
                Some("2026-11-25T10:55:43Z"),
                Some("[unchecked]")
            )
        );
        assert_eq!(
            n[0]["fact"]["text"],
            "a tap jump is not enough for the first pipe"
        );
        assert!(n[0]["kind"].is_null());
        assert!(
            !serde_json::to_string(&inside)
                .unwrap()
                .contains("/private/")
        );
        let outside = get(&scratch_game("out", |_| "/etc/passwd".into()));
        assert_eq!(
            (
                outside["notes_shown"].as_array().unwrap().len(),
                outside["notes_source"].as_str()
            ),
            (0, Some("notebook not found"))
        );
    }

    #[test]
    fn stored_run_groups_come_from_steps_and_join_on_step_seq() {
        use super::super::tests::{Ev, stored_run};
        // The look and the step observation are both at tick 22: only `step_seq` tells them apart.
        let (ctx, _db) = stored_run(
            "tl-stored",
            &[
                Ev::Look("start look"),
                Ev::Step("hold left 6; hold up 4", 22, "step one"),
                Ev::Look("look at 22"),
                Ev::Look("second look"),
                Ev::Step("hold up 4", 8, "step two"),
            ],
        );
        let t = serde_json::to_value(
            timeline(
                &ctx,
                TimelineReq {
                    run: "tl-stored/r1".into(),
                    cursor: None,
                    limit: None,
                },
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(t["store_warning"], Value::Null);
        let g = t["groups"].as_array().unwrap();
        assert_eq!(g.len(), 2, "one group per stored step, not per wall line");
        assert_eq!(
            (
                g[0]["command"]["text"].as_str(),
                g[0]["command"]["author"].as_str()
            ),
            (Some("hold left 6; hold up 4"), Some("claude-haiku-5-5"))
        );
        assert_eq!(
            (
                g[0]["tick_from"].as_u64(),
                g[0]["tick_to"].as_u64(),
                g[1]["tick_from"].as_u64(),
                g[1]["tick_to"].as_u64()
            ),
            (Some(0), Some(22), Some(22), Some(30))
        );
        assert_eq!(t["start_looks"].as_array().unwrap().len(), 1);
        assert_eq!(t["start_looks"][0]["text"]["text"], "start look");
        let page = run_page(&ctx, "tl-stored/r1").unwrap();
        let g0 = serde_json::to_value(&page.groups[0]).unwrap();
        assert_eq!(
            (
                g0["observation"]["status"].as_str(),
                g0["observation"]["text"]["text"].as_str()
            ),
            (Some("stored"), Some("step one"))
        );
        assert_eq!(g0["observation"]["sha256"].as_str().map(str::len), Some(64));
        let looks: Vec<_> = g0["looks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|l| l["text"]["text"].as_str().unwrap())
            .collect();
        assert_eq!(
            looks,
            ["look at 22", "second look"],
            "looks follow their step, in n order"
        );
        assert_eq!(
            page.groups[1]
                .observation
                .text
                .as_ref()
                .and_then(|t| t.text.as_ref())
                .map(|t| t.0.as_str()),
            Some("step two")
        );
        assert!(page.replay_error.is_none() && page.groups[1].looks.is_empty());
        assert!(
            !serde_json::to_string(&page.timeline)
                .unwrap()
                .contains("/home/x"),
            "the wall decoy is never read"
        );
    }

    #[test]
    fn stored_turns_belong_to_the_step_they_made() {
        use super::super::tests::{Ev, stored_run};
        use crate::store::turns::{Call, Link, replace};
        let (mut ctx, mut db) = stored_run(
            "tl-turns",
            &[
                Ev::Step("hold left", 5, "one"),
                Ev::Step("hold up", 5, "two"),
                Ev::Step("hold up", 5, "three"),
            ],
        );
        let id: String = db
            .query_row("SELECT id FROM runs", [], |r| r.get(0))
            .unwrap();
        crate::store::commit::close_run(&mut db, &id, crate::store::runs::EndReason::Quit).unwrap();
        let call = |tool: &str, step: Option<u64>| Call {
            tool: tool.into(),
            args: Some(json!({"action": "x"})),
            result: Some(format!("answer to {tool}")),
            step: step.map(|s| (s, Link::ToolUseId)),
            ..Default::default()
        };
        let turn = |reply: Option<&str>, calls: Vec<Call>| Turn {
            role: "player".into(),
            source: "claude_otel".into(),
            parser: "p".into(),
            model_reported: Some("claude-haiku-5-5".into()),
            cost_micro_usd: Some(250_000),
            reply: reply.map(Into::into),
            calls,
            ..Default::default()
        };
        let planner = Turn {
            role: "planner".into(),
            source: "autoplay".into(),
            tick: Some(10),
            ..turn(Some("go up"), vec![])
        };
        replace(
            &mut db,
            &id,
            &[
                turn(Some("I look."), vec![call("look", None)]),
                turn(Some(""), vec![call("step", Some(1)), call("step", Some(2))]),
                planner,
                turn(None, vec![call("step", Some(3))]),
            ],
        )
        .unwrap();
        let page = |ctx: &Ctx| {
            let p = run_page(ctx, "tl-turns/r1").unwrap();
            (
                serde_json::to_value(&p.timeline).unwrap(),
                serde_json::to_value(&p.groups).unwrap(),
            )
        };
        let (t, g) = page(&ctx);
        let ns = |i: usize| {
            g[i]["model_turns"]
                .as_array()
                .unwrap()
                .iter()
                .map(|t| t["n"].as_u64().unwrap())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            (ns(0), ns(1), ns(2)),
            (vec![2], vec![2], vec![3, 4]),
            "a turn is shown at every step it made, a goal at the step that began on its tick"
        );
        let costs: Vec<usize> = (0..3)
            .map(|i| t["groups"][i]["model_requests"].as_array().unwrap().len())
            .collect();
        assert_eq!(costs, [1, 0, 2], "its cost counts once");
        assert_eq!(t["unattributed"], json!({"requests": 1, "cost_usd": 0.25}));
        let look = &t["other_turns"][0];
        assert_eq!(
            (
                look["text"]["text"].as_str(),
                look["calls"][0]["result"]["text"].as_str()
            ),
            (Some("I look."), Some("answer to look"))
        );
        assert_eq!(
            g[0]["model_turns"][0]["text"]["hidden_reason"],
            "no words, only tool calls"
        );
        assert_eq!(
            g[2]["model_turns"][1]["text"]["hidden_reason"],
            "not captured by this player"
        );
        let step = &g[0]["model_turns"][0]["calls"][1];
        assert_eq!(
            (
                step["step"].as_u64(),
                step["step_link"].as_str(),
                &step["result"]
            ),
            (Some(2), Some("tool_use_id"), &Value::Null)
        );
        // the reasoning is in the player's log, one line per turn; a log that does not match the turns gives none
        let tool_loop = |reply: &str| Turn {
            source: "tool_loop".into(),
            ..turn(Some(reply), vec![])
        };
        replace(
            &mut db,
            &id,
            &[
                tool_loop("a"),
                tool_loop("b"),
                tool_loop("c"),
                turn(Some("d"), vec![]),
            ],
        )
        .unwrap();
        let play = ctx.roots.run("tl-turns/r1").unwrap().dir.join("play");
        std::fs::create_dir_all(&play).unwrap();
        let shown = |log: &str| {
            std::fs::write(play.join("log.jsonl"), log).unwrap();
            page(&ctx).0["other_turns"]
                .as_array()
                .unwrap()
                .iter()
                .map(|t| {
                    t["reasoning"]["text"]
                        .as_str()
                        .or(t["reasoning"]["hidden_reason"].as_str())
                        .unwrap()
                        .to_string()
                })
                .collect::<Vec<_>>()
        };
        let log = "{\"event\":\"model_skipped\"}\n{\"turn\":1,\"reasoning\":\"I THINK\"}\n{\"turn\":2,\"reasoning\":null}\n{\"turn\":3}\n";
        assert_eq!(shown(log), ["I THINK", NO_REASONING, REASONING, REASONING]);
        assert_eq!(
            shown("{\"turn\":1,\"reasoning\":\"I THINK\"}\n"),
            [REASONING; 4]
        );
        // a turn whose model is not on record is shown to the operator too, labelled
        replace(
            &mut db,
            &id,
            &[Turn {
                model_reported: None,
                ..turn(
                    Some("WORDS"),
                    vec![Call {
                        tool: "TOOL".into(),
                        ..call("ARGS", None)
                    }],
                )
            }],
        )
        .unwrap();
        ctx.role = Role::Operator;
        let (t, _) = page(&ctx);
        let c = &t["other_turns"][0]["calls"][0];
        assert_eq!(
            (&c["tool"], &c["result"]),
            (
                &json!({"text": "TOOL", "author_unknown": true}),
                &json!({"text": "answer to ARGS", "author_unknown": true})
            )
        );
    }

    #[test]
    fn run_id_without_a_database_row_warns_loudly() {
        use super::super::tests::{Ev, stored_run};
        let (ctx, _db) = stored_run("tl-missing", &[Ev::Step("hold left", 5, "x")]);
        let run = ctx.roots.run("tl-missing/r1").unwrap();
        std::fs::write(run.dir.join("run.id"), format!("{}\n", "0".repeat(32))).unwrap(); // a run id the database does not have
        let t = serde_json::to_value(
            timeline(
                &ctx,
                TimelineReq {
                    run: "tl-missing/r1".into(),
                    cursor: None,
                    limit: None,
                },
            )
            .unwrap(),
        )
        .unwrap();
        let w = t["store_warning"].as_str().unwrap();
        assert!(
            w.contains(&"0".repeat(32))
                && w.contains("PLAYTRACE_WORKSPACE")
                && !w.contains("/var/")
                && !w.contains("/tmp/"),
            "{w}"
        );
        let g = t["groups"].as_array().unwrap();
        assert_eq!(
            g.len(),
            1,
            "the file-derived timeline (the wall decoy), not the database's steps"
        );
        assert_eq!(g[0]["command"]["text"], "…/playtrace mcp"); // path-stripped
    }

    #[test]
    fn replay_failure_marks_every_group_and_shows_no_partial_text() {
        // The fixture's adapter does not exist here, so the one replay fails.
        let page = run_page(&super::super::tests::ctx(Role::Owner), P01).unwrap();
        assert_eq!(page.groups.len(), 47);
        assert!(
            page.groups
                .iter()
                .all(|g| g.observation.status == ObsStatus::ReplayFailed
                    && g.observation.text.is_none()
                    && g.observation.sha256.is_none())
        );
        let e = page.replay_error.expect("the replay's error");
        assert!(
            !e.is_empty()
                && !e.contains("/Users/")
                && !e.contains("/private/")
                && !e.contains("/var/"),
            "{e}"
        );
        // Groups that can't be rebuilt are not replayed, so a run of them has no replay error.
        let page = run_page(&super::super::tests::ctx(Role::Owner), AUTO).unwrap();
        assert!(
            page.replay_error.is_none()
                && page
                    .groups
                    .iter()
                    .all(|g| g.observation.status == ObsStatus::NotReconstructible)
        );
    }

    #[test]
    fn typed_actions_are_never_argv() {
        use super::super::tests::{Ev, stored_run};
        // An action that reads like a harness command must not become a `harness` author or a reconstructible group.
        let (ctx, _db) = stored_run(
            "tl-typed",
            &[Ev::Step("/x/playtrace session /y --mode blind", 4, "obs")],
        );
        let page = run_page(&ctx, "tl-typed/r1").unwrap();
        let s = &page.timeline.groups[0];
        assert_eq!(s.command.author.as_deref(), Some("claude-haiku-5-5"));
        assert!(!s.reconstructible);
        // No model on record: unknown author.
        let run = ctx.roots.run("tl-typed/r1").unwrap();
        std::fs::remove_file(run.dir.join("cycle/claude.json")).unwrap();
        let op = Ctx {
            role: Role::Operator,
            roots: ctx.roots.clone(),
        };
        let page = run_page(&op, "tl-typed/r1").unwrap();
        let o = &page.groups[0].observation;
        assert!(
            page.timeline.groups[0].command.author_unknown
                && o.text.as_ref().unwrap().author_unknown
                && o.sha256.is_some()
        );
    }

    #[test]
    fn a_copied_run_id_from_another_folder_is_refused() {
        use super::super::tests::{Ev, stored_run};
        let (ctx, _db) = stored_run("tl-copied", &[Ev::Step("hold left", 5, "x")]);
        let run = ctx.roots.run("tl-copied/r1").unwrap();
        let other = run.dir.parent().unwrap().join("r2");
        std::fs::create_dir_all(&other).unwrap();
        for f in ["trace.jsonl", "inputs.jsonl", "run.id"] {
            std::fs::copy(run.dir.join(f), other.join(f)).unwrap();
        }
        let t = timeline(
            &ctx,
            TimelineReq {
                run: "tl-copied/r2".into(),
                cursor: None,
                limit: None,
            },
        )
        .unwrap();
        assert!(
            t.store_warning
                .as_deref()
                .is_some_and(|w| w.contains("another run folder")),
            "{:?}",
            t.store_warning
        );
        assert!(
            timeline(
                &ctx,
                TimelineReq {
                    run: "tl-copied/r1".into(),
                    cursor: None,
                    limit: None
                }
            )
            .unwrap()
            .store_warning
            .is_none()
        );
    }
}
