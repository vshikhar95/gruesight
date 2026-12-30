use crate::command::Until;
use crate::config::Game;
use crate::project::Doc;
use crate::protocol::{CoreKind, EventKind, Hello, StandardEvent};
use crate::run::Run;
use anyhow::{Result, bail};
use serde_json::json;
use std::path::Path;

fn objective(text: &str, hello: &Hello) -> Result<Until> {
    let condition = Until::parse(text, hello)?;
    if condition.mapped.is_empty() && !hello.event_kinds.iter().any(|k| k.kind == condition.kind) {
        bail!("this game declares no event for objective {text:?}");
    }
    Ok(condition)
}

pub fn run(
    dir: &Path,
    game: Option<&Path>,
    goal: Option<&str>,
    progress: Option<&str>,
    budget: Option<u64>,
) -> Result<()> {
    // Without --goal the run is scored by the goal and the ticks it was started with, whoever played it.
    let own = crate::player_text::read_knobs_or_default(dir, game)?.ends;
    let budget = budget.or(own.tick_budget.filter(|_| goal.is_none()));
    let lose = own.lose.filter(|_| goal.is_none());
    let Some(goal) = goal.map(str::to_owned).or(own.goal) else {
        bail!("this run was started without a goal: name one with --goal")
    };
    let goal = goal.as_str();
    let game = Game::for_run(dir, game)?;
    let trace = crate::run::read_jsonl(&dir.join(crate::run::TRACE))?;
    let (replayed, verified) = Run::replay_records(dir, &game, &[], false, None, &trace)?;
    verified.require_hashed_tail()?;
    let condition = objective(goal, &replayed.hello)?;
    let lose = lose.map(|l| objective(&l, &replayed.hello)).transpose()?;
    let milestone = progress
        .map(|p| objective(p, &replayed.hello))
        .transpose()?;
    let closed = replayed.closed;
    replayed.abandon();

    let doc = Doc::from_trace(dir, trace)?;
    if doc.beats.iter().any(|b| {
        b.ev.kind == EventKind::Core(CoreKind::RunEnd) && b.ev.data["reason"] == "adapter_error"
    }) {
        bail!("adapter failed during this run; exclude it from game scores");
    }
    let fork = doc.header.parent.as_ref().map(|p| p.tick);
    let start = fork.unwrap_or(0);
    if start > verified.ticks {
        bail!("fork tick exceeds the last verified tick");
    }
    let deadline = budget.map(|n| start.saturating_add(n));
    let end = deadline.unwrap_or(verified.ticks).min(verified.ticks);
    let eligible = |tick| fork.is_none_or(|f| tick > f) && tick <= end;
    let first = |until: &Until| {
        doc.beats.iter().find_map(|b| match &b.ev.kind {
            EventKind::Game(kind)
                if eligible(b.ev.tick) && until.matches_data(kind, &b.ev.data) =>
            {
                Some(b.ev.tick)
            }
            _ => None,
        })
    };
    let reached = first(&condition);
    // As in play: the loss wins when both come on one tick.
    let lost = lose
        .as_ref()
        .and_then(first)
        .filter(|&l| reached.is_none_or(|r| l <= r));
    let reached = reached.filter(|_| lost.is_none());
    let fails = doc
        .beats
        .iter()
        .filter(|b| {
            eligible(b.ev.tick)
                && b.ev.tick <= reached.or(lost).unwrap_or(end)
                && matches!(b.std, Some(StandardEvent::Fail { .. }))
        })
        .count();
    let status = if reached.is_some() {
        "reached"
    } else if lost.is_some() {
        "lost"
    } else if deadline.is_some_and(|t| verified.ticks >= t) {
        "budget_exhausted"
    } else if closed {
        "closed_without_goal"
    } else {
        "in_progress"
    };
    let stop = reached.or(lost).unwrap_or(end);
    // A goal/decision at tick T governs input starting at T+1. Fork drops parent decisions at T.
    let calls = |kind| {
        doc.beats
            .iter()
            .map(|b| &b.ev)
            .filter(move |e| e.kind == EventKind::Core(kind) && (start..stop).contains(&e.tick))
    };
    let decisions = calls(CoreKind::Decision).count();
    let invalid = calls(CoreKind::Decision)
        .filter(|e| e.data["invalid"] == true || !e.data["error"].is_null())
        .count();
    let latencies: Vec<_> = calls(CoreKind::Decision)
        .filter_map(|e| e.data["latency_ms"].as_u64())
        .collect();
    let goals: Vec<_> = calls(CoreKind::Goal).collect();
    let instructions = goals.iter().try_fold(0u64, |sum, g| {
        sum.checked_add(g.data["controller_instructions"].as_u64()?)
    });
    let milestones: Vec<_> = doc
        .beats
        .iter()
        .filter_map(|b| match &b.ev.kind {
            EventKind::Game(k)
                if eligible(b.ev.tick)
                    && b.ev.tick <= stop
                    && milestone
                        .as_ref()
                        .is_some_and(|m| m.matches_data(k, &b.ev.data)) =>
            {
                Some(b.ev.tick)
            }
            _ => None,
        })
        .collect();
    let intervals: Vec<_> = goals.iter().enumerate().map(|(i, g)| {
        let next = goals.get(i + 1).map_or(stop, |n| n.tick);
        json!({"from": g.tick, "to": next, "milestones": milestones.iter().filter(|&&t| t > g.tick && t <= next).count()})
    }).collect();
    println!(
        "{}",
        json!({
            "schema": "playtrace.score/1", "run": doc.id, "game": doc.header.game, "game_version": doc.header.game_version,
            "game_seed": doc.header.seed, "start": doc.header.start, "mode": doc.header.mode, "strict": doc.header.strict,
            "parent": doc.header.parent, "start_tick": start, "tick_rate": doc.header.tick_rate, "budget_ticks": budget,
            "verified_ticks": verified.ticks, "verified_hashes": verified.hashes, "goal": goal, "status": status,
            "reached": reached.is_some(), "goal_tick": reached, "ticks_to_goal": reached.map(|t| t - start),
            "fail_events": fails, "progress_event": progress, "milestones": milestones.len(),
            "decisions": decisions, "invalid_or_failed_decisions": invalid,
            "mean_decision_ms": (!latencies.is_empty()).then(|| latencies.iter().map(|&n| n as f64).sum::<f64>() / latencies.len() as f64),
            "planner_calls": goals.len(), "planner_errors": goals.iter().filter(|g| !g.data["error"].is_null()).count(),
            "planner_calls_per_100_ticks": (stop > start).then(|| 100.0 * goals.len() as f64 / (stop - start) as f64),
            "controller_instructions": instructions, "planner_intervals": intervals
        })
    );
    Ok(())
}
