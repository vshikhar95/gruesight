//! `playtrace export-imitation`: (observation, goal, action) pairs from autoplay and act runs.

use crate::autoplay::{CONFIG, Extras, PolicyActions, delta, event_note, joined, policy_input};
use crate::config::Game;
use crate::facts::{self, Facts, View};
use crate::notebook;
use crate::project::{Beat, BracketEnd, Doc, challenge_brackets};
use crate::protocol::*;
use crate::provenance;
use crate::provenance::seen;
use crate::run::{Run, read_jsonl};
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// `--window` of an autoplay segment written before `window` was recorded (the CLI default).
const DEFAULT_WINDOW: usize = 8;

struct Segment {
    from_tick: u64,
    reaction: u64,
    interval: u64,
    strict: bool,
    actions: Vec<String>,
    /// `Some(allowed)` for an `action_space: "buttons"` segment; segments without `action_space` are combos.
    buttons: Option<Vec<String>>,
    window: usize,
    policy: Option<String>,
    model: Option<String>,
    /// The fact channels the invocation showed; absent for segments written before channels existed.
    facts: Option<Facts>,
}

fn segments(dir: &Path) -> Result<Vec<Segment>> {
    let path = dir.join("autoplay").join(CONFIG);
    let text = std::fs::read_to_string(&path).with_context(|| {
        format!(
            "{}: autoplay run without {CONFIG} (made before export-imitation existed?)",
            path.display()
        )
    })?;
    let v: Value = serde_json::from_str(&text).with_context(|| path.display().to_string())?;
    let n = |s: &Value, k: &str| {
        s[k].as_u64()
            .with_context(|| format!("{}: bad {k}", path.display()))
    };
    v["segments"]
        .as_array()
        .with_context(|| format!("{}: no segments", path.display()))?
        .iter()
        .map(|s| {
            Ok(Segment {
                from_tick: n(s, "from_tick")?,
                reaction: n(s, "reaction_ticks")?,
                interval: n(s, "interval_ticks")?,
                strict: s["strict"].as_bool().unwrap_or(false),
                actions: s["actions"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|a| a.as_str().map(String::from))
                    .collect(),
                buttons: (s["action_space"] == "buttons").then(|| {
                    s["buttons"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|a| a.as_str().map(String::from))
                        .collect()
                }),
                window: s["window"].as_u64().map_or(DEFAULT_WINDOW, |w| w as usize),
                policy: s["policy"].as_str().map(String::from),
                model: s["model"].as_str().map(String::from),
                facts: s["facts"].as_array().map(|a| {
                    Facts::from_names(
                        &a.iter()
                            .filter_map(|x| x.as_str().map(String::from))
                            .collect::<Vec<_>>(),
                    )
                }),
            })
        })
        .collect()
}

fn challenge_context(b: &crate::project::Bracket, retries: u32) -> ChallengeContext {
    let (result, end_tick) = match b.end {
        BracketEnd::Open => (ChallengeResult::Unresolved, None),
        BracketEnd::Cleared(t) => (ChallengeResult::Success, Some(t)),
        BracketEnd::Failed(t) => (ChallengeResult::Fail, Some(t)),
        BracketEnd::Superseded(t) => (ChallengeResult::Superseded, Some(t)),
    };
    ChallengeContext {
        name: b.name.clone(),
        start_tick: b.start,
        inferred: b.inferred,
        result,
        end_tick,
        retries,
    }
}

/// A game event of the trace, as a delta lists it.
type Ev = (String, Value, Option<Sources>);

/// One delta of the policy's window, to be rebuilt from two replayed observations and the events between.
struct DeltaSpec {
    obs_tick: u64,
    next_tick: u64,
    events: Vec<Ev>,
}

/// What the policy was given at one decision, apart from the observations.
struct Input {
    hz: u64,
    goal: String,
    summary: String,
    last_action: String,
    actions: Vec<String>,
    /// Buttons mode: (allowed buttons, held before this decision).
    buttons: Option<(Vec<String>, Vec<String>)>,
    window: Vec<DeltaSpec>,
    /// The NOTES snapshot the policy was shown: `(n lines, sha256)`.
    notes: Option<(usize, String)>,
}

/// A pair before its observation is replayed.
struct Pending {
    ex: ImitationExample,
    obs_tick: u64,
    view: View,
    input: Option<Input>,
}

fn collect(
    dir: &Path,
    doc: &Doc,
    include_invalid: bool,
    mode: Option<Mode>,
) -> Result<Vec<Pending>> {
    let hz = f64::from(doc.header.tick_rate);
    let brackets = challenge_brackets(doc);
    let core = |b: &Beat, k: CoreKind| b.ev.kind == EventKind::Core(k);
    let game_ticks: Vec<(u64, &str)> = doc
        .beats
        .iter()
        .filter_map(|b| {
            if let EventKind::Game(k) = &b.ev.kind {
                Some((b.ev.tick, k.as_str()))
            } else {
                None
            }
        })
        .filter(|(_, k)| !facts::is_experience_kind(k))
        .collect();
    let run_facts = Facts::of(&doc.header);
    let outcome = |from: u64, to: u64| {
        game_ticks
            .iter()
            .filter(|(t, _)| *t > from && *t <= to)
            .map(|(_, k)| k.to_string())
            .collect::<Vec<_>>()
    };
    let base = |tick: u64, source, action: String, buttons: Vec<String>| ImitationExample {
        run: doc.id.clone(),
        game: doc.header.game.clone(),
        tick,
        t_s: tick as f64 / hz,
        source,
        provenance: ExampleProvenance {
            policy: None,
            model: None,
            build_commit: doc.header.build.as_ref().map(|b| b.commit.clone()),
            core: doc.header.core.clone(),
            mode: mode.unwrap_or(doc.header.mode),
            strict: doc.header.strict,
            facts: doc.header.facts.clone(),
            seed: doc.header.seed,
            start: doc.header.start.clone(),
            parent: doc.header.parent.clone(),
        },
        observation: ImitationObservation {
            tick: 0,
            text: String::new(),
            ui: Ui::default(),
            lines: None,
        },
        goal: None,
        summary: None,
        action,
        buttons,
        actions: None,
        allowed_buttons: None,
        held_before: None,
        held: None,
        deltas: None,
        last_action: None,
        confidence: None,
        probabilities: None,
        invalid: false,
        frames: None,
        outcome: vec![],
        challenge: brackets
            .at(tick)
            .map(|(b, retries)| challenge_context(b, retries)),
        primer: None,
    };
    let decisions: Vec<&Beat> = doc
        .beats
        .iter()
        .filter(|b| core(b, CoreKind::Decision))
        .collect();
    let mut out = vec![];
    if decisions.is_empty() {
        // acts the harness made (`--auto-advance` presses) are not the agent's: left out
        for b in doc
            .beats
            .iter()
            .filter(|b| core(b, CoreKind::Act) && b.ev.data["source"] != "harness")
        {
            let (buttons, frames) = b.act().unwrap();
            let mut ex = base(b.ev.tick, ImitationSource::Act, joined(&buttons), buttons);
            ex.frames = Some(frames as u32);
            ex.outcome = outcome(b.ev.tick, b.ev.tick + frames);
            out.push(Pending {
                ex,
                obs_tick: b.ev.tick,
                view: View::new(doc.header.strict, run_facts),
                input: None,
            });
        }
        return Ok(out);
    }
    let segs = segments(dir)?;
    let goals: Vec<_> = doc
        .beats
        .iter()
        .filter(|b| core(b, CoreKind::Goal))
        .collect();
    // Game events in the order the adapter reported them (the doc's own order is by tick, then rank).
    let trace: Vec<TraceRecord> = read_jsonl(&dir.join(crate::run::TRACE))?;
    let events: Vec<(u64, Ev)> = trace
        .into_iter()
        .filter_map(|r| match r {
            TraceRecord::Event(e) => match e.kind {
                EventKind::Game(k) => Some((e.tick, (k, e.data, e.sources))),
                EventKind::Core(_) => None,
            },
            TraceRecord::Header(_) => None,
        })
        .collect();
    let seg_of = |t: u64, dir: &Path| {
        segs.iter()
            .rposition(|s| s.from_tick <= t)
            .with_context(|| {
                format!(
                    "{}: decision at tick {t} precedes every autoplay segment",
                    dir.display()
                )
            })
    };
    // Every decision of a segment advances the policy's state, valid or not.
    let mut by_seg: Vec<Vec<&Beat>> = vec![vec![]; segs.len()];
    for b in &decisions {
        by_seg[seg_of(b.ev.tick, dir)?].push(b);
    }
    for (si, ds) in by_seg.iter().enumerate() {
        let seg = &segs[si];
        let applied = |d: &Beat| -> Vec<String> {
            d.ev.data["buttons"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|b| b.as_str().map(String::from))
                .collect()
        };
        // The delta each decision's step produced: observation at the decision (the first of the
        // invocation) or T - reaction, to the one an interval later; the game events from
        // T - reaction (the previous reaction step's) through the interval's first step.
        let obs_tick = |i: usize| {
            if i == 0 {
                ds[0].ev.tick
            } else {
                ds[i].ev.tick.saturating_sub(seg.reaction)
            }
        };
        let specs: Vec<DeltaSpec> = (0..ds.len())
            .map(|j| {
                let t = ds[j].ev.tick;
                let (lo, hi) = (
                    obs_tick(j),
                    t + seg.interval - seg.reaction.min(seg.interval),
                );
                DeltaSpec {
                    obs_tick: obs_tick(j),
                    next_tick: hi,
                    events: events
                        .iter()
                        .filter(|(et, (k, _, _))| {
                            *et > lo && *et <= hi && !facts::is_experience_kind(k)
                        })
                        .map(|(_, e)| e.clone())
                        .collect(),
                }
            })
            .collect();
        for (i, b) in ds.iter().enumerate() {
            let (t, d) = (b.ev.tick, &b.ev.data);
            let invalid =
                d["invalid"] == true || d.get("invalid_raw").is_some() || d.get("error").is_some(); // `invalid_raw` alone: runs from before `invalid`
            if invalid && !include_invalid {
                continue;
            }
            let g = goals
                .iter()
                .rev()
                .find(|g| g.ev.tick >= seg.from_tick && g.ev.tick <= t)
                .map(|g| &g.ev.data);
            let buttons = applied(b);
            let mut ex = base(
                t,
                ImitationSource::Autoplay,
                d["action"]
                    .as_str()
                    .map_or_else(|| joined(&buttons), String::from),
                buttons,
            );
            ex.invalid = invalid;
            if seg.buttons.is_some() {
                ex.held = Some(ex.buttons.clone());
            }
            ex.confidence = d["confidence"].as_f64();
            ex.probabilities = d
                .get("probabilities")
                .and_then(|p| serde_json::from_value(p.clone()).ok());
            ex.provenance.policy = d["policy"]
                .as_str()
                .map(String::from)
                .or_else(|| seg.policy.clone());
            ex.provenance.model = seg.model.clone();
            ex.provenance.strict |= seg.strict;
            let seg_facts = seg.facts.unwrap_or(run_facts);
            if seg.facts.is_some() {
                ex.provenance.facts = Some(seg_facts.names());
            }
            ex.primer = facts::primer(&doc.header).map(String::from);
            let notes = d
                .get("notes")
                .and_then(|n| Some((n["n"].as_u64()? as usize, n["sha256"].as_str()?.to_string())));
            ex.outcome = outcome(t, t + seg.interval);
            out.push(Pending {
                ex,
                obs_tick: obs_tick(i),
                view: View::new(doc.header.strict || seg.strict, seg_facts),
                input: Some(Input {
                    notes,
                    hz: u64::from(doc.header.tick_rate),
                    goal: g.and_then(|g| g["text"].as_str()).unwrap_or("").to_string(),
                    summary: g
                        .and_then(|g| g["summary"].as_str())
                        .unwrap_or("")
                        .to_string(),
                    last_action: if i == 0 {
                        "none".into()
                    } else {
                        joined(&applied(ds[i - 1]))
                    },
                    actions: seg.actions.clone(),
                    buttons: seg
                        .buttons
                        .clone()
                        .map(|a| (a, if i == 0 { vec![] } else { applied(ds[i - 1]) })),
                    window: specs[i.saturating_sub(seg.window)..i]
                        .iter()
                        .map(|s| DeltaSpec {
                            obs_tick: s.obs_tick,
                            next_tick: s.next_tick,
                            events: s.events.clone(),
                        })
                        .collect(),
                }),
            });
        }
    }
    out.sort_by_key(|p| p.ex.tick);
    Ok(out)
}

pub fn export(
    runs: &[PathBuf],
    out: &Path,
    mode: Option<Mode>,
    include_invalid: bool,
    game: Option<&Path>,
) -> Result<()> {
    let mut lines = String::new();
    let mut counts: BTreeMap<String, BTreeMap<&str, usize>> = BTreeMap::new();
    for dir in runs {
        let doc = Doc::load(dir)?;
        crate::settings::check_train(dir, &doc.header)?;
        let mut pend = collect(dir, &doc, include_invalid, mode)?;
        let mut ticks: Vec<u64> = pend
            .iter()
            .flat_map(|p| {
                std::iter::once(p.obs_tick).chain(
                    p.input
                        .iter()
                        .flat_map(|i| i.window.iter().flat_map(|w| [w.obs_tick, w.next_tick])),
                )
            })
            .collect();
        ticks.sort_unstable();
        ticks.dedup();
        let observed: BTreeMap<u64, Perception> = if ticks.is_empty() {
            BTreeMap::new()
        } else {
            let g = Game::for_run(dir, game)?;
            let (r, replayed) = Run::replay_as(dir, &g, &ticks, false, mode)?;
            r.abandon();
            replayed
                .observed
                .into_iter()
                .map(|s| (s.tick, s.perception))
                .collect()
        };
        let at = |t: u64| {
            observed
                .get(&t)
                .with_context(|| format!("{}: no observation at tick {t}", dir.display()))
        };
        let by_source = counts.entry(dir.display().to_string()).or_default();
        let reader = notebook::Reader::new(
            PathBuf::new(),
            Game::for_run_live(dir, game)?.runs_dir(),
            &doc.header,
        );
        for p in &mut pend {
            let per = at(p.obs_tick)?;
            let exp = crate::experience::lines(dir, &doc.header, p.view.facts, p.obs_tick)?;
            p.ex.observation = match &p.input {
                // The policy's own input, rebuilt from the same function it was built with.
                Some(i) => {
                    // The NOTES block comes from the snapshot the policy read; a run without it cannot be rebuilt: left out.
                    let notes = match &i.notes {
                        Some((n, sha)) => match notebook::snapshot_lines(dir, sha, *n) {
                            Some(l) => reader.block(&l),
                            None => {
                                *by_source.entry("notes_missing").or_default() += 1;
                                continue;
                            }
                        },
                        None => None,
                    };
                    let deltas = i
                        .window
                        .iter()
                        .map(|w| {
                            let evs = w
                                .events
                                .iter()
                                .map(|(k, d, s)| event_note(k, d, s, p.view.strict))
                                .collect();
                            Ok(delta(
                                &seen(at(w.obs_tick)?, &p.view),
                                &seen(at(w.next_tick)?, &p.view),
                                evs,
                            ))
                        })
                        .collect::<Result<Vec<Value>>>()?;
                    let space = match &i.buttons {
                        Some((buttons, held)) => PolicyActions::Buttons { buttons, held },
                        None => PolicyActions::Combos {
                            actions: &i.actions,
                            last_action: &i.last_action,
                        },
                    };
                    let extras = Extras {
                        primer: facts::primer(&doc.header),
                        notes: notes.as_deref(),
                    };
                    let input = policy_input(
                        p.ex.tick, i.hz, &i.goal, &i.summary, &deltas, per, &p.view, &exp, &extras,
                        space,
                    );
                    p.ex.goal = Some(i.goal.clone());
                    p.ex.summary = Some(i.summary.clone());
                    match &i.buttons {
                        Some((allowed, held)) => {
                            (p.ex.allowed_buttons, p.ex.held_before) =
                                (Some(allowed.clone()), Some(held.clone()))
                        }
                        None => {
                            (p.ex.actions, p.ex.last_action) =
                                (Some(i.actions.clone()), Some(i.last_action.clone()))
                        }
                    }
                    p.ex.deltas = Some(deltas);
                    serde_json::from_value(input["observation"].clone())?
                }
                None => serde_json::from_value(crate::autoplay::observation(per, &p.view, &exp))?,
            };
            p.ex.observation.lines = provenance::with_experience(seen(per, &p.view), &exp).lines;
            lines += &(serde_json::to_string(&p.ex)? + "\n");
            *by_source
                .entry(if p.ex.source == ImitationSource::Act {
                    "act"
                } else {
                    "autoplay"
                })
                .or_default() += 1;
        }
    }
    std::fs::create_dir_all(out)?;
    std::fs::write(out.join("examples.jsonl"), lines)?;
    let manifest = json!({
        "runs": runs.iter().map(|r| r.display().to_string()).collect::<Vec<_>>(),
        "counts": counts,
        "created": humantime::format_rfc3339_seconds(std::time::SystemTime::now()).to_string(),
        "schema": "examples.jsonl: one ImitationExample per line (schema/imitation_example.json): for autoplay, the policy's exact input (observation, goal, summary, deltas, actions, last_action) and its answer (action, applied buttons); for act, the observation and the buttons; plus the labelled observation lines, outcome (game event kinds in the following interval)",
    });
    std::fs::write(
        out.join("manifest.json"),
        serde_json::to_string_pretty(&manifest)? + "\n",
    )?;
    let total: usize = counts
        .values()
        .flat_map(|m| m.iter())
        .filter(|(k, _)| **k != "notes_missing")
        .map(|(_, n)| n)
        .sum();
    let missing: usize = counts.values().filter_map(|m| m.get("notes_missing")).sum();
    println!(
        "{total} examples from {} runs -> {}",
        runs.len(),
        out.join("examples.jsonl").display()
    );
    if missing > 0 {
        println!(
            "{missing} autoplay examples left out: their NOTES snapshot is missing (autoplay/notes/<sha256>.jsonl)"
        );
    }
    Ok(())
}
