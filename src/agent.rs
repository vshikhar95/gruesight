//! Agent telemetry next to the game trace: `agent-ingest` (OTLP JSON logs -> agent.jsonl, metadata only)
//! and the `agent-timeline` projection. Allowlist only: prompt text, reply text (unless opted in),
//! thinking, request/response bodies and tool output are never read into a gruesight file.

use crate::protocol::*;
use crate::run::{WALL, read_jsonl};
use anyhow::{Context, Result, bail};
use opentelemetry_proto::tonic::collector::logs::v1::ExportLogsServiceRequest;
use opentelemetry_proto::tonic::common::v1::{KeyValue, any_value::Value as V};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;
use std::path::Path;
use std::time::UNIX_EPOCH;

pub const AGENT: &str = "agent.jsonl";
const TOOL_WINDOW_SLACK_MS: i64 = 250;

pub fn wall_ms(s: &str) -> Result<i64> {
    let t = humantime::parse_rfc3339(s).with_context(|| format!("bad timestamp {s:?}"))?;
    Ok(t.duration_since(UNIX_EPOCH)?.as_millis() as i64)
}

fn fmt_ms(ms: i64) -> String {
    humantime::format_rfc3339_millis(
        UNIX_EPOCH + std::time::Duration::from_millis(ms.max(0) as u64),
    )
    .to_string()
}

fn trunc(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        s.chars().take(n).collect::<String>() + "…"
    }
}

fn short(cmd: &str) -> String {
    cmd.split(' ')
        .map(|w| {
            if w.starts_with('/') {
                w.rsplit('/').find(|p| !p.is_empty()).unwrap_or(w)
            } else {
                w
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn load(run: &Path) -> Result<(Vec<WallStamp>, Vec<AgentEvent>)> {
    fn opt<T: serde::de::DeserializeOwned>(run: &Path, name: &str) -> Result<Vec<T>> {
        if run.join(name).is_file() {
            read_jsonl(&run.join(name))
        } else {
            Ok(vec![])
        }
    }
    Ok((opt(run, WALL)?, opt(run, AGENT)?))
}

#[derive(Clone)]
pub(crate) enum Val {
    S(String),
    I(i64),
    D(f64),
    B(bool),
}

#[derive(Clone, Default)]
pub(crate) struct Attrs(HashMap<String, Val>);

impl Attrs {
    fn extend(&mut self, kvs: &[KeyValue]) {
        for kv in kvs {
            let v = match kv.value.as_ref().and_then(|v| v.value.as_ref()) {
                Some(V::StringValue(s)) => Val::S(s.clone()),
                Some(V::IntValue(i)) => Val::I(*i),
                Some(V::DoubleValue(d)) => Val::D(*d),
                Some(V::BoolValue(b)) => Val::B(*b),
                _ => continue,
            };
            self.0.insert(kv.key.clone(), v);
        }
    }
    pub(crate) fn s(&self, k: &str) -> Option<String> {
        Some(match self.0.get(k)? {
            Val::S(s) => s.clone(),
            Val::I(i) => i.to_string(),
            Val::D(d) => d.to_string(),
            Val::B(b) => b.to_string(),
        })
    }
    pub(crate) fn f(&self, k: &str) -> Option<f64> {
        match self.0.get(k)? {
            Val::S(s) => s.trim().parse().ok(),
            Val::I(i) => Some(*i as f64),
            Val::D(d) => Some(*d),
            Val::B(_) => None,
        }
    }
    pub(crate) fn u(&self, k: &str) -> Option<u64> {
        self.f(k).filter(|f| *f >= 0.0).map(|f| f.round() as u64)
    }
    pub(crate) fn b(&self, k: &str) -> Option<bool> {
        match self.0.get(k)? {
            Val::B(b) => Some(*b),
            Val::S(s) => s.trim().parse().ok(),
            _ => None,
        }
    }
}

fn bash_command(params: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(params).ok()?;
    let get = |k: &str| v.get(k).and_then(|x| x.as_str());
    let full = get("full_command")
        .or(get("command"))
        .or(get("bash_command"))?;
    let base = |w: &str| w.rsplit('/').next().unwrap_or(w).to_string();
    let assign = |w: &&str| {
        w.split_once('=').is_some_and(|(k, _)| {
            !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        })
    };
    // Simple commands split at shell separators; leading `VAR=value` words and `env` are skipped.
    // Naive split (ignores quoting); errs toward dropping words rather than keeping them.
    let cmds: Vec<Vec<&str>> = full
        .split([';', '&', '|', '\n'])
        .map(|seg| {
            seg.split_whitespace()
                .skip_while(|w| assign(w) || base(w) == "env")
                .collect::<Vec<_>>()
        })
        .filter(|w| !w.is_empty())
        .collect();
    let kept: Vec<String> = cmds
        .iter()
        .filter(|w| matches!(base(w[0]).as_str(), "gruesight" | "playtrace"))
        .map(|w| w.join(" "))
        .collect();
    if !kept.is_empty() {
        return Some(trunc(&kept.join(" ; "), 500));
    }
    let prog = base(cmds.first()?[0]);
    let safe = !prog.is_empty()
        && prog
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._+-".contains(c));
    Some(if safe { prog } else { "<redacted>".into() })
}

/// One Collector line. Claude Code sends empty arrays as `{"arrayValue":{}}` (no `values`),
/// which opentelemetry-proto's serde rejects, so empty array/kvlist values get `values: []` first.
fn parse_batch(line: &str) -> Option<ExportLogsServiceRequest> {
    fn fix(v: &mut serde_json::Value) {
        match v {
            serde_json::Value::Object(m) => {
                for k in ["arrayValue", "kvlistValue"] {
                    if let Some(serde_json::Value::Object(inner)) = m.get_mut(k)
                        && !inner.contains_key("values")
                    {
                        inner.insert("values".into(), serde_json::Value::Array(vec![]));
                    }
                }
                m.values_mut().for_each(fix);
            }
            serde_json::Value::Array(a) => a.iter_mut().for_each(fix),
            _ => {}
        }
    }
    let mut v: serde_json::Value = serde_json::from_str(line).ok()?;
    fix(&mut v);
    serde_json::from_value(v).ok()
}

fn convert(a: &Attrs, name: &str, t_ms: i64, keep_replies: bool) -> Option<AgentEvent> {
    let kind = match name {
        "user_prompt" => AgentKind::Prompt,
        "assistant_response" => AgentKind::Reply,
        "api_request" => AgentKind::ModelRequest,
        "api_error" => AgentKind::ModelError,
        "tool_result" => AgentKind::ToolCall,
        "tool_decision" => AgentKind::ToolDecision,
        _ => return None,
    };
    let mut e = AgentEvent {
        source: "agent".into(),
        agent: "claude-code".into(),
        session: a.s("session.id")?,
        seq: a.u("event.sequence").unwrap_or(0),
        t_wall: fmt_ms(t_ms),
        kind,
        prompt_id: a.s("prompt.id"),
        request_id: None,
        model: None,
        input_tokens: None,
        output_tokens: None,
        cache_read_tokens: None,
        cache_creation_tokens: None,
        cost_usd: None,
        duration_ms: None,
        tool_name: None,
        tool_use_id: None,
        success: None,
        command: None,
        decision: None,
        decision_source: None,
        prompt_length: None,
        response_length: None,
        response: None,
        status_code: None,
        acts: vec![],
    };
    match kind {
        AgentKind::Prompt => e.prompt_length = a.u("prompt_length"),
        AgentKind::Reply => {
            e.model = a.s("model");
            e.request_id = a.s("request_id");
            let text = a.s("response").or_else(|| a.s("response_text"));
            e.response_length = a
                .u("response_length")
                .or_else(|| text.as_ref().map(|t| t.chars().count() as u64));
            if keep_replies {
                e.response = text.map(|t| trunc(&t, 2000));
            }
        }
        AgentKind::ModelRequest | AgentKind::ModelError => {
            e.model = a.s("model");
            e.request_id = a.s("request_id");
            e.duration_ms = a.u("duration_ms");
            if kind == AgentKind::ModelRequest {
                e.cost_usd = a.f("cost_usd");
                e.input_tokens = a.u("input_tokens");
                e.output_tokens = a.u("output_tokens");
                e.cache_read_tokens = a.u("cache_read_tokens");
                e.cache_creation_tokens = a.u("cache_creation_tokens");
            } else {
                e.status_code = a.u("status_code");
            }
        }
        AgentKind::ToolCall => {
            e.tool_name = a.s("tool_name");
            e.tool_use_id = a.s("tool_use_id");
            e.request_id = a.s("request_id");
            e.success = a.b("success");
            e.duration_ms = a.u("duration_ms");
            e.decision = a.s("decision_type");
            if e.tool_name.as_deref() == Some("Bash") {
                e.command = a.s("tool_parameters").and_then(|p| bash_command(&p));
            }
        }
        AgentKind::ToolDecision => {
            e.tool_name = a.s("tool_name");
            e.tool_use_id = a.s("tool_use_id");
            e.decision = a.s("decision");
            e.decision_source = a.s("source");
        }
    }
    Some(e)
}

fn record_time_ms(a: &Attrs, nano: u64, observed: u64) -> Option<i64> {
    if let Some(ms) = a.s("event.timestamp").and_then(|t| wall_ms(&t).ok()) {
        return Some(ms);
    }
    let n = if nano != 0 { nano } else { observed };
    (n != 0).then_some((n / 1_000_000) as i64)
}

/// Each distinct `agent_session` that executed acts, in first-act order, with its transcript path (a pointer, never opened).
pub fn players(wall: &[WallStamp]) -> Vec<(String, Option<String>)> {
    let mut seen = BTreeSet::new();
    wall.iter()
        .filter_map(|w| w.agent_session.clone())
        .filter(|s| seen.insert(s.clone()))
        .map(|s| {
            let t = crate::run::transcript_path(&s);
            (s, t)
        })
        .collect()
}

fn player_lines(wall: &[WallStamp]) -> String {
    players(wall)
        .iter()
        .map(|(s, t)| {
            format!(
                "player {s} {}",
                t.as_deref().unwrap_or("(no transcript file found)")
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

// ---------------------------------------------------------------- ingest

/// Every named log event of a Collector file, in file order: the event's name without its `claude_code.` prefix, its time and its attributes (the
/// resource's included). A line that is not an OTLP batch is an error; NUL padding and blank lines are not lines.
pub(crate) fn otel_events(file: &Path) -> Result<Vec<(String, i64, Attrs)>> {
    let text =
        std::fs::read_to_string(file).with_context(|| format!("reading {}", file.display()))?;
    let mut out = vec![];
    for (i, line) in text
        .lines()
        .map(|l| l.trim_matches(|c: char| c == '\0' || c.is_whitespace()))
        .enumerate()
        .filter(|(_, l)| !l.is_empty())
    {
        let req = parse_batch(line).with_context(|| {
            format!(
                "{}, line {}: not a batch of OTLP logs",
                file.display(),
                i + 1
            )
        })?;
        for rl in &req.resource_logs {
            let mut res = Attrs::default();
            if let Some(r) = &rl.resource {
                res.extend(&r.attributes);
            }
            for rec in rl.scope_logs.iter().flat_map(|s| &s.log_records) {
                let mut a = res.clone();
                a.extend(&rec.attributes);
                let name =
                    a.s("event.name")
                        .or_else(|| match rec.body.as_ref()?.value.as_ref()? {
                            V::StringValue(s) => Some(s.clone()),
                            _ => None,
                        });
                if let (Some(n), Some(t)) = (
                    name,
                    record_time_ms(&a, rec.time_unix_nano, rec.observed_time_unix_nano),
                ) {
                    out.push((
                        n.strip_prefix("claude_code.").unwrap_or(&n).to_owned(),
                        t,
                        a,
                    ));
                }
            }
        }
    }
    Ok(out)
}

pub fn ingest(
    run: &Path,
    files: &[std::path::PathBuf],
    sessions: &[String],
    keep_replies: bool,
) -> Result<()> {
    let mut want: BTreeSet<String> = sessions.iter().cloned().collect();
    if let Some(TraceRecord::Header(h)) = read_jsonl::<TraceRecord>(&run.join("trace.jsonl"))?
        .into_iter()
        .next()
    {
        want.extend(h.agent.map(|a| a.session_id));
    }
    let (wall, _) = load(run)?;
    want.extend(wall.iter().filter_map(|w| w.agent_session.clone()));
    if want.is_empty() {
        bail!(
            "no agent session known for this run (header.agent and wall.jsonl have none): pass --session <id>"
        );
    }

    let (mut read, mut other, mut skipped, mut bad) = (0usize, 0usize, 0usize, 0usize);
    let mut events: Vec<AgentEvent> = vec![];
    for f in files {
        let text =
            std::fs::read_to_string(f).with_context(|| format!("reading {}", f.display()))?;
        // A truncated-while-running file gets NUL padding: ignore NULs and blank lines, count the rest that fail.
        for line in text
            .lines()
            .map(|l| l.trim_matches(|c: char| c == '\0' || c.is_whitespace()))
            .filter(|l| !l.is_empty())
        {
            let Some(req) = parse_batch(line) else {
                bad += 1;
                continue;
            };
            for rl in &req.resource_logs {
                let mut res = Attrs::default();
                if let Some(r) = &rl.resource {
                    res.extend(&r.attributes);
                }
                for rec in rl.scope_logs.iter().flat_map(|s| &s.log_records) {
                    read += 1;
                    let mut a = res.clone();
                    a.extend(&rec.attributes);
                    if !a.s("session.id").is_some_and(|s| want.contains(&s)) {
                        other += 1;
                        continue;
                    }
                    let name =
                        a.s("event.name")
                            .or_else(|| match rec.body.as_ref()?.value.as_ref()? {
                                V::StringValue(s) => Some(s.clone()),
                                _ => None,
                            });
                    let name = name.unwrap_or_default();
                    let name = name.strip_prefix("claude_code.").unwrap_or(&name);
                    let Some(t) =
                        record_time_ms(&a, rec.time_unix_nano, rec.observed_time_unix_nano)
                    else {
                        skipped += 1;
                        continue;
                    };
                    match convert(&a, name, t, keep_replies) {
                        Some(e) => events.push(e),
                        None => skipped += 1,
                    }
                }
            }
        }
    }

    events.sort_by(|a, b| (&a.t_wall, a.seq).cmp(&(&b.t_wall, b.seq)));
    // tool_call.decision from its tool_decision, joined by tool_use_id.
    let decisions: HashMap<String, (Option<String>, Option<String>)> = events
        .iter()
        .filter(|e| e.kind == AgentKind::ToolDecision)
        .filter_map(|e| {
            Some((
                e.tool_use_id.clone()?,
                (e.decision.clone(), e.decision_source.clone()),
            ))
        })
        .collect();
    for e in events.iter_mut().filter(|e| e.kind == AgentKind::ToolCall) {
        if let Some((d, s)) = e.tool_use_id.as_ref().and_then(|id| decisions.get(id)) {
            e.decision = d.clone().or(e.decision.take());
            e.decision_source = s.clone();
        }
    }
    let (matched, unmatched) = join_acts(&wall, &mut events)?;
    let pl = player_lines(&wall);
    if !pl.is_empty() {
        eprintln!("{pl}");
    }

    let mut out = String::new();
    for e in &events {
        out += &serde_json::to_string(e)?;
        out.push('\n');
    }
    let path = run.join(AGENT);
    std::fs::write(&path, out).with_context(|| format!("writing {}", path.display()))?;

    let mut kinds: BTreeMap<String, usize> = BTreeMap::new();
    for e in &events {
        *kinds
            .entry(
                serde_json::to_value(e.kind)?
                    .as_str()
                    .unwrap_or("?")
                    .to_string(),
            )
            .or_default() += 1;
    }
    let kept: Vec<String> = kinds.iter().map(|(k, n)| format!("{k} {n}")).collect();
    eprintln!(
        "agent-ingest: read {read} records; kept {} ({}); dropped {} (other session {other}, event not allowlisted {skipped}); acts matched {matched}, unmatched {unmatched}",
        events.len(),
        kept.join(", "),
        other + skipped
    );
    if bad > 0 {
        eprintln!("warning: {bad} unparseable line(s) skipped");
    }
    eprintln!("wrote {}", path.display());
    Ok(())
}

fn is_cli_command(cmd: &str) -> bool {
    cmd.split([';', '&', '|', '\n']).any(|seg| {
        seg.split_whitespace()
            .find(|w| {
                let base = w.rsplit('/').next().unwrap_or(w);
                let assign = w.split_once('=').is_some_and(|(k, _)| {
                    !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                });
                !assign && base != "env"
            })
            .is_some_and(|w| matches!(w.rsplit('/').next().unwrap_or(w), "gruesight" | "playtrace"))
    })
}

/// Store on each tool_call the ticks of the acts inside its window; returns (matched, unmatched) act counts.
fn join_acts(wall: &[WallStamp], events: &mut [AgentEvent]) -> Result<(usize, usize)> {
    // Verified on a real capture: event.timestamp marks the END of the tool call: window [t - duration_ms, t].
    let mut windows: Vec<(usize, i64, i64)> = vec![];
    for (i, e) in events
        .iter()
        .enumerate()
        .filter(|(_, e)| e.kind == AgentKind::ToolCall)
    {
        let t = wall_ms(&e.t_wall)?;
        windows.push((
            i,
            t - e.duration_ms.unwrap_or(0) as i64 - TOOL_WINDOW_SLACK_MS,
            t + TOOL_WINDOW_SLACK_MS,
        ));
    }
    let (mut matched, mut unmatched) = (0, 0);
    for w in wall {
        let (s, e) = (wall_ms(&w.wall_start)?, wall_ms(&w.wall_end)?);
        let sess = w.agent_session.clone().unwrap_or_default();
        let best = windows
            .iter()
            .filter(|(i, lo, hi)| events[*i].session == sess && *lo <= s && e <= *hi)
            .min_by_key(|(i, lo, hi)| {
                (
                    !events[*i].command.as_deref().is_some_and(is_cli_command),
                    hi - lo,
                )
            })
            .map(|w| w.0);
        match best {
            Some(i) => {
                events[i].acts.push(w.tick);
                matched += 1;
            }
            None => unmatched += 1,
        }
    }
    Ok((matched, unmatched))
}

// ---------------------------------------------------------------- agent-timeline

pub fn timeline(dir: &Path) -> Result<String> {
    let trace: Vec<TraceRecord> = read_jsonl(&dir.join("trace.jsonl"))?;
    let Some(TraceRecord::Header(h)) = trace.first() else {
        bail!("{}: no trace header", dir.display())
    };
    let (wall, agent) = load(dir)?;
    if wall.is_empty() && agent.is_empty() {
        bail!(
            "{}: no {WALL} (no acts recorded with wall stamps) and no {AGENT}",
            dir.display()
        );
    }
    let rate = f64::from(h.tick_rate);
    let events: Vec<&TraceEvent> = trace
        .iter()
        .filter_map(|r| {
            if let TraceRecord::Event(e) = r {
                Some(e)
            } else {
                None
            }
        })
        .collect();
    let acts_by_tick: BTreeMap<u64, &WallStamp> = wall.iter().map(|w| (w.tick, w)).collect();
    let matched: BTreeSet<u64> = agent.iter().flat_map(|e| e.acts.iter().copied()).collect();

    // One line per act: game ticks, buttons, command, game event kinds.
    let act_line = |w: &WallStamp| -> String {
        let end = w.tick + u64::from(w.frames);
        let buttons: Vec<&str> = events
            .iter()
            .find(|e| e.tick == w.tick && e.kind == EventKind::Core(CoreKind::Act))
            .and_then(|e| e.data["buttons"].as_array())
            .into_iter()
            .flatten()
            .filter_map(|b| b.as_str())
            .collect();
        let mut kinds: Vec<(String, usize)> = vec![];
        for e in events.iter().filter(|e| e.tick > w.tick && e.tick <= end) {
            if let EventKind::Game(k) = &e.kind {
                match kinds.iter_mut().find(|(n, _)| n == k) {
                    Some((_, c)) => *c += 1,
                    None => kinds.push((k.clone(), 1)),
                }
            }
        }
        let ev: Vec<String> = kinds
            .iter()
            .map(|(k, c)| {
                if *c > 1 {
                    format!("{k}×{c}")
                } else {
                    k.clone()
                }
            })
            .collect();
        let mut s = format!(
            "ticks {}→{} (+{} frames, t={:.2} s→{:.2} s) `{}`",
            w.tick,
            end,
            w.frames,
            w.tick as f64 / rate,
            end as f64 / rate,
            if buttons.is_empty() {
                "wait".to_string()
            } else {
                buttons.join("+")
            }
        );
        if let Some(c) = &w.command {
            let _ = write!(s, " `{}`", trunc(&short(c), 120));
        }
        if !ev.is_empty() {
            let _ = write!(s, ": {}", ev.join(", "));
        }
        s
    };

    // Stats.
    let mut t0 = i64::MAX;
    for w in &wall {
        t0 = t0.min(wall_ms(&w.wall_start)?);
    }
    for e in &agent {
        t0 = t0.min(wall_ms(&e.t_wall)? - e.duration_ms.unwrap_or(0) as i64);
    }
    let of = |kind: AgentKind| agent.iter().filter(move |e| e.kind == kind);
    let n_acts = wall.len();
    let n_matched = wall.iter().filter(|w| matched.contains(&w.tick)).count();
    let game_s: f64 = wall.iter().map(|w| f64::from(w.frames)).sum::<f64>() / rate;
    let mut doc = format!("# Agent timeline: {}\n\n## Stats\n\n", h.game);
    if let (Some(first), Some(last)) = (wall.first(), wall.last()) {
        let span = (wall_ms(&last.wall_end)? - wall_ms(&first.wall_start)?) as f64 / 1000.0;
        let ratio = if game_s > 0.0 {
            format!("{:.1} wall s per game s", span / game_s)
        } else {
            "n/a".into()
        };
        let _ = writeln!(
            doc,
            "- wall span {span:.1} s over {game_s:.2} game s advanced: {ratio}"
        );
    }
    if agent.is_empty() {
        let _ = writeln!(
            doc,
            "- acts: {n_acts}\n- no {AGENT}: run `gruesight agent-ingest <run> --otel <file>` to add the agent's prompts, model requests and tool calls"
        );
    } else {
        let reqs: Vec<&AgentEvent> = of(AgentKind::ModelRequest).collect();
        let (tin, tout): (u64, u64) = reqs.iter().fold((0, 0), |a, e| {
            (
                a.0 + e.input_tokens.unwrap_or(0),
                a.1 + e.output_tokens.unwrap_or(0),
            )
        });
        let cost: f64 = reqs.iter().filter_map(|e| e.cost_usd).sum();
        let lat: Vec<u64> = reqs.iter().filter_map(|e| e.duration_ms).collect();
        let _ = writeln!(
            doc,
            "- acts: {n_acts} ({n_matched} matched to a tool call, {} unmatched)",
            n_acts - n_matched
        );
        let _ = writeln!(
            doc,
            "- tool calls: {}; model requests: {}; prompts: {}",
            of(AgentKind::ToolCall).count(),
            reqs.len(),
            of(AgentKind::Prompt).count()
        );
        let _ = writeln!(
            doc,
            "- tokens: {tin} in, {tout} out ({:.0} per act)",
            (tin + tout) as f64 / n_acts.max(1) as f64
        );
        let _ = writeln!(doc, "- cost: ${cost:.4} total");
        if !lat.is_empty() {
            let _ = writeln!(
                doc,
                "- mean model latency: {:.0} ms",
                lat.iter().sum::<u64>() as f64 / lat.len() as f64
            );
        }
    }
    for (s, t) in players(&wall) {
        let _ = writeln!(
            doc,
            "- player: {s} (transcript: {})",
            t.as_deref().unwrap_or("not found")
        );
    }
    if let Some(a) = &h.agent {
        let _ = writeln!(
            doc,
            "- creator: {} (transcript: {})",
            a.session_id,
            a.transcript.as_deref().unwrap_or("not found")
        );
    }
    let _ = writeln!(
        doc,
        "\n## Sequence\n\n_Times are seconds from the first record._\n"
    );

    // Items by wall time. Tool calls carry their matched acts; unmatched acts stand alone.
    struct Item<'a> {
        ms: i64,
        seq: u64,
        prompt: Option<&'a str>,
        lines: Vec<String>,
    }
    let at = |ms: i64| format!("+{:.3}s", (ms - t0) as f64 / 1000.0);
    let mut items: Vec<Item> = vec![];
    let mut n_prompt = 0;
    for e in &agent {
        let ms = wall_ms(&e.t_wall)?;
        let line = match e.kind {
            AgentKind::Prompt => {
                n_prompt += 1;
                format!(
                    "prompt #{n_prompt} ({} chars)",
                    e.prompt_length.unwrap_or(0)
                )
            }
            AgentKind::Reply => match &e.response {
                Some(t) => format!("reply: {}", trunc(&t.replace('\n', " "), 500)),
                None => format!("reply ({} chars)", e.response_length.unwrap_or(0)),
            },
            AgentKind::ModelRequest => format!(
                "model request {} ({} in / {} out tokens, ${:.4}, {} ms)",
                e.model.as_deref().unwrap_or("?"),
                e.input_tokens.unwrap_or(0),
                e.output_tokens.unwrap_or(0),
                e.cost_usd.unwrap_or(0.0),
                e.duration_ms.unwrap_or(0)
            ),
            AgentKind::ModelError => format!(
                "model error {} (status {})",
                e.model.as_deref().unwrap_or("?"),
                e.status_code.unwrap_or(0)
            ),
            AgentKind::ToolCall => {
                let mut s = format!(
                    "tool call {} ({} ms)",
                    e.tool_name.as_deref().unwrap_or("?"),
                    e.duration_ms.unwrap_or(0)
                );
                if let Some(c) = &e.command {
                    let _ = write!(s, " `{}`", trunc(&short(&c.replace('\n', " ")), 120));
                }
                s
            }
            AgentKind::ToolDecision => continue,
        };
        let mut lines = vec![format!("- `{}` {line}", at(ms))];
        for tick in &e.acts {
            if let Some(w) = acts_by_tick.get(tick) {
                lines.push(format!(
                    "    - `{}` {}",
                    at(wall_ms(&w.wall_start)?),
                    act_line(w)
                ));
            }
        }
        items.push(Item {
            ms,
            seq: e.seq,
            prompt: e.prompt_id.as_deref(),
            lines,
        });
    }
    for w in wall.iter().filter(|w| !matched.contains(&w.tick)) {
        let ms = wall_ms(&w.wall_start)?;
        items.push(Item {
            ms,
            seq: u64::MAX,
            prompt: None,
            lines: vec![format!(
                "- `{}` act: {} (no tool call matched)",
                at(ms),
                act_line(w)
            )],
        });
    }
    items.sort_by_key(|i| (i.ms, i.seq));
    let (mut turn, mut cur) = (0, None);
    for it in &items {
        if it.prompt.is_some() && it.prompt != cur {
            cur = it.prompt;
            turn += 1;
            let _ = writeln!(doc, "\n### Turn {turn}\n");
        }
        for l in &it.lines {
            let _ = writeln!(doc, "{l}");
        }
    }
    Ok(doc)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_keeps_last_component_of_absolute_paths() {
        assert_eq!(
            short(
                "/Users/x/dev/gruesight/target/release/gruesight act /Users/x/dev/mygame/runs/20260101T000000Z-s0/ hold right 30"
            ),
            "gruesight act 20260101T000000Z-s0 hold right 30"
        );
        assert_eq!(short("ls rel/path /"), "ls rel/path /");
    }

    fn attrs_of(json: &str) -> Attrs {
        let s = format!(
            r#"{{"resourceLogs":[{{"resource":{{"attributes":[]}},"scopeLogs":[{{"scope":{{}},"logRecords":[{{"timeUnixNano":"1700000000000000000","body":{{"stringValue":"claude_code.api_request"}},"attributes":{json}}}]}}]}}]}}"#
        );
        let req: ExportLogsServiceRequest = serde_json::from_str(&s).unwrap();
        let mut a = Attrs::default();
        a.extend(&req.resource_logs[0].scope_logs[0].log_records[0].attributes);
        a
    }

    #[test]
    fn otlp_quirks_int_as_string_and_mixed_types() {
        let a = attrs_of(
            r#"[{"key":"session.id","value":{"stringValue":"s1"}},{"key":"input_tokens","value":{"intValue":"1200"}},
            {"key":"output_tokens","value":{"stringValue":"34"}},{"key":"cost_usd","value":{"doubleValue":0.0123}},
            {"key":"duration_ms","value":{"stringValue":"850"}},{"key":"success","value":{"stringValue":"true"}},
            {"key":"prompt","value":{"stringValue":"SECRET"}},{"key":"user.email","value":{"stringValue":"fake_email_value"}}]"#,
        );
        let e = convert(&a, "api_request", 1_700_000_000_000, false).unwrap();
        assert_eq!(
            (e.input_tokens, e.output_tokens, e.duration_ms),
            (Some(1200), Some(34), Some(850))
        );
        assert_eq!(e.cost_usd, Some(0.0123));
        let json = serde_json::to_string(&e).unwrap();
        assert!(
            !json.contains("SECRET") && !json.contains("fake_email"),
            "{json}"
        );
        assert_eq!(e.t_wall, "2023-11-14T22:13:20.000Z");
    }

    #[test]
    fn bash_command_keeps_only_gruesight_commands() {
        let j = |c: &str| {
            format!(r#"{{"full_command":"{c}","bash_command":"x","description":"SECRETDESC"}}"#)
        };
        assert_eq!(
            bash_command(&j("./target/debug/gruesight act r hold right 1")).as_deref(),
            Some("./target/debug/gruesight act r hold right 1")
        );
        assert_eq!(
            bash_command(&j("curl -H Authorization:abc123 u")).as_deref(),
            Some("curl")
        );
        assert_eq!(
            bash_command(r#"{"command":"/usr/bin/env KEY=abc123 ls"}"#).as_deref(),
            Some("ls")
        );
        assert_eq!(
            bash_command(r#"{"command":"KEY=abc123 ls -la"}"#).as_deref(),
            Some("ls")
        );
        assert_eq!(
            bash_command(&j(
                "export T=abc123; cd /x && T=abc123 gruesight act r hold right 1 | cat"
            ))
            .as_deref(),
            Some("gruesight act r hold right 1")
        );
        assert_eq!(
            bash_command(r#"{"command":"$(echo abc123)"}"#).as_deref(),
            Some("<redacted>")
        );
        assert_eq!(
            bash_command(&j(&format!("gruesight {}", "x".repeat(600))))
                .unwrap()
                .chars()
                .count(),
            501
        );
        assert_eq!(bash_command("not json"), None);
        assert_eq!(
            bash_command(&j("echo hi && /opt/playtrace act r1 step 5")),
            Some("/opt/playtrace act r1 step 5".into())
        );
    }

    #[test]
    fn join_acts_prioritizes_legacy_playtrace_command_over_other_shell_call() {
        let wall: Vec<WallStamp> = vec![
            serde_json::from_value(serde_json::json!({
                "tick": 12,
                "frames": 12,
                "wall_start": "2026-12-01T00:00:01.000Z",
                "wall_end": "2026-12-01T00:00:01.100Z",
                "agent_session": "s1"
            }))
            .unwrap(),
        ];
        let mk = |t_wall: &str, duration_ms: u64, command: &str| -> AgentEvent {
            serde_json::from_value(serde_json::json!({
                "t_wall": t_wall,
                "agent": "claude",
                "source": "agent",
                "session": "s1",
                "seq": 1,
                "kind": "tool_call",
                "duration_ms": duration_ms,
                "tool_name": "Bash",
                "command": command,
                "success": true
            }))
            .unwrap()
        };
        let mut events = vec![
            mk("2026-12-01T00:00:01.200Z", 300, "gruesight-helper"),
            mk("2026-12-01T00:00:01.500Z", 1000, "playtrace act r1 step 12"),
        ];
        assert_eq!(join_acts(&wall, &mut events).unwrap(), (1, 0));
        assert!(events[0].acts.is_empty());
        assert_eq!(events[1].acts, vec![12]);
    }

    #[test]
    fn empty_array_values_parse() {
        let line = r#"{"resourceLogs":[{"resource":{"attributes":[]},"scopeLogs":[{"logRecords":[{"timeUnixNano":"1","attributes":[{"key":"managed_settings.sources","value":{"arrayValue":{}}},{"key":"event.name","value":{"stringValue":"tool_result"}}]}]}]}]}"#;
        assert_eq!(
            parse_batch(line).unwrap().resource_logs[0].scope_logs[0]
                .log_records
                .len(),
            1
        );
    }

    #[test]
    fn replies_are_opt_in_and_other_events_dropped() {
        let a = attrs_of(
            r#"[{"key":"session.id","value":{"stringValue":"s"}},{"key":"response","value":{"stringValue":"hello there"}}]"#,
        );
        let off = convert(&a, "assistant_response", 0, false).unwrap();
        assert_eq!(
            (off.response.as_deref(), off.response_length),
            (None, Some(11))
        );
        assert_eq!(
            convert(&a, "assistant_response", 0, true)
                .unwrap()
                .response
                .as_deref(),
            Some("hello there")
        );
        assert!(convert(&a, "api_request_body", 0, true).is_none());
    }
}
