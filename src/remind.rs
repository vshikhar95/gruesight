use crate::player_text;
use crate::store::runs::{EndReason, RunRow, read_run};
use anyhow::{Context, Result};
use serde_json::json;
use std::io::Write;
use std::path::Path;

const REMINDERS_FILE: &str = "reminders.jsonl";

pub enum Reminder {
    Say(String),
    Stuck,
    None,
}

fn has_end(r: &RunRow) -> bool {
    r.ends.goal.is_some() || r.ends.tick_budget.is_some() || r.step_budget.is_some()
}

fn text(r: &RunRow) -> String {
    let acts = r.head_seq.saturating_sub(r.fork_seq);
    if acts == 0 {
        return player_text::NUDGE.into();
    }
    let mut why: Vec<String> = vec![];
    if r.ends.goal.is_some() {
        why.push(
            player_text::fill(player_text::REMIND_GOAL, &[])
                .as_str()
                .to_owned(),
        );
    }
    if r.budget_shown != "hidden" {
        let knobs = player_text::Knobs::of(r.clone());
        why.extend(r.step_budget.map(|b| {
            player_text::fill(
                player_text::REMIND_STEPS,
                &[("left", &b.saturating_sub(acts).to_string())],
            )
            .as_str()
            .to_owned()
        }));
        why.extend(knobs.ticks_left(r.tick).map(|t| {
            player_text::fill(player_text::REMIND_TICKS, &[("left", &t.to_string())])
                .as_str()
                .to_owned()
        }));
    }
    let why = if why.is_empty() {
        String::new()
    } else {
        format!(": {}", why.join(", "))
    };
    player_text::fill(player_text::CONTINUE, &[("why", &why)])
        .as_str()
        .to_owned()
}

pub fn remind(run: &Path) -> Result<Reminder> {
    let r = {
        let (conn, id) = crate::workspace::open_by_arg(&run.to_string_lossy())?;
        read_run(&conn, &id)?.with_context(|| format!("no such run {id}"))?
    };
    let (on, max) = crate::settings::resume_settings(run)?;
    if r.closed || !on || !has_end(&r) {
        return Ok(Reminder::None);
    }
    let path = run.join(REMINDERS_FILE);
    let before = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e).with_context(|| path.display().to_string()),
    };
    let same = |l: &&str| {
        serde_json::from_str::<serde_json::Value>(l)
            .is_ok_and(|v| v["seq"].as_u64() == Some(r.head_seq))
    };
    if before.lines().rev().take_while(same).count() as u64 >= max {
        match crate::daemon::close(run, None, EndReason::PlayerStuck) {
            Some(done) => done,
            None => crate::workspace::close_command(run, None, EndReason::PlayerStuck),
        }?;
        return Ok(Reminder::Stuck);
    }
    let text = text(&r);
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .with_context(|| path.display().to_string())?;
    writeln!(
        f,
        "{}",
        json!({"seq": r.head_seq, "text": text, "t_wall": humantime::format_rfc3339_millis(std::time::SystemTime::now()).to_string()})
    )?;
    Ok(Reminder::Say(text))
}

pub fn print(run: &Path, hook: bool) -> Result<()> {
    if let Reminder::Say(t) = remind(run)? {
        println!(
            "{}",
            if hook {
                json!({"decision": "block", "reason": t}).to_string()
            } else {
                t
            }
        );
    }
    Ok(())
}
