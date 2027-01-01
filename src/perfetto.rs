//! Convert a run trace into Chrome trace-event JSON (load at ui.perfetto.dev).

use crate::agent::wall_ms;
use crate::protocol::{
    AgentEvent, AgentKind, CoreKind, EventKind, TraceEvent, TraceRecord, WallStamp,
};
use anyhow::{Result, bail};
use serde_json::{Value, json};

/// `trace[0]` must be the header; the rest are events in file order.
#[cfg(test)]
pub fn export(trace: &[TraceRecord]) -> Result<Value> {
    export_with(trace, &[], &[])
}

/// `export`, plus process 2 "agent (wall clock)" when wall stamps or agent events are given.
pub fn export_with(
    trace: &[TraceRecord],
    wall: &[WallStamp],
    agent: &[AgentEvent],
) -> Result<Value> {
    let Some(TraceRecord::Header(h)) = trace.first() else {
        bail!("trace must start with a header record")
    };
    if h.tick_rate == 0 {
        bail!("header tick_rate is 0");
    }
    let mut events: Vec<&TraceEvent> = Vec::new();
    for r in &trace[1..] {
        match r {
            TraceRecord::Event(e) => events.push(e),
            TraceRecord::Header(_) => bail!("unexpected second header record"),
        }
    }
    let ts = |tick: u64| tick as f64 * 1_000_000.0 / h.tick_rate as f64;
    let frames = |e: &TraceEvent| e.data.get("frames").and_then(Value::as_u64).unwrap_or(0);
    let is_act = |e: &TraceEvent| e.kind == EventKind::Core(CoreKind::Act);

    let end_tick = events
        .iter()
        .map(|e| e.tick + if is_act(e) { frames(e) } else { 0 })
        .max()
        .unwrap_or(0);

    let mut out = vec![
        json!({"ph":"M","pid":1,"name":"process_name","args":{"name":h.game}}),
        json!({"ph":"M","pid":1,"tid":1,"name":"thread_name","args":{"name":"spans"}}),
        json!({"ph":"M","pid":1,"tid":2,"name":"thread_name","args":{"name":"agent"}}),
        json!({"ph":"M","pid":1,"tid":3,"name":"thread_name","args":{"name":"events"}}),
    ];

    // Span slices: maximal runs of consecutive non-null-span events sharing a span.
    let mut runs: Vec<(&str, u64)> = Vec::new();
    for e in &events {
        if let Some(s) = e.span.as_deref()
            && runs.last().is_none_or(|(prev, _)| *prev != s)
        {
            runs.push((s, e.tick));
        }
    }
    for (i, (name, start)) in runs.iter().enumerate() {
        let end = runs.get(i + 1).map_or(end_tick, |(_, t)| *t);
        out.push(json!({"ph":"X","pid":1,"tid":1,"name":name,"ts":ts(*start),"dur":ts(end) - ts(*start)}));
    }

    for e in &events {
        if is_act(e) {
            let buttons: Vec<&str> = e
                .data
                .get("buttons")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            let name = if buttons.is_empty() {
                "wait".to_string()
            } else {
                buttons.join("+")
            };
            out.push(json!({"ph":"X","pid":1,"tid":2,"name":name,"ts":ts(e.tick),
                "dur":ts(e.tick + frames(e)) - ts(e.tick),"args":e.data}));
        } else {
            let kind = match &e.kind {
                EventKind::Core(k) => k.name(),
                EventKind::Game(s) => s,
            };
            out.push(
                json!({"ph":"i","s":"t","pid":1,"tid":3,"name":kind,"ts":ts(e.tick),
                "args":{"data":e.data,"span":e.span}}),
            );
        }
    }

    if !wall.is_empty() || !agent.is_empty() {
        agent_tracks(&mut out, wall, agent)?;
    }
    Ok(json!({"traceEvents": out, "displayTimeUnit": "ms"}))
}

/// Wall-clock tracks; ts in microseconds from the earliest wall record.
fn agent_tracks(out: &mut Vec<Value>, wall: &[WallStamp], agent: &[AgentEvent]) -> Result<()> {
    let mut starts = vec![];
    for w in wall {
        starts.push(wall_ms(&w.wall_start)?);
    }
    for a in agent {
        starts.push(wall_ms(&a.t_wall)? - a.duration_ms.unwrap_or(0) as i64);
    }
    let t0 = starts.into_iter().min().unwrap_or(0);
    let us = |ms: i64| (ms - t0) as f64 * 1000.0;
    out.push(json!({"ph":"M","pid":2,"name":"process_name","args":{"name":"agent (wall clock)"}}));
    for (tid, name) in [
        (1, "prompts"),
        (2, "model requests"),
        (3, "tool calls"),
        (4, "acts"),
    ] {
        out.push(json!({"ph":"M","pid":2,"tid":tid,"name":"thread_name","args":{"name":name}}));
    }
    for a in agent {
        let end = wall_ms(&a.t_wall)?;
        let dur = a.duration_ms.unwrap_or(0) as i64;
        let args = serde_json::to_value(a)?;
        match a.kind {
            AgentKind::Prompt => out.push(
                json!({"ph":"i","s":"t","pid":2,"tid":1,"name":"prompt","ts":us(end),"args":args}),
            ),
            AgentKind::Reply => out.push(
                json!({"ph":"i","s":"t","pid":2,"tid":1,"name":"reply","ts":us(end),"args":args}),
            ),
            AgentKind::ModelRequest | AgentKind::ModelError => {
                let name = a.model.clone().unwrap_or_else(|| "model".into());
                out.push(json!({"ph":"X","pid":2,"tid":2,"name":name,"ts":us(end - dur),"dur":dur as f64 * 1000.0,"args":args}));
            }
            AgentKind::ToolCall => {
                let name = a.tool_name.clone().unwrap_or_else(|| "tool".into());
                out.push(json!({"ph":"X","pid":2,"tid":3,"name":name,"ts":us(end - dur),"dur":dur as f64 * 1000.0,"args":args}));
            }
            AgentKind::ToolDecision => {}
        }
    }
    for w in wall {
        let (s, e) = (wall_ms(&w.wall_start)?, wall_ms(&w.wall_end)?);
        out.push(json!({"ph":"X","pid":2,"tid":4,"name":format!("act @{}", w.tick),"ts":us(s),"dur":(e - s) as f64 * 1000.0,"args":w}));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(v: Value) -> TraceRecord {
        serde_json::from_value(v).unwrap()
    }

    fn ev(tick: u64, kind: &str, span: Option<&str>, data: Value) -> TraceRecord {
        rec(json!({"type":"event","tick":tick,"t_ms":tick,"kind":kind,"span":span,"data":data}))
    }

    #[test]
    fn slices_and_instants() {
        let trace = vec![
            rec(
                json!({"type":"header","protocol":"gruesight/1","game":"g","game_version":"1","git":null,"seed":1,
                "start":"s","settings":{},"tick_rate":1000,"screen":{"w":1,"h":1},"mode":"blind",
                "hash_interval":60,"created":"2026-01-01T00:00:00Z"}),
            ),
            ev(0, "act", None, json!({"buttons":["right"],"frames":10})),
            ev(2, "coin", Some("a"), json!({})),
            ev(5, "coin", Some("a"), json!({})),
            ev(10, "act", None, json!({"buttons":[],"frames":10})),
            ev(12, "coin", Some("b"), json!({})),
            ev(20, "run_end", None, json!({"reason":"quit"})),
        ];
        let v = export(&trace).unwrap();
        let all = v["traceEvents"].as_array().unwrap();
        let on = |tid: u64, ph: &str| -> Vec<&Value> {
            all.iter()
                .filter(|e| e["tid"] == tid && e["ph"] == ph)
                .collect()
        };
        let slices = |tid| -> Vec<(String, f64, f64)> {
            on(tid, "X")
                .iter()
                .map(|e| {
                    (
                        e["name"].as_str().unwrap().to_string(),
                        e["ts"].as_f64().unwrap(),
                        e["dur"].as_f64().unwrap(),
                    )
                })
                .collect()
        };
        // tick_rate 1000 => 1 tick = 1000 us; "a" runs 2..12, "b" runs 12..20 (run end = 20)
        assert_eq!(
            slices(1),
            vec![("a".into(), 2000.0, 10000.0), ("b".into(), 12000.0, 8000.0)]
        );
        assert_eq!(
            slices(2),
            vec![
                ("right".into(), 0.0, 10000.0),
                ("wait".into(), 10000.0, 10000.0)
            ]
        );
        assert_eq!(on(3, "i").len(), 4); // 3 coins + run_end
    }
}
