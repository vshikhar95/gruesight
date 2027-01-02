//! Export format 2: the files beside the five run files that say who played, with what, what they were shown
//! and what was refused. The run files and `run_sha256` are unchanged (`export.rs`).
//!
//! No file here holds a wall-clock time, a command line or a path of this machine of gruesight's own making.
//! What the player typed and was shown is kept as it was.
//!
//! An empty file, or a step with a null session, means not recorded, never a default.

use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

pub const SESSIONS: &str = "sessions.jsonl";
pub const TEXTS: &str = "texts.jsonl";
pub const OBSERVATIONS: &str = "observations.jsonl";
pub const CALLS: &str = "calls.jsonl";
pub const SKILLS: &str = "skills.jsonl";
pub const NOTES: &str = "notes.jsonl";
pub const MANIFEST: &str = "export.json";
pub const FORMAT: u64 = 2;

type Files = Vec<(&'static str, Vec<u8>)>;

fn lines(rows: &[Value]) -> Result<Vec<u8>> {
    let mut buf = vec![];
    for r in rows {
        serde_json::to_writer(&mut buf, r)?;
        buf.push(b'\n');
    }
    Ok(buf)
}

fn parsed(text: Option<String>) -> Result<Value> {
    Ok(text
        .map(|t| serde_json::from_str(&t))
        .transpose()
        .context("a stored JSON column does not parse")?
        .unwrap_or(Value::Null))
}

fn rows(
    c: &Connection,
    sql: &str,
    run: &str,
    f: impl FnMut(&rusqlite::Row) -> rusqlite::Result<Value>,
) -> Result<Vec<Value>> {
    Ok(c.prepare(sql)?
        .query_map([run], f)?
        .collect::<rusqlite::Result<_>>()?)
}

fn sessions(c: &Connection, run: &str) -> Result<(Vec<Value>, Vec<Value>)> {
    let mut out = vec![];
    let mut named = BTreeSet::new();
    let mut q = c.prepare(
        "SELECT n, kind, identity_json FROM player_sessions WHERE run_id = ?1 ORDER BY n",
    )?;
    let mut found = q.query([run])?;
    while let Some(r) = found.next()? {
        let n: u64 = r.get(0)?;
        let kind: String = r.get(1)?;
        let identity = parsed(r.get(2)?)?;
        if let Some(prompts) = identity["prompts"].as_object() {
            named.extend(
                prompts
                    .values()
                    .filter_map(|v| v.as_str().map(str::to_owned)),
            );
        }
        let mut ends = c.prepare(
            "SELECT reason, detail_json FROM session_ends WHERE run_id = ?1 AND session = ?2 ORDER BY id",
        )?;
        let ends = ends
            .query_map((run, n), |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
            })?
            .map(|row| {
                let (reason, detail) = row?;
                Ok(json!({"reason": reason, "detail": parsed(detail)?}))
            })
            .collect::<Result<Vec<_>>>()?;
        out.push(json!({"session": n, "kind": kind, "identity": identity, "ends": ends}));
    }
    let mut texts = vec![];
    for sha in named {
        if let Some(body) = c
            .query_row("SELECT body FROM texts WHERE sha256 = ?1", [&sha], |r| {
                r.get::<_, String>(0)
            })
            .optional()?
        {
            texts.push(json!({"sha256": sha, "text": body}));
        }
    }
    Ok((out, texts))
}

/// Every step with the session that made it, then the calls that ran nothing.
fn calls(c: &Connection, run: &str) -> Result<Vec<Value>> {
    let mut out = rows(
        c,
        "SELECT s.seq, x.session, s.dropped_inputs FROM steps s
         LEFT JOIN step_sessions x ON x.run_id = s.run_id AND x.seq = s.seq
         WHERE s.run_id = ?1 ORDER BY s.seq",
        run,
        |r| {
            Ok(
                json!({"type": "step", "seq": r.get::<_, u64>(0)?, "session": r.get::<_, Option<u64>>(1)?, "dropped_inputs": r.get::<_, u64>(2)?}),
            )
        },
    )?;
    out.extend(rows(
        c,
        "SELECT after_seq, session, text, reason FROM refused_calls WHERE run_id = ?1 ORDER BY id",
        run,
        |r| {
            Ok(json!({"type": "refused", "after_seq": r.get::<_, u64>(0)?, "session": r.get::<_, Option<u64>>(1)?, "text": r.get::<_, String>(2)?, "reason": r.get::<_, String>(3)?}))
        },
    )?);
    Ok(out)
}

fn skills(c: &Connection, run: &str) -> Result<Vec<Value>> {
    let mut q = c.prepare(
        "SELECT step_seq, idx, session, typed, skill, args_json, targets_json, tick_start, tick_end, result, reason, controller_sha256
         FROM skill_calls WHERE run_id = ?1 ORDER BY id",
    )?;
    let mut found = q.query([run])?;
    let mut out = vec![];
    while let Some(r) = found.next()? {
        out.push(json!({
            "step": r.get::<_, Option<u64>>(0)?, "index": r.get::<_, u64>(1)?, "session": r.get::<_, Option<u64>>(2)?,
            "typed": r.get::<_, String>(3)?, "skill": r.get::<_, String>(4)?,
            "args": parsed(r.get(5)?)?, "targets": parsed(r.get(6)?)?,
            "tick_start": r.get::<_, Option<u64>>(7)?, "tick_end": r.get::<_, Option<u64>>(8)?,
            "result": r.get::<_, String>(9)?, "reason": r.get::<_, Option<String>>(10)?,
            "controller_sha256": r.get::<_, Option<String>>(11)?,
        }));
    }
    Ok(out)
}

/// The notes whose evidence is this run, without the time they were written. A note names its run by the run
/// folder's name (`runs.label`), not by the row's id.
fn notes(c: &Connection, run: &str) -> Result<Vec<Value>> {
    let found = c
        .prepare(
            "SELECT entry_json FROM notebook_entries e
             WHERE EXISTS (SELECT 1 FROM json_each(e.entry_json, '$.evidence') j, runs r
                           WHERE r.id = ?1 AND json_extract(j.value, '$.run') IN (r.id, r.label))
             ORDER BY name, generation, seq",
        )?
        .query_map([run], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    found
        .into_iter()
        .map(|t| {
            let mut v: Map<String, Value> =
                serde_json::from_str(&t).context("a note is not JSON")?;
            v.remove("created");
            Ok(Value::Object(v))
        })
        .collect()
}

/// The record files of the run, without the manifest.
pub(super) fn files(c: &Connection, run: &str) -> Result<Files> {
    let (sessions, texts) = sessions(c, run)?;
    let observations = rows(
        c,
        "SELECT n, step_seq, tick, sha256, view_format, text FROM observations WHERE run_id = ?1 ORDER BY n",
        run,
        |r| {
            Ok(
                json!({"n": r.get::<_, u64>(0)?, "step": r.get::<_, Option<u64>>(1)?, "tick": r.get::<_, u64>(2)?, "sha256": r.get::<_, String>(3)?, "view_format": r.get::<_, Option<String>>(4)?, "text": r.get::<_, String>(5)?}),
            )
        },
    )?;
    Ok(vec![
        (SESSIONS, lines(&sessions)?),
        (TEXTS, lines(&texts)?),
        (OBSERVATIONS, lines(&observations)?),
        (CALLS, lines(&calls(c, run)?)?),
        (SKILLS, lines(&skills(c, run)?)?),
        (NOTES, lines(&notes(c, run)?)?),
    ])
}

/// `export.json`: the format, each file's hash, and `record_sha256` over all of them by the rule of
/// `run_sha256` (name, newline, length, newline, bytes).
pub(super) fn manifest(
    c: &Connection,
    run: &str,
    run_sha256: &str,
    files: &[(&'static str, Vec<u8>)],
) -> Result<Vec<u8>> {
    let mut all = Sha256::new();
    let hex = |d: &[u8]| d.iter().map(|b| format!("{b:02x}")).collect::<String>();
    let list: Vec<Value> = files
        .iter()
        .map(|(name, bytes)| {
            all.update(format!("{name}\n{}\n", bytes.len()).as_bytes());
            all.update(bytes);
            json!({"name": name, "bytes": bytes.len(), "sha256": crate::notebook::sha_hex(bytes)})
        })
        .collect();
    let fork_seq: u64 = c.query_row("SELECT fork_seq FROM runs WHERE id = ?1", [run], |r| {
        r.get(0)
    })?;
    let mut out = json!({
        "format": FORMAT,
        "run_sha256": run_sha256,
        "record_sha256": hex(&all.finalize()),
        "files": list,
    });
    // notes name their run by its folder's name: when another run has the same name, its notes are in the file too
    let namesakes: u64 = c.query_row(
        "SELECT count(*) FROM runs a JOIN runs b ON b.label = a.label AND b.id <> a.id WHERE a.id = ?1",
        [run],
        |r| r.get(0),
    )?;
    if namesakes > 0 {
        out["notes_may_include_other_runs"] = json!(true);
    }
    if fork_seq > 0 {
        // a fork has its parent's steps and sessions, and no observation of them
        out["inherited_steps"] = json!(fork_seq);
    }
    let mut bytes = serde_json::to_vec(&out)?;
    bytes.push(b'\n');
    Ok(bytes)
}
