//! Player sessions, refused calls and skill calls: the rows that say who made a run's steps. They are only
//! ever added (the schema's triggers refuse anything else).

use super::write_tx;
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, Transaction, params};

/// One call of a skill. `skill_calls` holds it beside the step it ran in.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SkillCall {
    /// The text as the player typed it.
    pub typed: String,
    pub skill: String,
    pub args_json: String,
    /// What the names in the call resolved to.
    pub targets_json: Option<String>,
    /// `None` for a refused call, which ran no tick.
    pub ticks: Option<(u64, u64)>,
    pub result: String,
    pub reason: Option<String>,
    pub controller_sha256: Option<String>,
}

/// A session to open: its kind, its identity as canonical JSON, and the texts the identity names by hash.
pub struct NewSession<'a> {
    pub kind: &'a str,
    pub identity_json: &'a str,
    pub texts: &'a [&'a str],
    /// Continue the run's latest session when it has this identity (one-shot calls, which are one process each).
    pub reuse: bool,
}

/// The session's number on the run: a new row, or with `reuse` the latest one when the identity is the same.
pub fn open_session(c: &mut Connection, run: &str, s: &NewSession) -> Result<u64> {
    let sha = crate::notebook::sha_hex(s.identity_json.as_bytes());
    write_tx(c, |tx| {
        let last: Option<(u64, String)> = tx
            .query_row(
                "SELECT n, identity_sha256 FROM player_sessions WHERE run_id = ?1 ORDER BY n DESC LIMIT 1",
                [run],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if let Some((n, have)) = &last
            && s.reuse
            && *have == sha
        {
            return Ok(*n);
        }
        for body in s.texts {
            tx.execute(
                "INSERT INTO texts (sha256, body) SELECT ?1, ?2 WHERE NOT EXISTS (SELECT 1 FROM texts WHERE sha256 = ?1)",
                params![crate::notebook::sha_hex(body.as_bytes()), body],
            )?;
        }
        let n = last.map_or(1, |(n, _)| n + 1);
        tx.execute(
            "INSERT INTO player_sessions (run_id, n, kind, identity_json, identity_sha256) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![run, n, s.kind, s.identity_json, sha],
        )?;
        Ok(n)
    })
}

pub fn end_session(
    c: &mut Connection,
    run: &str,
    session: u64,
    reason: &str,
    detail_json: Option<&str>,
) -> Result<()> {
    write_tx(c, |tx| {
        tx.execute(
            "INSERT INTO session_ends (run_id, session, reason, detail_json) VALUES (?1, ?2, ?3, ?4)",
            params![run, session, reason, detail_json],
        )?;
        Ok(())
    })
}

/// A call that ran nothing. `after_seq` is read here: the run's last committed step. One statement, so it needs
/// no transaction of its own.
pub fn refused_call(
    c: &Connection,
    run: &str,
    session: Option<u64>,
    text: &str,
    reason: &str,
) -> Result<()> {
    c.execute(
        "INSERT INTO refused_calls (run_id, session, after_seq, text, reason) SELECT id, ?2, head_seq, ?3, ?4 FROM runs WHERE id = ?1",
        params![run, session, text, reason],
    )?;
    Ok(())
}

pub(super) fn insert_skill_call(
    tx: &Transaction,
    run: &str,
    step_seq: Option<u64>,
    idx: u64,
    session: Option<u64>,
    s: &SkillCall,
) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO skill_calls (run_id, step_seq, idx, session, typed, skill, args_json, targets_json, tick_start, tick_end, result, reason, controller_sha256)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
        params![run, step_seq, idx, session, s.typed, s.skill, s.args_json, s.targets_json, s.ticks.map(|t| t.0), s.ticks.map(|t| t.1), s.result, s.reason, s.controller_sha256],
    )?;
    Ok(())
}

/// A skill call that ran nothing and made no step: an unknown skill, a missing target, a stop before its
/// first input.
#[allow(dead_code)] // the first skill is `do` (issue 51)
pub fn refused_skill_call(
    c: &mut Connection,
    run: &str,
    session: Option<u64>,
    call: &SkillCall,
) -> Result<()> {
    write_tx(c, |tx| {
        Ok(insert_skill_call(tx, run, None, 0, session, call)?)
    })
}

/// A fork keeps who made the steps it inherits: the parent's sessions up to the latest of them, and their steps.
pub(super) fn copy_for_fork(
    tx: &Transaction,
    parent: &str,
    child: &str,
    kept: u64,
) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO player_sessions (run_id, n, kind, identity_json, identity_sha256, started_at)
         SELECT ?1, n, kind, identity_json, identity_sha256, started_at FROM player_sessions
         WHERE run_id = ?2 AND n <= (SELECT coalesce(max(session), 0) FROM step_sessions WHERE run_id = ?2 AND seq <= ?3)",
        params![child, parent, kept],
    )?;
    tx.execute(
        "INSERT INTO step_sessions (run_id, seq, session) SELECT ?1, seq, session FROM step_sessions WHERE run_id = ?2 AND seq <= ?3",
        params![child, parent, kept],
    )?;
    tx.execute(
        "INSERT INTO skill_calls (run_id, step_seq, idx, session, typed, skill, args_json, targets_json, tick_start, tick_end, result, reason, controller_sha256)
         SELECT ?1, step_seq, idx, session, typed, skill, args_json, targets_json, tick_start, tick_end, result, reason, controller_sha256 FROM skill_calls
         WHERE run_id = ?2 AND step_seq <= ?3 ORDER BY id",
        params![child, parent, kept],
    )?;
    Ok(())
}
