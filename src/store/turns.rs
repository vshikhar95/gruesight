//! What the players of a run said and did, as rows: `model_turns` (one per model response) and `turn_calls` (one per
//! tool call), and the sha a ledger row pins them with.
//!
//! A run's turns are written whole, in one transaction, after the run is closed (`replace`). Writing them again replaces
//! them, which is how a parser fix reaches old runs; it is refused when a ledger row pins another dump of them.
//!
//! **`turns_sha256`** is the sha256 of one line per turn, in order of `n`: a compact JSON object with sorted keys, explicit
//! nulls and integers only, ending in `\n`. Per turn `finish_reason, input_tokens, model_reported, n, output_tokens,
//! reply_sha256, role, source`, and `calls`, per call in order of `idx`: `args_sha256, is_error, result_sha256, tool`.
//! A run with no turns has the sha of the empty string. Cost, latency, the step links and every text are left out, so a
//! better link or a removed text never changes it.

use anyhow::{Context, Result, bail, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use super::runs::read_run;
use crate::notebook::sha_hex;

/// How a call's step was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Link {
    /// The call's own result named the step.
    Envelope,
    /// The step recorded the client's id of the call that made it.
    ToolUseId,
    /// The step's wall times lie inside the call's: best effort.
    WallWindow,
}

impl Link {
    pub fn as_str(self) -> &'static str {
        match self {
            Link::Envelope => "envelope",
            Link::ToolUseId => "tool_use_id",
            Link::WallWindow => "wall_window",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Call {
    pub call_id: Option<String>,
    pub tool: String,
    /// The arguments as JSON; `None` when the source does not record them.
    pub args: Option<Value>,
    pub result: Option<String>,
    pub is_error: Option<bool>,
    /// The step the call committed, and how that is known.
    pub step: Option<(u64, Link)>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Turn {
    pub role: String,
    pub source: String,
    pub parser: String,
    pub model_requested: Option<String>,
    pub model_reported: Option<String>,
    pub t_wall: Option<String>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cost_micro_usd: Option<u64>,
    pub latency_ms: Option<u64>,
    pub finish_reason: Option<String>,
    /// The visible reply; `Some("")` for a reply that was only tool calls, `None` when the source did not capture it.
    pub reply: Option<String>,
    pub tick: Option<u64>,
    pub step_seq: Option<u64>,
    pub calls: Vec<Call>,
}

/// Dollars as whole millionths; `None` for a value that is not an amount.
pub fn micro_usd(usd: f64) -> Option<u64> {
    (usd.is_finite() && usd >= 0.0).then(|| (usd * 1e6).round() as u64)
}

/// Write the turns of a closed run, replacing any it has. Returns their `turns_sha256`.
pub fn replace(c: &mut Connection, run: &str, turns: &[Turn]) -> Result<String> {
    super::write_tx(c, |tx| {
        let r = read_run(tx, run)?.with_context(|| format!("no such run {run}"))?;
        ensure!(
            r.closed,
            "run {run} is still open: its turns are written after it closes"
        );
        tx.execute("DELETE FROM turn_calls WHERE run_id = ?1", [run])?;
        tx.execute("DELETE FROM model_turns WHERE run_id = ?1", [run])?;
        // the steps of a legacy import are single inputs, not calls: nothing can point at one
        let linkable = r.step_grain == "call";
        let mut turn_row = tx.prepare(
            "INSERT INTO model_turns (run_id, n, role, source, parser, model_requested, model_reported, t_wall, input_tokens, output_tokens, cache_read_tokens, cost_micro_usd, latency_ms, finish_reason, reply_text, reply_sha256, tick, step_seq)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)",
        )?;
        let mut call_row = tx.prepare(
            "INSERT INTO turn_calls (run_id, turn_n, idx, call_id, tool, args_json, args_sha256, result_text, result_sha256, is_error, step_seq, step_link)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        )?;
        for (i, t) in turns.iter().enumerate() {
            let n = i as u64 + 1;
            let step = t.step_seq.filter(|_| linkable);
            turn_row
                .execute(params![
                    run,
                    n,
                    t.role,
                    t.source,
                    t.parser,
                    t.model_requested,
                    t.model_reported,
                    t.t_wall,
                    t.input_tokens,
                    t.output_tokens,
                    t.cache_read_tokens,
                    t.cost_micro_usd,
                    t.latency_ms,
                    t.finish_reason,
                    t.reply,
                    t.reply.as_ref().map(|x| sha_hex(x.as_bytes())),
                    t.tick,
                    step
                ])
                .with_context(|| format!("run {run}, turn {n}"))?;
            for (idx, k) in t.calls.iter().enumerate() {
                let args = k.args.as_ref().map(Value::to_string);
                let step = k.step.filter(|_| linkable);
                call_row
                    .execute(params![
                        run,
                        n,
                        idx as u64,
                        k.call_id,
                        k.tool,
                        args,
                        args.as_ref().map(|a| sha_hex(a.as_bytes())),
                        k.result,
                        k.result.as_ref().map(|a| sha_hex(a.as_bytes())),
                        k.is_error,
                        step.map(|s| s.0),
                        step.map_or("none", |s| s.1.as_str())
                    ])
                    .with_context(|| {
                        format!(
                            "run {run}, turn {n}, call {idx}{}",
                            k.step
                                .map_or(String::new(), |(s, _)| format!(" (step {s})"))
                        )
                    })?;
            }
        }
        let sha = turns_sha256(tx, run)?;
        if super::table_exists(tx, "experiment_runs")? {
            let pinned: Option<String> = tx
                .query_row("SELECT json_extract(row_json, '$.turns_sha256') FROM experiment_runs WHERE run_id = ?1 AND json_extract(row_json, '$.turns_sha256') IS NOT ?2 AND json_extract(row_json, '$.turns_sha256') IS NOT NULL", params![run, sha], |x| x.get(0))
                .optional()?;
            if let Some(p) = pinned {
                bail!(
                    "run {run}: a ledger row pins its turns with sha256 {p}, and these have {sha}: nothing was changed"
                );
            }
        }
        Ok(sha)
    })
}

/// The sha a ledger row pins the run's turns with (see the module documentation).
pub fn turns_sha256(c: &Connection, run: &str) -> Result<String> {
    let mut calls = c.prepare("SELECT tool, args_sha256, result_sha256, is_error FROM turn_calls WHERE run_id = ?1 AND turn_n = ?2 ORDER BY idx")?;
    let mut turns = c.prepare("SELECT n, role, source, model_reported, input_tokens, output_tokens, finish_reason, reply_sha256 FROM model_turns WHERE run_id = ?1 ORDER BY n")?;
    let mut rows = turns.query([run])?;
    let mut dump = String::new();
    while let Some(r) = rows.next()? {
        let n: u64 = r.get(0)?;
        let calls: Vec<Value> = calls
            .query_map(params![run, n], |k| {
                Ok(json!({"tool": k.get::<_, String>(0)?, "args_sha256": k.get::<_, Option<String>>(1)?, "result_sha256": k.get::<_, Option<String>>(2)?, "is_error": k.get::<_, Option<i64>>(3)?}))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let s = |i: usize| r.get::<_, Option<String>>(i);
        let u = |i: usize| r.get::<_, Option<u64>>(i);
        // serde_json's maps are sorted by key
        dump += &json!({"n": n, "role": s(1)?, "source": s(2)?, "model_reported": s(3)?, "input_tokens": u(4)?, "output_tokens": u(5)?, "finish_reason": s(6)?, "reply_sha256": s(7)?, "calls": calls}).to_string();
        dump.push('\n');
    }
    Ok(sha_hex(dump.as_bytes()))
}

/// The run's turns, in order (empty when none were written).
pub fn read(c: &Connection, run: &str) -> rusqlite::Result<Vec<Turn>> {
    let mut turns: Vec<Turn> = c
        .prepare(
            "SELECT role, source, parser, model_requested, model_reported, t_wall, input_tokens, output_tokens, cache_read_tokens, cost_micro_usd, latency_ms, finish_reason, reply_text, tick, step_seq
             FROM model_turns WHERE run_id = ?1 ORDER BY n",
        )?
        .query_map([run], |r| {
            Ok(Turn {
                role: r.get(0)?,
                source: r.get(1)?,
                parser: r.get(2)?,
                model_requested: r.get(3)?,
                model_reported: r.get(4)?,
                t_wall: r.get(5)?,
                input_tokens: r.get(6)?,
                output_tokens: r.get(7)?,
                cache_read_tokens: r.get(8)?,
                cost_micro_usd: r.get(9)?,
                latency_ms: r.get(10)?,
                finish_reason: r.get(11)?,
                reply: r.get(12)?,
                tick: r.get(13)?,
                step_seq: r.get(14)?,
                calls: vec![],
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    let mut q = c.prepare("SELECT turn_n, call_id, tool, args_json, result_text, is_error, step_seq, step_link FROM turn_calls WHERE run_id = ?1 ORDER BY turn_n, idx")?;
    let mut rows = q.query([run])?;
    while let Some(r) = rows.next()? {
        let link = match r.get::<_, String>(7)?.as_str() {
            "envelope" => Some(Link::Envelope),
            "tool_use_id" => Some(Link::ToolUseId),
            "wall_window" => Some(Link::WallWindow),
            _ => None,
        };
        let call = Call {
            call_id: r.get(1)?,
            tool: r.get(2)?,
            args: r
                .get::<_, Option<String>>(3)?
                .and_then(|a| serde_json::from_str(&a).ok()),
            result: r.get(4)?,
            is_error: r.get(5)?,
            step: r.get::<_, Option<u64>>(6)?.zip(link),
        };
        if let Some(t) = turns.get_mut(r.get::<_, usize>(0)?.saturating_sub(1)) {
            t.calls.push(call);
        }
    }
    Ok(turns)
}

#[cfg(test)]
mod tests {
    use super::super::commit::close_run;
    use super::super::runs::{EndReason, NewRun};
    use super::super::testkit::{new_run, open_tmp, step};
    use super::*;

    fn turn(calls: Vec<Call>) -> Turn {
        Turn {
            role: "player".into(),
            source: "tool_loop".into(),
            parser: "t".into(),
            reply: Some("go".into()),
            input_tokens: Some(5),
            calls,
            ..Turn::default()
        }
    }

    fn call(seq: u64) -> Call {
        Call {
            tool: "step".into(),
            args: Some(json!({"action": "wait"})),
            result: Some("tick".into()),
            is_error: Some(false),
            step: Some((seq, Link::Envelope)),
            ..Call::default()
        }
    }

    #[test]
    fn turns_are_written_once_the_run_is_closed_and_replaced_whole() {
        let (_d, mut c) = open_tmp();
        let run = new_run(&mut c, NewRun::default());
        let t = step(&mut c, &run, 0, 0, 3, vec![]);
        step(&mut c, &run, 1, t, 3, vec![]);
        let two = vec![turn(vec![call(1), call(2)]), turn(vec![])];
        let e = replace(&mut c, &run, &two).unwrap_err().to_string();
        assert!(e.contains("still open"), "{e}");
        assert!(c.execute("INSERT INTO model_turns (run_id, n, role, source, parser) VALUES (?1, 1, 'player', 'tool_loop', 't')", [&run]).unwrap_err().to_string().contains("turns_need_a_closed_run"));
        assert_eq!(
            turns_sha256(&c, &run).unwrap(),
            sha_hex(b""),
            "no turns: the empty dump"
        );
        close_run(&mut c, &run, EndReason::Quit).unwrap();

        let sha = replace(&mut c, &run, &two).unwrap();
        assert_eq!(read(&c, &run).unwrap(), two);
        assert_eq!(
            replace(&mut c, &run, &two).unwrap(),
            sha,
            "the same rows, the same sha"
        );
        // a call that names a step the run does not have is refused, and the old rows stay
        assert!(replace(&mut c, &run, &[turn(vec![call(3)])]).is_err());
        assert_eq!(read(&c, &run).unwrap(), two);
        // what the sha covers and what it does not
        let mut other = two.clone();
        other[0].calls[0].step = Some((1, Link::WallWindow));
        other[0].cost_micro_usd = Some(9);
        assert_eq!(
            replace(&mut c, &run, &other).unwrap(),
            sha,
            "a link or a cost is not in the sha"
        );
        other[0].reply = Some("stop".into());
        assert_ne!(
            replace(&mut c, &run, &other).unwrap(),
            sha,
            "the reply's sha is"
        );
    }

    #[test]
    fn the_dump_is_the_documented_one() {
        let (_d, mut c) = open_tmp();
        let run = new_run(&mut c, NewRun::default());
        step(&mut c, &run, 0, 0, 3, vec![]);
        close_run(&mut c, &run, EndReason::Quit).unwrap();
        let s = |x: &str| sha_hex(x.as_bytes());
        let line = format!(
            "{{\"calls\":[{{\"args_sha256\":\"{}\",\"is_error\":0,\"result_sha256\":\"{}\",\"tool\":\"step\"}}],\"finish_reason\":null,\"input_tokens\":5,\"model_reported\":null,\"n\":1,\"output_tokens\":null,\"reply_sha256\":\"{}\",\"role\":\"player\",\"source\":\"tool_loop\"}}\n",
            s("{\"action\":\"wait\"}"),
            s("tick"),
            s("go")
        );
        assert_eq!(
            replace(&mut c, &run, &[turn(vec![call(1)])]).unwrap(),
            s(&line)
        );
    }

    #[test]
    fn a_pinned_dump_is_not_replaced_by_another() {
        let (_d, mut c) = open_tmp();
        let run = new_run(&mut c, NewRun::default());
        step(&mut c, &run, 0, 0, 3, vec![]);
        close_run(&mut c, &run, EndReason::Quit).unwrap();
        let sha = replace(&mut c, &run, &[turn(vec![])]).unwrap();
        c.execute("INSERT INTO experiments (id, manifest_sha256, plan_sha256, git_commit, schema_version) VALUES ('g/e', 'm', 'p', 'c', 2)", []).unwrap();
        c.execute("INSERT INTO experiment_runs (experiment, row_json) VALUES ('g/e', ?1)", [json!({"idx": 1, "arm": "a", "role": "reader", "status": "ok", "run_id": run, "turns_sha256": sha}).to_string()]).unwrap();
        assert_eq!(
            replace(&mut c, &run, &[turn(vec![])]).unwrap(),
            sha,
            "the same turns may be written again"
        );
        let e = replace(&mut c, &run, &[]).unwrap_err().to_string();
        assert!(e.contains("pins its turns"), "{e}");
        assert_eq!(read(&c, &run).unwrap().len(), 1, "nothing was changed");
    }

    #[test]
    fn a_legacy_import_is_never_linked() {
        let (_d, mut c) = open_tmp();
        let run = new_run(
            &mut c,
            NewRun {
                step_grain: "input".into(),
                ..NewRun::default()
            },
        );
        step(&mut c, &run, 0, 0, 3, vec![]);
        close_run(&mut c, &run, EndReason::Quit).unwrap();
        replace(&mut c, &run, &[turn(vec![call(1)])]).unwrap();
        assert_eq!(read(&c, &run).unwrap()[0].calls[0].step, None);
    }

    #[test]
    fn replace_works_without_experiment_runs_table() {
        let (_d, mut c) = open_tmp();
        c.execute_batch(
            "DROP TABLE seal_events; DROP TABLE experiment_runs; DROP TABLE experiments;",
        )
        .unwrap();
        let run = new_run(&mut c, NewRun::default());
        step(&mut c, &run, 0, 0, 3, vec![]);
        close_run(&mut c, &run, EndReason::Quit).unwrap();
        let sha1 = replace(&mut c, &run, &[turn(vec![])]).unwrap();
        let sha2 = replace(&mut c, &run, &[]).unwrap();
        assert_ne!(sha1, sha2);
        assert!(read(&c, &run).unwrap().is_empty());
    }
}
