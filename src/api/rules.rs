//! The derivation rules (backend.md §0.3, hux §2.2-§2.6), in one place so the viewer, the server and the
//! operator get the same numbers: deaths after the fork tick, the cost source, the replay badge, the end tick,
//! human runs and feedback lines. Command grouping lives in `timeline.rs`.

use super::author::{Author, Authored, authored};
use super::envelope::{ApiError, Untrusted, UntrustedJson};
use super::ids::{RunRef, lines, numbered};
use crate::protocol::{
    AgentEvent, AgentKind, CoreKind, EventKind, Header, InputRecord, StandardKind, TraceEvent,
    TraceRecord, WallStamp,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;

/// The run's header and events, from `trace.jsonl` (no replay). Unparseable event lines are skipped and
/// counted; an unreadable header is an error.
pub struct Trace {
    pub header: Header,
    pub events: Vec<TraceEvent>,
    #[allow(dead_code)] // ponytail: no resource reports skipped trace lines yet
    pub bad_lines: usize,
}

pub fn trace(run: &RunRef) -> Result<Trace, ApiError> {
    let text = run.read(crate::run::TRACE)?.unwrap_or_default();
    let mut it = lines(&text);
    let header = match it.next().map(serde_json::from_str::<TraceRecord>) {
        Some(Ok(TraceRecord::Header(h))) => h,
        _ => {
            return Err(ApiError::new(
                super::envelope::Code::Internal,
                format!("run {}: trace.jsonl has no readable header", run.id()),
                "check the run with `playtrace check`",
            ));
        }
    };
    let (mut events, mut bad_lines) = (vec![], 0);
    for l in it {
        match serde_json::from_str::<TraceRecord>(l) {
            Ok(TraceRecord::Event(e)) => events.push(e),
            _ => bad_lines += 1,
        }
    }
    Ok(Trace {
        header,
        events,
        bad_lines,
    })
}

/// Parse each complete line of a run file as `T`, skipping lines that don't parse. Absent file = empty.
pub fn jsonl<T: serde::de::DeserializeOwned>(run: &RunRef, rel: &str) -> Result<Vec<T>, ApiError> {
    Ok(run
        .read(rel)?
        .map(|t| {
            lines(&t)
                .filter_map(|l| serde_json::from_str(l).ok())
                .collect()
        })
        .unwrap_or_default())
}

pub fn wall(run: &RunRef) -> Result<Vec<WallStamp>, ApiError> {
    jsonl(run, crate::run::WALL)
}

pub fn agent(run: &RunRef) -> Result<Vec<AgentEvent>, ApiError> {
    jsonl(run, crate::agent::AGENT)
}

/// The end tick: the sum of `inputs.jsonl` frames. A fork's inputs carry its parent's prefix, so this is the
/// absolute tick (checked against the ledger's `end_tick` for probe-ckB-p01: 4197).
pub fn end_tick(run: &RunRef) -> Result<u64, ApiError> {
    Ok(jsonl::<InputRecord>(run, "inputs.jsonl")?
        .iter()
        .map(|i| i.frames as u64)
        .sum())
}

/// The game kinds whose standard kind is `fail` (hello `event_kinds[].standard`). There is no `death`
/// standard kind: sdlpop's `death`, mari0's `fail` and a private game's `death` and `setback` all declare `fail`.
pub fn fail_kinds(h: &Header) -> BTreeSet<String> {
    h.event_kinds
        .iter()
        .filter(|k| k.standard == Some(StandardKind::Fail))
        .map(|k| k.kind.clone())
        .collect()
}

/// The fork tick, or `None` for a run that is not a fork.
pub fn fork_tick(h: &Header) -> Option<u64> {
    h.parent.as_ref().map(|p| p.tick)
}

/// The events a run recorded itself. A fork's trace carries its parent's events up to and including the fork
/// tick T (`header.parent.tick`), so a fork's own events start at its first `act` with tick >= T; with no such
/// act, at the first event past T. A run that is not a fork has them all.
pub fn own_events<'a>(h: &Header, events: &'a [TraceEvent]) -> &'a [TraceEvent] {
    let Some(t) = fork_tick(h) else { return events };
    let from = events
        .iter()
        .position(|e| e.tick >= t && matches!(e.kind, EventKind::Core(CoreKind::Act)))
        .or_else(|| events.iter().position(|e| e.tick > t))
        .unwrap_or(events.len());
    &events[from..]
}

/// `(deaths, setbacks)` over the run's own events. `deaths` is `None` when the header declares no `fail` kind
/// (unknown, not 0). A kind named `setback` counts as a setback; `setbacks` is `None` for games without one.
pub fn deaths(h: &Header, events: &[TraceEvent]) -> (Option<u64>, Option<u64>) {
    let fails = fail_kinds(h);
    let (mut d, mut s) = (0, 0);
    for e in own_events(h, events) {
        if let EventKind::Game(k) = &e.kind
            && fails.contains(k)
        {
            if k == "setback" { s += 1 } else { d += 1 }
        }
    }
    (
        (!fails.is_empty()).then_some(d),
        fails.contains("setback").then_some(s),
    )
}

/// True for a death event under the same rule as `deaths` (for timeline marks).
pub fn death_kind(fails: &BTreeSet<String>, e: &TraceEvent) -> Option<&'static str> {
    match &e.kind {
        EventKind::Game(k) if fails.contains(k) => {
            Some(if k == "setback" { "setback" } else { "death" })
        }
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CostSrc {
    /// Sum of `agent.jsonl` `model_request` `cost_usd`.
    Otel,
    /// `cycle/claude.json` `total_cost_usd`.
    #[serde(rename = "claude.json")]
    ClaudeJson,
    /// Neither: the cost is unknown, never 0.
    Missing,
}

/// A cost in whole units of 1e-8 USD (the unit costs are shown in), so sums are exact.
pub fn units(x: f64) -> i64 {
    (x * 1e8).round() as i64
}

/// Back from `units`: the 8 decimal place value a response shows.
pub fn usd(units: i64) -> f64 {
    units as f64 / 1e8
}

/// The cost rule of `cycle_status.py` `cost_of`: the agent.jsonl sum when it is non-zero, else claude.json,
/// else unknown. The value is rounded to 8 decimal places: the sum of each request's rounded cost.
pub fn cost(run: &RunRef, agent: &[AgentEvent]) -> Result<(Option<f64>, CostSrc), ApiError> {
    let costs = || {
        agent
            .iter()
            .filter(|a| a.kind == AgentKind::ModelRequest)
            .filter_map(|a| a.cost_usd)
    };
    if costs().sum::<f64>() != 0.0 {
        return Ok((Some(usd(costs().map(units).sum())), CostSrc::Otel));
    }
    let c = run
        .read("cycle/claude.json")?
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v.get("total_cost_usd").and_then(Value::as_f64));
    Ok(match c {
        Some(c) => (Some(usd(units(c))), CostSrc::ClaudeJson),
        None => (None, CostSrc::Missing),
    })
}

/// The distinct models of a run: `agent.jsonl` `model_request.model`, `cycle/claude.json` `modelUsage` keys,
/// `autoplay/config.json` `segments[].model`. Sorted.
pub fn models(run: &RunRef, agent: &[AgentEvent]) -> Result<Vec<String>, ApiError> {
    let mut m: BTreeSet<String> = agent
        .iter()
        .filter(|a| a.kind == AgentKind::ModelRequest)
        .filter_map(|a| a.model.clone())
        .collect();
    let json = |rel: &str| -> Result<Option<Value>, ApiError> {
        Ok(run.read(rel)?.and_then(|t| serde_json::from_str(&t).ok()))
    };
    if let Some(v) = json("cycle/claude.json")? {
        m.extend(
            v.get("modelUsage")
                .and_then(Value::as_object)
                .into_iter()
                .flat_map(|o| o.keys().cloned()),
        );
    }
    if let Some(v) = json("autoplay/config.json")? {
        m.extend(
            v["segments"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|s| s["model"].as_str().map(String::from)),
        );
    }
    Ok(m.into_iter().collect())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReplayStatus {
    Ok,
    Failed,
    NotChecked,
    /// The log's replayed ticks are not the run's end tick: the run grew (or shrank) after the replay.
    Stale,
}

/// The replay badge (hux §2.3a, renamed by the review): it proves the recording replays, never that a finding
/// recurs, so it never says "reproduced".
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Replay {
    pub status: ReplayStatus,
    pub ticks: Option<u64>,
    pub hashes_verified: Option<u64>,
    /// e.g. "replay-deterministic ✓ (152 hashes match)", "replay failed", "replay not checked", "replay log is stale (replayed N of M ticks)".
    pub badge: String,
    /// The last line of a failed `cycle/replay.log`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<Untrusted>,
}

/// From the last non-blank line of `cycle/replay.log`: `ok: replayed N ticks, verified M hashes …` is ok (stale
/// when N is not the run's `end_tick`); any other last line is failed; no file is not checked.
pub fn replay(run: &RunRef, end_tick: u64) -> Result<Replay, ApiError> {
    let Some(text) = run.read("cycle/replay.log")? else {
        return Ok(Replay {
            status: ReplayStatus::NotChecked,
            ticks: None,
            hashes_verified: None,
            badge: "replay not checked".into(),
            error: None,
        });
    };
    let last = text
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .trim();
    if let Some(rest) = last.strip_prefix("ok: replayed ") {
        let num = |s: &str| {
            s.split_whitespace()
                .next()
                .and_then(|n| n.parse::<u64>().ok())
        };
        let ticks = num(rest);
        let hashes = rest.split_once("verified ").and_then(|(_, h)| num(h));
        if let Some(n) = ticks.filter(|n| *n != end_tick) {
            return Ok(Replay {
                status: ReplayStatus::Stale,
                ticks,
                hashes_verified: hashes,
                badge: format!("replay log is stale (replayed {n} of {end_tick} ticks)"),
                error: None,
            });
        }
        let badge = match hashes {
            Some(0) => "replay-deterministic ✓ (0 hashes checked)".into(),
            Some(n) => format!("replay-deterministic ✓ ({n} hashes match)"),
            None => "replay-deterministic ✓".into(),
        };
        return Ok(Replay {
            status: ReplayStatus::Ok,
            ticks,
            hashes_verified: hashes,
            badge,
            error: None,
        });
    }
    Ok(Replay {
        status: ReplayStatus::Failed,
        ticks: None,
        hashes_verified: None,
        badge: "replay failed".into(),
        error: Some(Untrusted(super::envelope::strip_paths(last))),
    })
}

/// `checks.json`: the number of checks with `status == "fail"`; `None` when the run was never checked.
pub fn checks_failed(run: &RunRef) -> Result<Option<usize>, ApiError> {
    let Some(v) = run
        .read("checks.json")?
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
    else {
        return Ok(None);
    };
    Ok(Some(
        v["checks"]
            .as_array()
            .map(|c| c.iter().filter(|c| c["status"] == "fail").count())
            .unwrap_or(0),
    ))
}

/// A human run: `human.json` (the recorder's sidecar today), later `header.player` (core §1.10).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Human {
    /// The recorder's free label, e.g. "first try".
    pub player_tag: Option<Untrusted>,
    pub recorder: Option<String>,
}

pub fn human(run: &RunRef) -> Result<Option<Human>, ApiError> {
    for rel in ["human.json", "private/human.json"] {
        if let Some(v) = run
            .read(rel)?
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            && v["player"] == "human"
        {
            return Ok(Some(Human {
                player_tag: v["player_tag"].as_str().map(Untrusted::from),
                recorder: v["recorder"].as_str().map(String::from),
            }));
        }
    }
    Ok(None)
}

/// Live: a run file changed in the last 10 s (hux §2.1). ponytail: the daemon `ping` check of §3.1 is not
/// done; a daemon idle for over 10 s reads as not live. Add it when `serve` shows live runs.
pub fn live(run: &RunRef) -> bool {
    let now = std::time::SystemTime::now();
    ["trace.jsonl", "inputs.jsonl", "wall.jsonl", "agent.jsonl"]
        .iter()
        .any(|f| {
            run.file(f)
                .ok()
                .flatten()
                .and_then(|p| p.metadata().ok()?.modified().ok())
                .is_some_and(|m| {
                    now.duration_since(m)
                        .map(|d| d.as_secs() < 10)
                        .unwrap_or(true)
                })
        })
}

/// One feedback answer (hux §3.4a), from `feedback.jsonl` or `private/feedback.jsonl`. Two line shapes are
/// read: the spec's (`id, by, source, tick, set, q, raw, created, structured, corrected`) and the SDLPoP
/// recorder's (`tick, question, text, time`), which is what is on disk today.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Feedback {
    /// The full id `game/run/fb-<x>`: `x` is the `id` field for spec lines (`fb-` added unless it starts `fb-` or
    /// `f-`), and the first 8 hex of sha256 of `{tick}|{time}|{text}` for recorder lines, so it is stable.
    pub id: String,
    pub by: String,
    /// `pause|end|later|interview`; absent in recorder lines.
    pub source: Option<String>,
    pub tick: Option<u64>,
    /// The question-set version.
    pub set: Option<String>,
    /// A question id from the set.
    pub q: Option<String>,
    /// The question's text (recorder lines, interviews).
    pub question: Option<Untrusted>,
    /// The human's words, never changed.
    pub raw: Untrusted,
    pub created: Option<String>,
    /// Advisory LLM structuring (its JSON as text), with the structurer `model` as its author: it is model output, unlike `raw`.
    pub structured: Option<Authored>,
    pub corrected: Option<UntrustedJson>,
    /// `spec` or `recorder`.
    pub format: String,
}

/// The structurer's output, with its model as the author.
fn structuring(st: &Value) -> Authored {
    authored(
        st.get("model")
            .and_then(Value::as_str)
            .map_or(Author::Unknown, Author::Model),
        st.to_string(),
    )
}

/// Feedback lines in file order. Ids are the full `game/run/fb-<x>`: a recorder line's `x` is the first 8 hex of
/// sha256 of `{tick}|{time}|{text}` (content, so stable under appends); a spec line's is its `id` field. A spec
/// line whose `id` was already seen and that has no `raw` is a later correction or structuring of the first line:
/// its `corrected` and `structured` replace the first line's (the last one wins) and it is not counted.
pub fn feedback(run: &RunRef) -> Result<Vec<Feedback>, ApiError> {
    let mut out: Vec<Feedback> = vec![];
    for rel in ["feedback.jsonl", "private/feedback.jsonl"] {
        let Some(text) = run.read(rel)? else { continue };
        for (i, l) in numbered(&text) {
            let Ok(v) = serde_json::from_str::<Value>(l) else {
                continue;
            };
            let s = |k: &str| v.get(k).and_then(Value::as_str).map(String::from);
            let j = |k: &str| {
                v.get(k)
                    .filter(|x| !x.is_null())
                    .cloned()
                    .map(UntrustedJson)
            };
            let st = v.get("structured").filter(|x| !x.is_null());
            let spec_id = s("id").map(|id| {
                if id.starts_with("fb-") || id.starts_with("f-") {
                    id
                } else {
                    format!("fb-{id}")
                }
            });
            let full = |local: &str| format!("{}/{local}", run.id());
            if v.get("raw").is_none()
                && let Some(first) = spec_id
                    .as_ref()
                    .and_then(|id| out.iter_mut().find(|f| f.id == full(id)))
            {
                if let Some(c) = j("corrected") {
                    first.corrected = Some(c);
                }
                if let Some(st) = st {
                    first.structured = Some(structuring(st));
                }
                continue;
            }
            let spec = v.get("raw").is_some();
            let Some(raw) = s(if spec { "raw" } else { "text" }) else {
                continue;
            };
            let tick = v.get("tick").and_then(Value::as_u64);
            let created = s(if spec { "created" } else { "time" });
            let local = match spec_id {
                Some(id) if spec => id,
                _ if spec => format!(
                    "fb-{}{i}",
                    if rel.starts_with("private") { "p" } else { "" }
                ),
                _ => format!(
                    "fb-{}",
                    &crate::notebook::sha_hex(
                        format!(
                            "{}|{}|{raw}",
                            tick.map(|t| t.to_string()).unwrap_or_default(),
                            created.as_deref().unwrap_or("")
                        )
                        .as_bytes()
                    )[..8]
                ),
            };
            out.push(Feedback {
                id: full(&local),
                by: s("by").unwrap_or_else(|| "human".into()),
                source: s("source"),
                tick,
                set: s("set"),
                q: s("q"),
                question: s("question").map(Untrusted),
                raw: Untrusted(raw),
                created,
                structured: st.map(structuring),
                corrected: j("corrected"),
                format: if spec { "spec" } else { "recorder" }.into(),
            });
        }
    }
    Ok(out)
}
