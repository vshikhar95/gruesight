//! Episodes and run counts, derived from a run's rows. Nothing here is stored: experiment analysis
//! takes every number it uses (steps, ticks, deaths, episodes) from `run_counts`.
//!
//! Rules:
//! - Counts cover played steps (`seq > fork_seq`) and played ticks (from `parent_tick`, or 0) only.
//! - Episode 1 starts at the first played tick.
//! - An event whose standard kind is `fail` (a death) or `success` ends the episode it happens in, at its tick.
//!   Only an event strictly after the episode's start counts, so an event at the start tick (the opening
//!   events, or a fork's inherited checkpoint events) ends nothing, and a second event at the same tick ends nothing.
//!   The next episode starts at that tick.
//! - When the run closes, the open episode is truncated. An episode with no played ticks and no steps is not reported.
//! - A step belongs to the episode it started in (its `tick_before`), so a step that starts at an episode's
//!   end tick belongs to the next episode.
//! - `first_death_step` is the played step (1-based, among played steps) during which the first death
//!   happened: the one with `tick_before < death tick <= tick_after`.

use anyhow::{Context, Result};
use rusqlite::{Connection, params};
use serde::Serialize;

use super::export::read_export_in;
pub use super::runs::RunOutcome;
use super::runs::{EndReason, RunRow, read_run};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EpisodeEnd {
    Terminated,
    Truncated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Death,
    Success,
}

/// Field order is the order of the JSON `run-counts` prints.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Episode {
    pub steps: u64,
    pub ticks: u64,
    pub end: EpisodeEnd,
    /// `None` for a truncated episode.
    pub outcome: Option<Outcome>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RunCounts {
    pub steps: u64,
    pub ticks: u64,
    pub deaths: u64,
    pub end_reason: EndReason,
    pub transport: String,
    pub step_grain: String,
    pub first_death_step: Option<u64>,
    pub episodes: Vec<Episode>,
    pub run_sha256: String,
    /// The sha a ledger row pins the run's model turns with (`store::turns`).
    pub turns_sha256: String,
    /// The run row's effective settings (a fork's `[store]` is laid over its parent's, so the row is the truth). Appended after the original keys.
    pub budget_shown: String,
    pub claims_told: bool,
    pub note_limit: u64,
    pub turn_cap: Option<u64>,
    /// What could end the run inside the game; absent when the run has none of it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub goal: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lose: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tick_budget: Option<u64>,
    pub outcome: RunOutcome,
}

#[cfg(test)] // `run_counts` derives the episodes inside its own transaction
/// The episodes of a run, in order. On an open run the unfinished last episode is reported as truncated.
pub fn episodes(c: &Connection, run: &str) -> Result<Vec<Episode>> {
    let tx = c.unchecked_transaction()?;
    let r = read_run(&tx, run)?.with_context(|| format!("no such run {run}"))?;
    Ok(derive(&tx, &r)?.episodes)
}

/// The tick of each death of a run, in order, by the same rule as the counts: the end ticks of the episodes
/// a `fail` ended. `recap` numbers deaths from this list and `note --death N` resolves N in it, so a note's
/// stamp and a ledger row's `deaths` cannot disagree.
pub fn death_ticks(c: &Connection, run: &str) -> Result<Vec<u64>> {
    let tx = c.unchecked_transaction()?;
    let r = read_run(&tx, run)?.with_context(|| format!("no such run {run}"))?;
    Ok(derive(&tx, &r)?.death_ticks)
}

/// The counts of a closed run and the sha of its export, from one read transaction.
/// An open run is refused: its counts are not final.
/// The exit status of `playtrace run-counts` when the run is still open: the one answer a caller (the relay) may act on ("close it first"). Every other failure exits 1.
pub const RUN_OPEN_EXIT: i32 = 3;

/// `run_counts` of a run that is not closed yet.
#[derive(Debug)]
pub struct RunOpen(pub String);

impl std::fmt::Display for RunOpen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "run {} is still open, so its counts are not final; close it (or let it end) first",
            self.0
        )
    }
}

impl std::error::Error for RunOpen {}

pub fn run_counts(c: &Connection, run: &str) -> Result<RunCounts> {
    let tx = c.unchecked_transaction()?;
    let r = read_run(&tx, run)?.with_context(|| format!("no such run {run}"))?;
    if !r.closed {
        return Err(RunOpen(run.to_string()).into());
    }
    let end_reason = r.end_reason.context("a closed run has an end reason")?;
    let d = derive(&tx, &r)?;
    let export = read_export_in(&tx, run)?;
    Ok(RunCounts {
        steps: d.steps,
        ticks: d.ticks,
        deaths: d.deaths,
        end_reason,
        transport: r.transport,
        step_grain: r.step_grain,
        first_death_step: d.first_death_step,
        episodes: d.episodes,
        run_sha256: export.run_sha256,
        budget_shown: r.budget_shown,
        claims_told: r.claims_told,
        note_limit: r.note_limit,
        turn_cap: r.turn_cap,
        goal: r.ends.goal,
        lose: r.ends.lose,
        tick_budget: r.ends.tick_budget,
        outcome: end_reason.outcome(),
        turns_sha256: super::turns::turns_sha256(&tx, run)?,
    })
}

struct Derived {
    steps: u64,
    ticks: u64,
    deaths: u64,
    first_death_step: Option<u64>,
    episodes: Vec<Episode>,
    death_ticks: Vec<u64>,
}

/// Must run inside the caller's read transaction.
fn derive(c: &Connection, r: &RunRow) -> Result<Derived> {
    let start = r.parent_tick.unwrap_or(0);
    // (seq, tick_before, tick_after) of the played steps.
    let steps: Vec<(u64, u64, u64)> = c
        .prepare("SELECT seq, tick_before, tick_after FROM steps WHERE run_id = ?1 AND seq > ?2 ORDER BY seq")?
        .query_map(params![r.id, r.fork_seq], |x| Ok((x.get(0)?, x.get(1)?, x.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;

    // Where episodes end: the first fail/success event after the current episode's start.
    let mut cuts: Vec<(u64, Outcome)> = vec![];
    let mut episode_start = start;
    let mut stmt = c.prepare("SELECT tick, standard_kind FROM events WHERE run_id = ?1 AND standard_kind IN ('fail', 'success') AND tick > ?2 ORDER BY tick, ordinal")?;
    for e in stmt.query_map(params![r.id, start], |x| {
        Ok((x.get::<_, u64>(0)?, x.get::<_, String>(1)?))
    })? {
        let (tick, kind) = e?;
        if tick > episode_start {
            cuts.push((
                tick,
                if kind == "fail" {
                    Outcome::Death
                } else {
                    Outcome::Success
                },
            ));
            episode_start = tick;
        }
    }

    let end_tick = r.tick.max(start);
    // A step belongs to the episode it started in: the number of cuts at or before its start picks the episode.
    let mut per_episode = vec![0u64; cuts.len() + 1];
    for s in &steps {
        per_episode[cuts.partition_point(|c| c.0 <= s.1)] += 1;
    }
    let mut episodes = vec![];
    let mut from = start;
    for (i, &n) in per_episode.iter().enumerate() {
        let to = cuts.get(i).map_or(end_tick, |c| c.0);
        let (end, outcome) = match cuts.get(i) {
            Some(c) => (EpisodeEnd::Terminated, Some(c.1)),
            None => (EpisodeEnd::Truncated, None),
        };
        if end == EpisodeEnd::Terminated || to > from || n > 0 {
            episodes.push(Episode {
                steps: n,
                ticks: to - from,
                end,
                outcome,
            });
        }
        from = to;
    }

    // A death must fall inside a played step; if none does, the run's rows disagree with each other.
    let first_death_step = match cuts.iter().find(|c| c.1 == Outcome::Death) {
        None => None,
        Some(&(t, _)) => Some(
            steps
                .iter()
                .find(|s| s.1 < t && t <= s.2)
                .map(|s| s.0 - r.fork_seq)
                .with_context(|| {
                    format!("run {}: a death at tick {t} is inside no played step", r.id)
                })?,
        ),
    };
    Ok(Derived {
        steps: steps.len() as u64,
        ticks: end_tick - start,
        deaths: cuts.iter().filter(|c| c.1 == Outcome::Death).count() as u64,
        first_death_step,
        episodes,
        death_ticks: cuts
            .iter()
            .filter(|c| c.1 == Outcome::Death)
            .map(|c| c.0)
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::super::commit::{EventRow, close_run};
    use super::super::runs::{NewRun, create_run};
    use super::super::testkit::{HEADER, ev, new_run, open_tmp, step};
    use super::*;

    fn ep(steps: u64, ticks: u64, outcome: Option<Outcome>) -> Episode {
        Episode {
            steps,
            ticks,
            end: if outcome.is_some() {
                EpisodeEnd::Terminated
            } else {
                EpisodeEnd::Truncated
            },
            outcome,
        }
    }

    fn closed_run(c: &mut Connection, steps: &[(u64, Vec<EventRow>)]) -> String {
        let run = new_run(c, NewRun::default());
        let (mut tick, mut prior) = (0, 0);
        for (ticks, events) in steps {
            tick = step(c, &run, prior, tick, *ticks, events.clone());
            prior += 1;
        }
        close_run(c, &run, EndReason::Quit).unwrap();
        run
    }

    #[test]
    fn episode_rules() {
        let (_d, mut c) = open_tmp();
        // No death: one truncated episode with everything in it.
        let run = closed_run(&mut c, &[(10, vec![]), (10, vec![]), (10, vec![])]);
        assert_eq!(episodes(&c, &run).unwrap(), [ep(3, 30, None)]);
        let n = run_counts(&c, &run).unwrap();
        assert_eq!(
            (n.steps, n.ticks, n.deaths, n.first_death_step),
            (3, 30, 0, None)
        );

        // A death ends an episode at its tick; the next one starts there. The death step stops at tick 25.
        let run = closed_run(
            &mut c,
            &[(10, vec![]), (15, vec![ev(25, Some("fail"))]), (15, vec![])],
        );
        assert_eq!(
            episodes(&c, &run).unwrap(),
            [ep(2, 25, Some(Outcome::Death)), ep(1, 15, None)]
        );
        let n = run_counts(&c, &run).unwrap();
        assert_eq!(
            (n.steps, n.ticks, n.deaths, n.first_death_step),
            (3, 40, 1, Some(2))
        );

        // A death on the last step leaves no empty episode behind it.
        let run = closed_run(&mut c, &[(10, vec![]), (15, vec![ev(25, Some("fail"))])]);
        assert_eq!(
            episodes(&c, &run).unwrap(),
            [ep(2, 25, Some(Outcome::Death))]
        );

        // A success also ends an episode, but is not a death.
        let run = closed_run(&mut c, &[(10, vec![ev(10, Some("success"))]), (5, vec![])]);
        assert_eq!(
            episodes(&c, &run).unwrap(),
            [ep(1, 10, Some(Outcome::Success)), ep(1, 5, None)]
        );
        let n = run_counts(&c, &run).unwrap();
        assert_eq!((n.deaths, n.first_death_step), (0, None));

        // Only the first terminating event of a tick counts; an event at the episode's start ends nothing;
        // a kind merely named like a standard kind (no standard_kind) ends nothing.
        let mut named_fail = ev(5, None);
        named_fail.kind = "fail".into();
        let run = closed_run(
            &mut c,
            &[
                (
                    10,
                    vec![
                        ev(0, Some("fail")),
                        named_fail,
                        ev(8, Some("fail")),
                        ev(8, Some("success")),
                    ],
                ),
                (10, vec![ev(18, Some("fail"))]),
            ],
        );
        assert_eq!(
            episodes(&c, &run).unwrap(),
            [
                ep(1, 8, Some(Outcome::Death)),
                ep(1, 10, Some(Outcome::Death)),
                ep(0, 2, None)
            ]
        );
        assert_eq!(run_counts(&c, &run).unwrap().deaths, 2);

        // A run with no steps has no episodes. Zero-tick steps are kept, in the episode they started in.
        let run = closed_run(&mut c, &[]);
        assert_eq!(episodes(&c, &run).unwrap(), []);
        let run = closed_run(
            &mut c,
            &[(0, vec![]), (4, vec![ev(4, Some("fail"))]), (0, vec![])],
        );
        assert_eq!(
            episodes(&c, &run).unwrap(),
            [ep(2, 4, Some(Outcome::Death)), ep(1, 0, None)]
        );
    }

    #[test]
    fn a_death_inside_no_played_step_is_an_error() {
        let (_d, mut c) = open_tmp();
        let run = closed_run(&mut c, &[(10, vec![]), (10, vec![])]);
        run_counts(&c, &run).unwrap();
        // A second run whose only death lies past every step: its rows disagree, so it has no first_death_step to report.
        let bad = new_run(&mut c, NewRun::default());
        step(&mut c, &bad, 0, 0, 10, vec![]);
        c.execute("INSERT INTO events (run_id, tick, ordinal, kind, standard_kind, data_json) VALUES (?1, 50, 0, 'fall', 'fail', '{}')", [&bad]).unwrap();
        c.execute("UPDATE runs SET tick = 60 WHERE id = ?1", [&bad])
            .unwrap();
        let e = episodes(&c, &bad).unwrap_err().to_string();
        assert!(e.contains("inside no played step"), "{e}");
    }

    #[test]
    fn step_belongs_to_episode_it_started_in() {
        let (_d, mut c) = open_tmp();
        // Step 2 runs from tick 10 to 40 and the death is at tick 30 (nothing stopped it): it is episode 1's.
        // Step 3 starts at tick 40 and is episode 2's. first_death_step names the step the death happened in.
        let run = closed_run(
            &mut c,
            &[(10, vec![]), (30, vec![ev(30, Some("fail"))]), (10, vec![])],
        );
        assert_eq!(
            episodes(&c, &run).unwrap(),
            [ep(2, 30, Some(Outcome::Death)), ep(1, 20, None)]
        );
        assert_eq!(run_counts(&c, &run).unwrap().first_death_step, Some(2));

        // A step that starts exactly at the death tick belongs to the next episode.
        let run = closed_run(
            &mut c,
            &[
                (10, vec![ev(10, Some("fail"))]),
                (10, vec![]),
                (10, vec![ev(30, Some("fail"))]),
            ],
        );
        assert_eq!(
            episodes(&c, &run).unwrap(),
            [
                ep(1, 10, Some(Outcome::Death)),
                ep(2, 20, Some(Outcome::Death))
            ]
        );
        let n = run_counts(&c, &run).unwrap();
        assert_eq!((n.deaths, n.first_death_step), (2, Some(1)));
    }

    #[test]
    fn fork_counts_only_played_steps() {
        let (_d, mut c) = open_tmp();
        let parent = closed_run(&mut c, &[(3, vec![]), (2, vec![])]);
        // A fork of the parent at tick 5 that inherited both steps (copied by hand: the fork command copies them),
        // including a death at tick 4 and an event at the checkpoint tick 5, neither of which is the fork's.
        let run = new_run(
            &mut c,
            NewRun {
                parent_run: Some(parent.clone()),
                parent_tick: Some(5),
                fork_seq: 2,
                step_budget: Some(2),
                ..NewRun::default()
            },
        );
        c.execute_batch(&format!(
            "INSERT INTO steps (run_id, seq, action, tick_before, tick_after) VALUES ('{run}', 1, 'tap right', 0, 3), ('{run}', 2, 'tap right', 3, 5);
             INSERT INTO inputs VALUES ('{run}', 0, 3, '[\"right\"]', 1), ('{run}', 3, 2, '[\"right\"]', 2);
             INSERT INTO events (run_id, tick, ordinal, kind, standard_kind, data_json) VALUES ('{run}', 4, 0, 'fall', 'fail', '{{}}'), ('{run}', 5, 0, 'fall', 'fail', '{{}}');
             UPDATE runs SET head_seq = 2, tick = 5 WHERE id = '{run}';"
        ))
        .unwrap();
        let t = step(&mut c, &run, 2, 5, 10, vec![ev(9, Some("fail"))]);
        step(&mut c, &run, 3, t, 6, vec![]); // the second played step spends the budget and closes the run
        let n = run_counts(&c, &run).unwrap();
        assert_eq!(
            (n.steps, n.ticks, n.deaths, n.end_reason, n.first_death_step),
            (2, 16, 1, EndReason::StepBudget, Some(1))
        );
        assert_eq!(
            n.episodes,
            [ep(1, 4, Some(Outcome::Death)), ep(1, 12, None)]
        );
        // The fork inherited neither the parent's closed state nor its end reason; the parent's own counts are unchanged.
        assert_eq!(run_counts(&c, &parent).unwrap().end_reason, EndReason::Quit);
        assert_eq!(run_counts(&c, &parent).unwrap().steps, 2);
    }

    #[test]
    fn run_records_transport() {
        let (_d, mut c) = open_tmp();
        for t in ["mcp", "cli", "tool_loop", "none"] {
            let run = new_run(
                &mut c,
                NewRun {
                    transport: t.into(),
                    ..NewRun::default()
                },
            );
            close_run(&mut c, &run, EndReason::ClosedByHarness).unwrap();
            let n = run_counts(&c, &run).unwrap();
            assert_eq!(
                (n.transport.as_str(), n.step_grain.as_str(), n.end_reason),
                (t, "call", EndReason::ClosedByHarness)
            );
            assert!(
                serde_json::to_string(&n)
                    .unwrap()
                    .contains(&format!(r#""transport":"{t}""#))
            );
        }
        // An unknown transport cannot be recorded (the schema CHECK).
        assert!(
            create_run(
                &mut c,
                &NewRun {
                    transport: "carrier_pigeon".into(),
                    header_json: HEADER.into(),
                    ..NewRun::default()
                }
            )
            .is_err()
        );
    }

    #[test]
    fn counts_json_has_the_documented_keys_in_order() {
        let (_d, mut c) = open_tmp();
        let run = closed_run(&mut c, &[(10, vec![ev(10, Some("fail"))]), (5, vec![])]);
        let j = serde_json::to_string(&run_counts(&c, &run).unwrap()).unwrap();
        let keys = [
            "steps",
            "ticks",
            "deaths",
            "end_reason",
            "transport",
            "step_grain",
            "first_death_step",
            "episodes",
            "run_sha256",
        ];
        let at: Vec<usize> = keys
            .iter()
            .map(|k| j.find(&format!("\"{k}\":")).unwrap())
            .collect();
        assert!(at.windows(2).all(|w| w[0] < w[1]), "{j}");
        // the run row's effective settings follow the original keys
        assert!(j.find("\"budget_shown\":").unwrap() > at[8], "{j}");
        assert!(
            j.contains(r#""claims_told":"#)
                && j.contains(r#""note_limit":"#)
                && j.contains(r#""turn_cap":null"#)
                && j.contains(r#""outcome":"stopped""#),
            "{j}"
        );
        assert!(!j.contains("measures") && !j.contains("step_id"), "{j}");
        assert!(j.contains(r#""episodes":[{"steps":1,"ticks":10,"end":"terminated","outcome":"death"},{"steps":1,"ticks":5,"end":"truncated","outcome":null}]"#), "{j}");
    }

    #[test]
    fn run_counts_refuses_an_open_run_and_an_unknown_one() {
        let (_d, mut c) = open_tmp();
        let run = new_run(&mut c, NewRun::default());
        step(&mut c, &run, 0, 0, 3, vec![]);
        let e = run_counts(&c, &run).unwrap_err().to_string();
        assert!(e.contains("still open"), "{e}");
        assert!(
            run_counts(&c, &run).unwrap_err().is::<RunOpen>(),
            "an open run is its own error type: the binary exits {RUN_OPEN_EXIT} for it"
        );
        assert!(!run_counts(&c, &"0".repeat(32)).unwrap_err().is::<RunOpen>());
        assert!(
            run_counts(&c, &"0".repeat(32))
                .unwrap_err()
                .to_string()
                .contains("no such run")
        );
        assert!(episodes(&c, &"0".repeat(32)).is_err());
    }

    #[test]
    fn end_reason_outcome_classification() {
        for r in [
            EndReason::GoalReached,
            EndReason::Lost,
            EndReason::TickBudget,
            EndReason::StepBudget,
        ] {
            assert_eq!(r.outcome(), RunOutcome::Completed, "{r:?}");
        }
        assert_eq!(EndReason::AdapterFailed.outcome(), RunOutcome::Failed);
        for r in [
            EndReason::TurnCap,
            EndReason::PlayerStuck,
            EndReason::Quit,
            EndReason::ClosedByHarness,
        ] {
            assert_eq!(r.outcome(), RunOutcome::Stopped, "{r:?}");
        }
    }
}
