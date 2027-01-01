//! `gruesight turns ingest|import RUN`: read what a run's players left on disk and store it as model turns.
//! One reader per format, all of a run's formats together, one write:
//!
//! | file in the run directory | player | step link |
//! |---|---|---|
//! | `play/log.jsonl`, `play/transcript.jsonl` | the built-in tool loop, and players/langchain, which writes the same files | the call's own envelope |
//! | `cycle/codex/rollout-*.jsonl` | Codex | the call's own envelope |
//! | `cycle/agent-otel.jsonl` (OTLP logs; else `agent.jsonl`) | Claude Code | the call's id stored with the step, else wall times |
//! | `cycle/note/`, `cycle/probe/` (files as in `play/` or `cycle/codex/`) | the note method's and the probe's calls to the built-in loop, players/langchain or Codex | none |
//! | `cycle/note-otel.jsonl`, `cycle/probe-otel.jsonl` | the note method's and the probe's calls to Claude | none |
//! | `autoplay/turns.jsonl` | planner and policy plugins | the step after the decision |
//!
//! The raw files are never changed or removed: they are what a corrected reader is run on. Every field taken is
//! named here; the reasoning a provider returned stays in `log.jsonl`, where the viewer reads it. A file that cannot be read in full is an error, not a partial result.

use crate::agent::{Attrs, otel_events, wall_ms};
use crate::store::turns::{Call, Link, Turn, micro_usd};
use anyhow::{Context, Result, bail, ensure};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

const SLACK_MS: i64 = 250;
/// The Codex versions whose rollout format was read and tested (the format has no published specification). For another
/// version, run a session, compare it with tests/fixtures/turns/codex-rollout.jsonl, then add it here.
const CODEX_VERSIONS: [&str; 1] = ["0.163."];
/// The game server's name in every player's MCP configuration (plus legacy pre-rename name for reading old runs).
const SERVERS: [&str; 2] = ["gruesight", "playtrace"];

fn strip_mcp_prefix(name: &str) -> Option<&str> {
    SERVERS
        .iter()
        .find_map(|s| name.strip_prefix(&format!("mcp__{s}__")))
}

#[derive(clap::Subcommand)]
pub enum Cmd {
    /// Store the model turns of a closed run from the files its players left in the run directory; prints the turn count and `turns_sha256`.
    /// Safe to repeat: the run's turns are replaced, unless a ledger row pins other ones.
    Ingest {
        run: PathBuf,
        /// The model the player was launched with, for players whose files do not say.
        #[arg(long)]
        model_requested: Option<String>,
        /// Keep only this agent session of the Claude logs (repeatable; default: the sessions that made the run's steps).
        #[arg(long)]
        session: Vec<String>,
    },
    /// The same for runs recorded before turns were stored: their rows are marked as backfilled. Takes several runs, reports each, and
    /// exits 1 if any failed.
    Import {
        #[arg(required = true)]
        runs: Vec<PathBuf>,
    },
}

pub fn run(cmd: Cmd) -> Result<()> {
    match cmd {
        Cmd::Ingest {
            run,
            model_requested,
            session,
        } => {
            let (n, sha) = ingest(
                &run,
                &Opts {
                    model_requested,
                    sessions: session,
                    backfill: false,
                },
            )?;
            println!("{}", json!({"turns": n, "turns_sha256": sha}));
            Ok(())
        }
        Cmd::Import { runs } => {
            let (mut failed, mut skipped, mut none) = (0, 0, 0);
            for r in &runs {
                if let Some(why) = not_to_import(r) {
                    skipped += 1;
                    println!("{}: skipped, {why}", r.display());
                    continue;
                }
                match ingest(
                    r,
                    &Opts {
                        backfill: true,
                        ..Opts::default()
                    },
                ) {
                    Ok((0, _)) => {
                        none += 1;
                        println!("{}: no player files, no turns", r.display());
                    }
                    Ok((n, _)) => println!("{}: {n} turns", r.display()),
                    Err(e) => {
                        failed += 1;
                        println!("{}: NOT imported: {e:#}", r.display());
                    }
                }
            }
            println!(
                "{} imported, {none} without player files, {skipped} skipped, {failed} failed",
                runs.len() - skipped - failed - none
            );
            ensure!(
                failed == 0,
                "{failed} of {} run(s) not imported",
                runs.len()
            );
            Ok(())
        }
    }
}

/// Why `turns import` passes a folder by, so that it can be given a whole runs folder: only a run of this workspace whose turns were never stored is read.
fn not_to_import(dir: &Path) -> Option<String> {
    if !matches!(crate::store::runs::read_run_id(dir), Ok(Some(_))) {
        return Some("not a run of the database (no run.id)".into());
    }
    let (conn, id) = match crate::workspace::open_by_arg(&dir.to_string_lossy()) {
        Ok(x) => x,
        Err(e) => return Some(format!("{e:#}")),
    };
    match crate::store::runs::read_run(&conn, &id) {
        Ok(None) => Some(format!("run {id} is not in this workspace's database")),
        Ok(Some(r)) if !r.closed => Some(format!(
            "run {id} is still open: its turns are stored after it closes"
        )),
        Ok(Some(_)) if !crate::store::turns::read(&conn, &id).ok()?.is_empty() => {
            Some("its turns are already stored".into())
        }
        _ => None,
    }
}

#[derive(Default)]
pub struct Opts {
    pub model_requested: Option<String>,
    pub sessions: Vec<String>,
    pub backfill: bool,
}

/// A step a call can be joined to.
#[derive(Debug, Clone)]
struct Step {
    seq: u64,
    before: u64,
    after: u64,
    start: Option<i64>,
    end: Option<i64>,
    tool_use_id: Option<String>,
    session: Option<String>,
}

/// Read every player file of the run and replace its stored turns. Returns how many, and their sha.
pub fn ingest(dir: &Path, o: &Opts) -> Result<(usize, String)> {
    let (mut conn, id) = crate::workspace::open_by_arg(&dir.to_string_lossy())?;
    let steps = steps(&conn, &id)?;
    let mut turns = vec![];
    let file = |p: &str| Some(dir.join(p)).filter(|p| p.is_file());
    if file("play/log.jsonl").is_some() {
        turns.extend(tool_loop(&dir.join("play"), "player", &steps)?);
    }
    if dir.join("cycle/codex").is_dir() {
        turns.extend(codex(&dir.join("cycle/codex"), "player", &steps)?);
    }
    if let Some(f) = file("cycle/agent-otel.jsonl") {
        let mut want: BTreeSet<String> = o.sessions.iter().cloned().collect();
        want.extend(steps.iter().filter_map(|s| s.session.clone()));
        turns.extend(claude(&f, "player", &want, &steps)?);
    } else if let Some(f) = file(crate::agent::AGENT) {
        turns.extend(claude_events(&f, &steps)?);
    }
    if let Some(f) = file("autoplay/turns.jsonl") {
        turns.extend(autoplay(&f, &steps)?);
    }
    for t in &mut turns {
        t.model_requested = t
            .model_requested
            .take()
            .or_else(|| o.model_requested.clone());
    }
    for (d, role) in [("cycle/note", "note_writer"), ("cycle/probe", "probe")] {
        if dir.join(d).join("log.jsonl").is_file() {
            turns.extend(tool_loop(&dir.join(d), role, &[])?);
        } else if dir.join(d).join("codex.jsonl").is_file() {
            turns.extend(codex(&dir.join(d), role, &[])?);
        }
    }
    for (f, role) in [
        ("cycle/note-otel.jsonl", "note_writer"),
        ("cycle/probe-otel.jsonl", "probe"),
    ] {
        if let Some(f) = file(f) {
            turns.extend(claude(&f, role, &BTreeSet::new(), &[])?);
        }
    }
    if o.backfill {
        for t in &mut turns {
            t.parser = format!("backfill-{}", t.parser);
        }
    }
    let sha = crate::store::turns::replace(&mut conn, &id, &turns)?;
    Ok((turns.len(), sha))
}

/// After any command that may have closed a run: store the turns of the players this binary itself runs (`play`, `autoplay`). A run still open has none
/// yet; a failure is a warning, since the raw files stay and `turns ingest` repeats it.
pub fn ingest_own(dir: &Path) {
    if !["play/log.jsonl", "autoplay/turns.jsonl"]
        .iter()
        .any(|f| dir.join(f).is_file())
    {
        return;
    }
    let closed = crate::workspace::open_by_arg(&dir.to_string_lossy())
        .and_then(|(c, id)| Ok(crate::store::runs::read_run(&c, &id)?.is_some_and(|r| r.closed)));
    if let Err(e) = closed.and_then(|c| {
        if c {
            ingest(dir, &Opts::default()).map(drop)
        } else {
            Ok(())
        }
    }) {
        crate::lexicon::warn(&format!("warning: the model turns were not stored: {e:#}"));
    }
}

fn steps(c: &Connection, run: &str) -> Result<Vec<Step>> {
    let mut q = c.prepare("SELECT s.seq, s.tick_before, s.tick_after, s.wall_start, s.wall_end, s.invocation_json FROM steps s JOIN runs r ON r.id = s.run_id WHERE s.run_id = ?1 AND s.seq > r.fork_seq ORDER BY s.seq")?;
    let mut rows = q.query([run])?;
    let mut out = vec![];
    while let Some(r) = rows.next()? {
        let ms = |i: usize| -> Result<Option<i64>> {
            r.get::<_, Option<String>>(i)?
                .map(|t| wall_ms(&t))
                .transpose()
        };
        let inv: crate::run::Invocation = r
            .get::<_, Option<String>>(5)?
            .map(|j| serde_json::from_str(&j))
            .transpose()?
            .unwrap_or_default();
        out.push(Step {
            seq: r.get(0)?,
            before: r.get(1)?,
            after: r.get(2)?,
            start: ms(3)?,
            end: ms(4)?,
            tool_use_id: inv.tool_use_id,
            session: inv.agent_session,
        });
    }
    Ok(out)
}

/// Every line of a file as JSON; a line that is not JSON is an error.
fn lines(path: &Path) -> Result<Vec<Value>> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    text.lines()
        .enumerate()
        .filter(|(_, l)| !l.trim().is_empty())
        .map(|(i, l)| {
            serde_json::from_str(l).with_context(|| format!("{}, line {}", path.display(), i + 1))
        })
        .collect()
}

fn text(v: &Value) -> Option<String> {
    v.as_str().map(str::to_owned)
}

/// The step the envelope of a `step` call names: only a call that ran has one, and the run must hold that step with the same ticks.
fn envelope_step(tool: &str, env: &Value, steps: &[Step]) -> Result<Option<(u64, Link)>> {
    if tool != "step" || env["ok"] != true {
        return Ok(None);
    }
    let Some(seq) = env["seq"].as_u64() else {
        return Ok(None);
    };
    let s = steps
        .iter()
        .find(|s| s.seq == seq)
        .with_context(|| format!("a call reports step {seq}, which this run did not play"))?;
    let (b, a) = (env["tick_before"].as_u64(), env["tick_after"].as_u64());
    ensure!(
        (b, a) == (Some(s.before), Some(s.after)),
        "a call reports step {seq} over ticks {b:?}..{a:?}, the run has {}..{}",
        s.before,
        s.after
    );
    Ok(Some((seq, Link::Envelope)))
}

// ---------------------------------------------------------------- the tool loop

/// `log.jsonl` has a line per turn (and event lines, without calls); `transcript.jsonl` has the messages. A transcript holds no assistant message for a
/// model whose replies the run was told not to keep (possible until 2026-12-29), so each turn looks for the next message with its call ids instead of counting.
fn tool_loop(dir: &Path, role: &str, steps: &[Step]) -> Result<Vec<Turn>> {
    let log = lines(&dir.join("log.jsonl"))?;
    let tr = lines(&dir.join("transcript.jsonl"))?;
    let ids = |v: &Value| -> Vec<String> {
        v["calls"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|c| c["id"].as_str().unwrap_or_default().to_owned())
            .collect()
    };
    let mut at = 0;
    let mut out = vec![];
    for l in log.iter().filter(|l| l["event"].is_null()) {
        let made = ids(l);
        // the loop may stop before a reply's last calls: the log then has the first ones
        let said = tr[at..]
            .iter()
            .position(|m| {
                m["role"] == "assistant" && {
                    let i = ids(m);
                    i.starts_with(&made) && (!made.is_empty() || i.is_empty())
                }
            })
            .map(|i| at + i);
        let results = said.map_or(at, |i| i + 1);
        let mut calls = vec![];
        for (i, c) in l["calls"].as_array().into_iter().flatten().enumerate() {
            let tool = text(&c["name"]).context("a call in log.jsonl has no name")?;
            let result = tr[results..]
                .iter()
                .take(if said.is_some() { made.len() } else { tr.len() })
                .find(|m| m["role"] == "tool" && m["call_id"] == c["id"]);
            let step = envelope_step(&tool, &c["envelope"], steps)
                .with_context(|| format!("turn {}", l["turn"]))?;
            calls.push(Call {
                call_id: text(&c["id"]),
                args: said.map(|s| tr[s]["calls"][i]["args"].clone()),
                result: result.and_then(|m| text(&m["text"])),
                is_error: c["is_error"].as_bool(),
                step,
                tool,
            });
        }
        if let Some(s) = said {
            at = s + 1;
        }
        out.push(Turn {
            role: role.into(),
            source: "tool_loop".into(),
            parser: text(&l["writer"]).unwrap_or_else(|| "tool-loop/1".into()), // players/langchain names itself
            model_requested: text(&l["model_requested"]),
            model_reported: text(&l["model"]),
            t_wall: text(&l["t_wall"]),
            input_tokens: l["usage"]["input_tokens"].as_u64(),
            output_tokens: l["usage"]["output_tokens"].as_u64(),
            cost_micro_usd: l["cost_usd"].as_f64().and_then(micro_usd),
            latency_ms: l["latency_ms"].as_u64(),
            finish_reason: text(&l["finish"]),
            reply: said.map(|s| tr[s]["text"].as_str().unwrap_or_default().to_owned()),
            calls,
            ..Turn::default()
        });
    }
    Ok(out)
}

// ---------------------------------------------------------------- Codex

/// Where a response's calls are kept while a Codex file is read.
#[derive(Clone, Copy, PartialEq)]
enum At {
    /// The response being read: its `token_usage_record` has not come yet.
    Open,
    Turn(usize),
    /// It repeats a response an earlier file holds (a resumed session).
    Repeated,
}

/// One `exec` call: the JavaScript the model wrote, through which it reaches every tool.
struct Script {
    call_id: Option<String>,
    src: String,
    /// Its output was read, so it makes no more calls.
    ended: bool,
    at: At,
    /// The id of the last call it made: the next one goes behind it. The first takes the script's own place.
    last: Option<String>,
}

/// One turn per model response (`token_usage_record`). Codex reaches every tool through one `exec` call that runs JavaScript: the calls stored are the MCP calls
/// that script made; an `exec` that made none, and any other tool item, is stored under its own name. The records are written by several tasks at once: a call
/// of a fast game is often finished before the usage of the response that made it is written, so a call goes to the response of its script, not to the last one counted.
fn codex(dir: &Path, role: &str, steps: &[Step]) -> Result<Vec<Turn>> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)?
        .filter_map(|e| Some(e.ok()?.path()))
        .filter(|p| {
            p.file_name().is_some_and(|n| {
                let n = n.to_string_lossy();
                n.starts_with("rollout-") && n.ends_with(".jsonl")
            })
        })
        .collect();
    files.sort();
    ensure!(
        !files.is_empty(),
        "{}: no rollout-*.jsonl, so the Codex session's turns are not known",
        dir.display()
    );
    let (mut out, mut seen): (Vec<Turn>, HashSet<String>) = (vec![], HashSet::new());
    for f in &files {
        let (mut parser, mut model, mut said, mut made): (Option<String>, _, _, Vec<Call>) =
            (None, None, vec![], vec![]);
        let mut scripts: Vec<Script> = vec![];
        let first = out.len();
        let version = |p: &Option<String>| {
            p.clone().with_context(|| {
                format!("{}: a response before the session's version", f.display())
            })
        };
        for d in lines(f)? {
            let p = &d["payload"];
            match (
                d["type"].as_str().unwrap_or_default(),
                p["type"].as_str().unwrap_or_default(),
            ) {
                ("session_meta", _) => {
                    let v = p["cli_version"].as_str().unwrap_or("unknown");
                    ensure!(
                        CODEX_VERSIONS.iter().any(|k| v.starts_with(k)),
                        "{}: written by Codex {v}, whose format this build has not been tested on (it knows {}x)",
                        f.display(),
                        CODEX_VERSIONS.join("x, ")
                    );
                    parser = Some(format!("codex-rollout/2 codex-{v}"));
                }
                ("turn_context", _) => model = text(&p["model"]).or(model),
                ("response_item", "message") if p["role"] == "assistant" => {
                    said.extend(
                        p["content"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter(|c| c["type"] == "output_text")
                            .filter_map(|c| text(&c["text"])),
                    );
                }
                ("response_item", k) if k.ends_with("_call") => {
                    let args = if p["input"].is_null() {
                        &p["arguments"]
                    } else {
                        &p["input"]
                    };
                    let tool = text(&p["name"]).unwrap_or_else(|| k.to_owned());
                    if tool == "exec" {
                        scripts.push(Script {
                            call_id: text(&p["call_id"]),
                            src: args.as_str().unwrap_or_default().to_owned(),
                            ended: false,
                            at: At::Open,
                            last: None,
                        });
                    }
                    made.push(Call {
                        call_id: text(&p["call_id"]),
                        tool,
                        args: (!args.is_null()).then(|| args.clone()),
                        ..Call::default()
                    });
                }
                ("response_item", k) if k.ends_with("_call_output") => {
                    let id = text(&p["call_id"]);
                    let said = p["output"]
                        .as_array()
                        .map(|o| {
                            o.iter()
                                .filter_map(|c| c["text"].as_str())
                                .collect::<Vec<_>>()
                                .join("\n")
                        })
                        .or_else(|| text(&p["output"]));
                    scripts
                        .iter_mut()
                        .filter(|s| s.call_id == id)
                        .for_each(|s| s.ended = true);
                    if let Some(c) = made
                        .iter_mut()
                        .chain(out[first..].iter_mut().flat_map(|t| &mut t.calls))
                        .find(|c| c.call_id.is_some() && c.call_id == id)
                    {
                        c.result = said;
                    }
                }
                ("token_usage_record", _) => {
                    let (reply, calls) = (
                        std::mem::take(&mut said).join("\n"),
                        std::mem::take(&mut made),
                    );
                    let repeated = text(&p["response_id"]).is_some_and(|r| !seen.insert(r));
                    let at = if repeated {
                        At::Repeated
                    } else {
                        At::Turn(out.len())
                    };
                    scripts
                        .iter_mut()
                        .filter(|s| s.at == At::Open)
                        .for_each(|s| s.at = at);
                    if repeated {
                        continue;
                    }
                    let u = &p["usage"];
                    out.push(Turn {
                        role: role.into(),
                        source: "codex_rollout".into(),
                        parser: version(&parser)?,
                        model_reported: model.clone(),
                        t_wall: text(&d["timestamp"]),
                        input_tokens: u["input_tokens"].as_u64(),
                        output_tokens: u["output_tokens"].as_u64(),
                        cache_read_tokens: u["cached_input_tokens"].as_u64(),
                        reply: Some(reply),
                        calls,
                        ..Turn::default()
                    });
                }
                ("event_msg", "item_completed") if p["item"]["type"] == "McpToolCall" => {
                    let i = &p["item"];
                    let (server, name) = (
                        i["server"].as_str().unwrap_or_default(),
                        i["tool"].as_str().unwrap_or_default(),
                    );
                    // the first script still running that names the tool; else the last one (a name it put together, or a script that went on after it had answered)
                    let full = format!("mcp__{server}__{name}");
                    let s = scripts
                        .iter()
                        .position(|s| !s.ended && s.src.contains(&full))
                        .or(scripts.len().checked_sub(1))
                        .with_context(|| {
                            format!("{}: a call of {full} that no script made", f.display())
                        })?;
                    let s = &mut scripts[s];
                    let calls = match s.at {
                        At::Open => &mut made,
                        At::Turn(t) => &mut out[t].calls,
                        At::Repeated => continue,
                    };
                    let tool = if SERVERS.contains(&server) {
                        name.to_owned()
                    } else {
                        full
                    };
                    let r = &i["result"];
                    let env = r["_meta"]
                        .get("gruesight/envelope")
                        .or_else(|| r["_meta"].get("playtrace/envelope"))
                        .unwrap_or(&Value::Null);
                    let step = envelope_step(&tool, env, steps)?;
                    let said: Vec<&str> = r["content"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|c| c["text"].as_str())
                        .collect();
                    let failed = r["isError"]
                        .as_bool()
                        .or_else(|| i["status"].as_str().map(|s| s != "completed"));
                    let call = Call {
                        call_id: text(&i["id"]),
                        tool,
                        args: Some(i["arguments"].clone()),
                        result: (!r.is_null()).then(|| said.join("\n")),
                        is_error: failed,
                        step,
                    };
                    // the script that made this call stands for its calls
                    let after = s.last.replace(call.call_id.clone().unwrap_or_default());
                    match calls
                        .iter()
                        .position(|c| c.call_id == after.clone().or(s.call_id.clone()))
                    {
                        Some(k) if after.is_none() => calls[k] = call,
                        Some(k) => calls.insert(k + 1, call),
                        None => calls.push(call),
                    }
                }
                _ => {}
            }
        }
        // a session stopped (its time was up) before the last response's usage was written: what it did is known, its tokens are not
        let known = |c: &Call| {
            c.call_id.is_some()
                && out
                    .iter()
                    .flat_map(|t| &t.calls)
                    .any(|k| k.call_id == c.call_id)
        };
        if !made.is_empty() && !made.iter().all(known) {
            out.push(Turn {
                role: role.into(),
                source: "codex_rollout".into(),
                parser: version(&parser)?,
                model_reported: model,
                reply: Some(said.join("\n")),
                calls: made,
                ..Turn::default()
            });
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------- Claude Code

/// Turns from Claude Code's own OTLP log events: one per `api_request`, with its reply (`assistant_response`) and tool results by request id.
/// `want`: the sessions to keep; empty keeps all, for files that hold one harness call's sessions only.
fn claude(file: &Path, role: &str, want: &BTreeSet<String>, steps: &[Step]) -> Result<Vec<Turn>> {
    let events: Vec<(String, i64, Attrs)> = otel_events(file)?
        .into_iter()
        .filter(|(_, _, a)| want.is_empty() || a.s("session.id").is_some_and(|s| want.contains(&s)))
        .collect();
    let version = events
        .iter()
        .find_map(|(_, _, a)| a.s("service.version"))
        .unwrap_or_else(|| "unknown".into());
    let mut reqs: Vec<&(String, i64, Attrs)> =
        events.iter().filter(|(n, ..)| n == "api_request").collect();
    reqs.sort_by_key(|(_, t, a)| (*t, a.u("event.sequence")));
    let mut by_id: HashMap<String, usize> = HashMap::new();
    let mut turns = vec![];
    let stamp = |ms: i64| {
        humantime::format_rfc3339_millis(
            std::time::UNIX_EPOCH + std::time::Duration::from_millis(ms.max(0) as u64),
        )
        .to_string()
    };
    // with reply capture off the client sends a placeholder: then no reply of the file is known, not even the empty ones
    let reply_of = |a: &Attrs| a.s("response").filter(|r| r != "<REDACTED>");
    let captured = events
        .iter()
        .any(|(n, _, a)| n == "assistant_response" && reply_of(a).is_some());
    for (_, t, a) in &reqs {
        if let Some(r) = a.s("request_id") {
            by_id.insert(r, turns.len());
        }
        turns.push(Turn {
            role: role.into(),
            source: "claude_otel".into(),
            parser: format!("claude-otel/1 claude-code-{version}"),
            model_reported: a.s("model"),
            t_wall: Some(stamp(*t)),
            input_tokens: a.u("input_tokens"),
            output_tokens: a.u("output_tokens"),
            cache_read_tokens: a.u("cache_read_tokens"),
            cost_micro_usd: a
                .u("cost_usd_micros")
                .or_else(|| a.f("cost_usd").and_then(micro_usd)),
            latency_ms: a.u("duration_ms"),
            reply: captured.then(String::new),
            ..Turn::default()
        });
    }
    // an event without a request id (older clients) belongs to the last request before it
    let owner = |t: i64, a: &Attrs| {
        a.s("request_id")
            .and_then(|r| by_id.get(&r).copied())
            .or_else(|| reqs.partition_point(|(_, rt, _)| *rt <= t).checked_sub(1))
    };
    let answered: HashSet<String> = events
        .iter()
        .filter(|(n, ..)| n == "tool_result")
        .filter_map(|(_, _, a)| a.s("tool_use_id"))
        .collect();
    let mut windows: Vec<Window> = vec![];
    for (name, t, a) in &events {
        match name.as_str() {
            "assistant_response" => {
                if let (Some(i), Some(r)) = (owner(*t, a), reply_of(a)) {
                    let said = turns[i].reply.get_or_insert_default();
                    if !said.is_empty() {
                        said.push('\n');
                    }
                    said.push_str(&r);
                }
            }
            // a call the client refused has no result event
            "tool_decision"
                if a.s("tool_use_id").is_some_and(|id| !answered.contains(&id))
                    && a.s("decision").as_deref() != Some("accept") =>
            {
                let Some(i) = owner(*t, a) else {
                    bail!("{}: a tool call before any model request", file.display())
                };
                let (tool, args) = claude_tool(a);
                turns[i].calls.push(Call {
                    call_id: a.s("tool_use_id"),
                    tool,
                    args,
                    is_error: Some(true),
                    ..Call::default()
                });
            }
            "tool_result" => {
                let Some(i) = owner(*t, a) else {
                    bail!("{}: a tool result before any model request", file.display())
                };
                let (tool, args) = claude_tool(a);
                windows.push(Window {
                    turn: i,
                    call: turns[i].calls.len(),
                    from: t - a.u("duration_ms").unwrap_or(0) as i64 - SLACK_MS,
                    to: t + SLACK_MS,
                    session: a.s("session.id"),
                    game: matches!(tool.as_str(), "step" | "Bash"),
                });
                turns[i].calls.push(Call {
                    call_id: a.s("tool_use_id"),
                    tool,
                    args,
                    is_error: a.b("success").map(|s| !s),
                    ..Call::default()
                });
            }
            _ => {}
        }
    }
    link(&mut turns, &windows, steps);
    Ok(turns)
}

/// A tool result's tool and arguments. An MCP tool is reported as `mcp_tool` with its name among the parameters (older clients: `mcp__server__tool`).
fn claude_tool(a: &Attrs) -> (String, Option<Value>) {
    let json = |k: &str| {
        a.s(k)
            .map(|s| serde_json::from_str::<Value>(&s).unwrap_or(Value::String(s)))
    };
    let name = a.s("tool_name").unwrap_or_else(|| "unknown".into());
    let p = json("tool_parameters").unwrap_or_default();
    let full = match (
        name.as_str(),
        p["mcp_server_name"].as_str(),
        p["mcp_tool_name"].as_str(),
    ) {
        ("mcp_tool", Some(s), Some(t)) => format!("mcp__{s}__{t}"),
        _ => name,
    };
    let tool = strip_mcp_prefix(&full).map(str::to_owned).unwrap_or(full);
    (tool, json("tool_input"))
}

/// The wall times of one tool call, for joining steps to it.
struct Window {
    turn: usize,
    call: usize,
    from: i64,
    to: i64,
    session: Option<String>,
    /// Whether this tool can step the game.
    game: bool,
}

/// Join steps to Claude's calls: by the call id a step was stored with; a step stored without one goes to the call whose wall
/// times hold it, the shortest if several do. A call that two steps would claim (a shell command that ran several) gets none.
fn link(turns: &mut [Turn], windows: &[Window], steps: &[Step]) {
    let mut found: HashMap<(usize, usize), Vec<(u64, Link)>> = HashMap::new();
    for s in steps {
        let hit = match (&s.tool_use_id, s.start, s.end) {
            (Some(id), ..) => windows
                .iter()
                .find(|w| turns[w.turn].calls[w.call].call_id.as_ref() == Some(id))
                .map(|w| (w, Link::ToolUseId)),
            (None, Some(a), Some(b)) => windows
                .iter()
                .filter(|w| {
                    w.game
                        && w.from <= a
                        && b <= w.to
                        && turns[w.turn].calls[w.call].is_error != Some(true)
                        && (s.session.is_none() || w.session == s.session)
                })
                .min_by_key(|w| w.to - w.from)
                .map(|w| (w, Link::WallWindow)),
            _ => None,
        };
        if let Some((w, how)) = hit {
            found
                .entry((w.turn, w.call))
                .or_default()
                .push((s.seq, how));
        }
    }
    for ((t, c), v) in found {
        if let [one] = v[..] {
            turns[t].calls[c].step = Some(one);
        }
    }
}

/// Old runs whose OTLP logs are gone but whose `agent.jsonl` is there: the same turns without arguments, and an MCP tool's name only when it stepped the game.
fn claude_events(file: &Path, steps: &[Step]) -> Result<Vec<Turn>> {
    use crate::protocol::{AgentEvent, AgentKind};
    let events: Vec<AgentEvent> = crate::run::read_jsonl(file)?;
    let mut turns: Vec<Turn> = vec![];
    let mut by_id: HashMap<String, usize> = HashMap::new();
    for e in events.iter().filter(|e| e.kind == AgentKind::ModelRequest) {
        if let Some(r) = &e.request_id {
            by_id.insert(r.clone(), turns.len());
        }
        turns.push(Turn {
            role: "player".into(),
            source: "claude_otel".into(),
            parser: "agent-jsonl/1".into(),
            model_reported: e.model.clone(),
            t_wall: Some(e.t_wall.clone()),
            input_tokens: e.input_tokens,
            output_tokens: e.output_tokens,
            cache_read_tokens: e.cache_read_tokens,
            cost_micro_usd: e.cost_usd.and_then(micro_usd),
            latency_ms: e.duration_ms,
            ..Turn::default()
        });
    }
    let mut windows = vec![];
    for e in &events {
        let owner = || {
            e.request_id
                .as_ref()
                .and_then(|r| by_id.get(r).copied())
                .or_else(|| {
                    turns
                        .partition_point(|t| t.t_wall.as_deref() <= Some(e.t_wall.as_str()))
                        .checked_sub(1)
                })
        };
        match e.kind {
            // stored replies were cut at 2000 characters: a cut one is not the reply
            AgentKind::Reply
                if e.response
                    .as_ref()
                    .is_some_and(|r| r.chars().count() <= 2000) =>
            {
                if let Some(i) = owner() {
                    turns[i].reply = e.response.clone();
                }
            }
            AgentKind::ToolCall => {
                let Some(i) = owner() else {
                    bail!("{}: a tool call before any model request", file.display())
                };
                let name = e.tool_name.clone().unwrap_or_else(|| "unknown".into());
                let tool = if name == "mcp_tool" && !e.acts.is_empty() {
                    "step".to_owned()
                } else {
                    strip_mcp_prefix(&name).map(str::to_owned).unwrap_or(name)
                };
                let t = wall_ms(&e.t_wall)?;
                windows.push(Window {
                    turn: i,
                    call: turns[i].calls.len(),
                    from: t - e.duration_ms.unwrap_or(0) as i64 - SLACK_MS,
                    to: t + SLACK_MS,
                    session: Some(e.session.clone()),
                    game: matches!(tool.as_str(), "step" | "Bash"),
                });
                turns[i].calls.push(Call {
                    call_id: e.tool_use_id.clone(),
                    tool,
                    args: e.command.as_ref().map(|c| json!({"command": c})),
                    is_error: e.success.map(|s| !s),
                    ..Call::default()
                });
            }
            _ => {}
        }
    }
    link(&mut turns, &windows, steps);
    Ok(turns)
}

// ---------------------------------------------------------------- autoplay

/// One line per planner or policy call, as `autoplay` writes them: `{role, tick, t_wall, model_requested, latency_ms, reply?, usage?}`.
fn autoplay(file: &Path, steps: &[Step]) -> Result<Vec<Turn>> {
    lines(file)?
        .into_iter()
        .map(|l| {
            let role = l["role"]
                .as_str()
                .filter(|r| ["planner", "policy"].contains(r))
                .with_context(|| {
                    format!("{}: a line with no planner or policy role", file.display())
                })?;
            let tick = l["tick"].as_u64();
            let u = &l["usage"];
            Ok(Turn {
                role: role.into(),
                source: "autoplay".into(),
                parser: "autoplay/1".into(),
                model_requested: text(&l["model_requested"]),
                model_reported: text(&u["model"]),
                t_wall: text(&l["t_wall"]),
                input_tokens: u["input_tokens"].as_u64(),
                output_tokens: u["output_tokens"].as_u64(),
                cost_micro_usd: u["cost_usd"].as_f64().and_then(micro_usd),
                latency_ms: l["latency_ms"].as_u64(),
                reply: text(&l["reply"]),
                tick,
                // a decision holds its buttons from its own tick on; a goal steps nothing
                step_seq: steps
                    .iter()
                    .find(|s| role == "policy" && Some(s.before) == tick && s.after > s.before)
                    .map(|s| s.seq),
                ..Turn::default()
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/turns");

    fn step(seq: u64, before: u64, after: u64) -> Step {
        Step {
            seq,
            before,
            after,
            start: None,
            end: None,
            tool_use_id: None,
            session: None,
        }
    }

    fn tools(t: &Turn) -> Vec<(&str, Option<(u64, Link)>)> {
        t.calls.iter().map(|c| (c.tool.as_str(), c.step)).collect()
    }

    /// Recorded from Codex 0.163.0 against a scripted model (scripts/probe_codex_isolation.py), then stripped of ids and prompts.
    fn rollout(edit: impl Fn(String) -> String) -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        let text =
            std::fs::read_to_string(Path::new(FIXTURES).join("codex-rollout.jsonl")).unwrap();
        std::fs::write(d.path().join("rollout-1.jsonl"), edit(text)).unwrap();
        d
    }

    #[test]
    fn codex_calls_are_the_game_calls_its_scripts_made() {
        let steps = [step(1, 0, 10), step(2, 10, 15)];
        let d = rollout(|t| t);
        let t = codex(d.path(), "player", &steps).unwrap();
        assert_eq!(t.len(), 5, "one per model response");
        assert_eq!(tools(&t[0]), [("look", None)]);
        assert_eq!(
            tools(&t[1]),
            [
                ("step", Some((1, Link::Envelope))),
                ("step", Some((2, Link::Envelope)))
            ]
        );
        assert_eq!(
            (tools(&t[2]), t[2].calls[0].is_error),
            (vec![("step", None)], Some(true)),
            "a step that did not run has no step"
        );
        assert_eq!(
            tools(&t[3]),
            [("exec", None)],
            "a script that called no tool of ours"
        );
        assert!(
            t[3].calls[0]
                .result
                .as_ref()
                .unwrap()
                .contains("patch rejected")
        );
        assert!(t[4].calls.is_empty());
        assert_eq!(t[1].calls[0].args, Some(json!({"action": "hold right 10"})));
        assert!(
            t[1].calls[0]
                .result
                .as_ref()
                .unwrap()
                .starts_with("tick 10\nYou stand at x=20.")
        );
        assert_eq!(
            (
                t[0].model_reported.as_deref(),
                t[0].input_tokens,
                t[0].output_tokens,
                t[0].cache_read_tokens
            ),
            (Some("gpt-6-luna"), Some(100), Some(7), Some(10))
        );
        assert_eq!(
            (
                t[4].reply.as_deref(),
                t[4].cost_micro_usd,
                t[4].parser.as_str()
            ),
            (Some("done"), None, "codex-rollout/2 codex-0.163.0")
        );
        // a resumed session writes a second file that repeats the first: each response counts once
        std::fs::copy(
            d.path().join("rollout-1.jsonl"),
            d.path().join("rollout-2.jsonl"),
        )
        .unwrap();
        assert_eq!(codex(d.path(), "player", &steps).unwrap(), t);
        assert!(
            codex(d.path(), "note_writer", &steps)
                .unwrap()
                .iter()
                .all(|t| t.role == "note_writer")
        );
    }

    /// In a fast game most calls finish before the usage of their own response is written (seen in every real run).
    #[test]
    fn a_codex_call_belongs_to_the_response_whose_script_made_it() {
        let steps = [step(1, 0, 10), step(2, 10, 15)];
        let kind = |l: &str| {
            [
                "\"token_usage_record\"",
                "\"McpToolCall\"",
                "\"custom_tool_call_output\"",
            ]
            .iter()
            .position(|k| l.contains(k))
        };
        // the same records, each response's usage behind the calls it made (`last` = behind their output too)
        let late = |last: bool| {
            move |t: String| {
                let mut v: Vec<&str> = t.lines().collect();
                let mut i = 0;
                while i < v.len() {
                    let mut j = i;
                    while kind(v[j]) == Some(0)
                        && j + 1 < v.len()
                        && (kind(v[j + 1]) == Some(1) || last && kind(v[j + 1]) == Some(2))
                    {
                        v.swap(j, j + 1);
                        j += 1;
                    }
                    i = j + 1;
                }
                v.join("\n") + "\n"
            }
        };
        let plain = rollout(|t| t);
        let want = codex(plain.path(), "player", &steps).unwrap();
        for last in [false, true] {
            let d = rollout(late(last));
            assert_ne!(
                std::fs::read(d.path().join("rollout-1.jsonl")).unwrap(),
                std::fs::read(plain.path().join("rollout-1.jsonl")).unwrap()
            );
            assert_eq!(codex(d.path(), "player", &steps).unwrap(), want);
            std::fs::copy(
                d.path().join("rollout-1.jsonl"),
                d.path().join("rollout-2.jsonl"),
            )
            .unwrap();
            assert_eq!(
                codex(d.path(), "player", &steps).unwrap(),
                want,
                "a resumed session's file repeats the first"
            );
        }
        // two scripts in one response: the one that only listed the tools stays, before the calls of the other
        let list = r#"{"type":"response_item","payload":{"type":"custom_tool_call","name":"exec","input":"text(ALL_TOOLS)","call_id":"list"}}"#;
        let d = rollout(|t| {
            late(false)(t)
                .lines()
                .flat_map(|l| {
                    [
                        if l.contains("\"call_1\"") && l.contains("\"exec\"") {
                            format!("{list}\n")
                        } else {
                            String::new()
                        },
                        format!("{l}\n"),
                    ]
                })
                .collect()
        });
        assert_eq!(
            tools(&codex(d.path(), "player", &steps).unwrap()[1]),
            [
                ("exec", None),
                ("step", Some((1, Link::Envelope))),
                ("step", Some((2, Link::Envelope)))
            ]
        );
        // stopped before the usage of the second response: its steps are known all the same
        let d = rollout(|t| {
            late(true)(t)
                .lines()
                .take_while(|l| !l.contains("resp_0011"))
                .map(|l| format!("{l}\n"))
                .collect()
        });
        let t = codex(d.path(), "player", &steps).unwrap();
        assert_eq!(
            (t.len(), tools(&t[1]), t[1].input_tokens),
            (2, tools(&want[1]), None)
        );
    }

    #[test]
    fn a_codex_file_that_cannot_be_trusted_is_refused() {
        let steps = [step(1, 0, 10), step(2, 10, 15)];
        let e = |d: tempfile::TempDir, s: &[Step]| {
            format!("{:#}", codex(d.path(), "player", s).unwrap_err())
        };
        assert!(
            e(rollout(|t| t.replace("0.163.0", "0.164.0")), &steps)
                .contains("has not been tested on")
        );
        assert!(e(rollout(|t| t[..t.len() - 40].to_owned()), &steps).contains("line "));
        assert!(e(rollout(|t| t), &steps[..1]).contains("step 2, which this run did not play"));
        assert!(e(rollout(|t| t), &[step(1, 0, 10), step(2, 10, 16)]).contains("over ticks"));
        assert!(e(tempfile::tempdir().unwrap(), &steps).contains("no rollout-"));
    }

    /// Recorded from Claude Code 2.1.358 against a scripted model, then stripped of ids, machine and account attributes.
    fn otel() -> PathBuf {
        Path::new(FIXTURES).join("claude-otel.jsonl")
    }

    #[test]
    fn claude_turns_join_to_steps_by_the_call_id() {
        let steps: Vec<Step> = [(1, "toolu_0003"), (2, "toolu_0004"), (3, "toolu_0006")]
            .map(|(n, id)| Step {
                tool_use_id: Some(id.into()),
                ..step(n, n, n + 1)
            })
            .into();
        let t = claude(
            &otel(),
            "player",
            &BTreeSet::from(["session-1".into()]),
            &steps,
        )
        .unwrap();
        let by = |n| Some((n, Link::ToolUseId));
        assert_eq!(
            t.iter().map(tools).collect::<Vec<_>>(),
            [
                vec![("look", None), ("step", by(1))],
                vec![("step", by(2)), ("step", by(3))],
                vec![("step", None)],
                vec![]
            ]
        );
        assert_eq!(
            t.iter()
                .map(|t| t.reply.as_deref().unwrap())
                .collect::<Vec<_>>(),
            ["I look, then go right.", "", "bad one", "All done."],
            "a reply that was only calls is empty, not unknown"
        );
        assert_eq!(
            (t[2].calls[0].is_error, &t[2].calls[0].args),
            (Some(true), &Some(json!({"action": "nonsense zz"})))
        );
        assert_eq!(
            (
                t[0].input_tokens,
                t[0].output_tokens,
                t[0].cost_micro_usd,
                t[0].latency_ms
            ),
            (Some(100), Some(20), Some(20), Some(14))
        );
        assert_eq!(
            (t[0].model_reported.as_deref(), t[0].parser.as_str()),
            (
                Some("claude-haiku-5-5"),
                "claude-otel/1 claude-code-2.1.358"
            )
        );
        assert!(
            claude(
                &otel(),
                "player",
                &BTreeSet::from(["another".into()]),
                &steps
            )
            .unwrap()
            .is_empty()
        );
    }

    #[test]
    fn claude_steps_without_a_call_id_join_by_wall_time() {
        let at = |t: &str| Some(wall_ms(t).unwrap());
        let mut s = Step {
            start: at("2026-12-28T14:34:40.501Z"),
            end: at("2026-12-28T14:34:40.503Z"),
            ..step(1, 0, 10)
        };
        let t = claude(
            &otel(),
            "player",
            &BTreeSet::new(),
            std::slice::from_ref(&s),
        )
        .unwrap();
        let linked: Vec<_> = t
            .iter()
            .flat_map(|t| &t.calls)
            .filter_map(|c| c.step)
            .collect();
        assert_eq!(linked, [(1, Link::WallWindow)]);
        s.start = at("2026-12-28T14:30:00.000Z");
        let t = claude(&otel(), "player", &BTreeSet::new(), &[s]).unwrap();
        assert!(t.iter().flat_map(|t| &t.calls).all(|c| c.step.is_none()));
    }

    #[test]
    fn with_reply_capture_off_no_claude_reply_is_known() {
        let d = tempfile::tempdir().unwrap();
        let text = std::fs::read_to_string(otel()).unwrap();
        let text = ["I look, then go right.", "bad one", "All done."]
            .iter()
            .fold(text, |t, r| t.replace(r, "<REDACTED>"));
        std::fs::write(d.path().join("o.jsonl"), &text).unwrap();
        let t = claude(&d.path().join("o.jsonl"), "player", &BTreeSet::new(), &[]).unwrap();
        assert!(t.len() == 4 && t.iter().all(|t| t.reply.is_none()));
        std::fs::write(d.path().join("o.jsonl"), &text[..text.len() / 2]).unwrap();
        assert!(
            claude(&d.path().join("o.jsonl"), "player", &BTreeSet::new(), &[]).is_err(),
            "a cut file is not a partial result"
        );
    }
}
