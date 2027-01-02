//! Every setting a run resolved to, as one value: what was actually in force, whatever file or flag it came
//! from. Two runs that differ in what a player could do or read differ here. The goal, loss and budgets are
//! the run row's; the rest is the header's and the config copy's, with each default filled in.

use crate::protocol::{MemWrite, Mode, NoteFilter, Who, Window};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResolvedSettings {
    pub goal: Option<String>,
    pub goal_text: Option<String>,
    pub lose: Option<String>,
    pub tick_budget: Option<u64>,
    pub step_budget: Option<u64>,
    pub turn_cap: Option<u64>,
    pub note_limit: u64,
    pub budget_shown: String,
    pub claims_told: bool,
    pub mode: Mode,
    pub strict: bool,
    pub facts: Vec<String>,
    pub experience_window: Window,
    pub memory_read: bool,
    pub memory_write: MemWrite,
    pub notes_shown: usize,
    /// The notebook the run fixes: relative to the runs folder as configured, or to the workspace. `None` is
    /// the game's own notebook.
    pub notebook: Option<String>,
    /// Which notes of that notebook a player is shown.
    pub note_filter: Option<NoteFilter>,
    pub preset: Option<String>,
    /// The models the run declares: who plays and who writes notes.
    pub who: Option<Who>,
    /// The hash of the told lines the run was given in place of the adapter's.
    pub told_override_sha256: Option<String>,
    /// `mcp`, `cli`, `tool_loop` or `none`.
    pub transport: String,
    pub step_deadline_secs: u64,
    pub rebuild_secs: u64,
    pub told_placement: String,
    pub why: bool,
    pub history_steps: Option<usize>,
    /// `picture` or `text`.
    pub sees: String,
    pub continue_until_budget: bool,
    pub max_resumes: u64,
    pub config_sha256: Option<String>,
    pub lexicon_sha256: Option<String>,
}

/// The resolved settings of the run in `dir`.
pub fn resolved_settings(dir: &Path, game: Option<&Path>) -> Result<ResolvedSettings> {
    let (workspace, id) = crate::workspace::locate(dir, game)?;
    let row = crate::store::runs::read_run(&crate::store::open(&workspace)?, &id)?
        .with_context(|| format!("no such run {id}"))?;
    let header = crate::settings::header_of(dir)
        .with_context(|| format!("{}: no run header", dir.display()))?;
    let s = crate::settings::RunSettings::of(&header);
    let play = crate::settings::play_settings(dir)?;
    let (continue_until_budget, max_resumes) = crate::settings::resume_settings(dir)?;
    let (step_deadline_secs, rebuild_secs) = crate::settings::daemon_timing(dir);
    Ok(ResolvedSettings {
        goal: row.ends.goal,
        goal_text: row.ends.goal_text,
        lose: row.ends.lose,
        tick_budget: row.ends.tick_budget,
        step_budget: row.step_budget,
        turn_cap: row.turn_cap,
        note_limit: row.note_limit,
        budget_shown: row.budget_shown,
        claims_told: row.claims_told,
        mode: s.mode,
        strict: s.strict,
        facts: s.facts.names(),
        experience_window: s.window,
        memory_read: s.read,
        memory_write: s.write,
        notes_shown: s.shown,
        notebook: s
            .notebook
            .as_deref()
            .map(|n| portable(&workspace, Path::new(n))),
        note_filter: s.filter,
        preset: header.preset.clone(),
        who: header.who.clone(),
        told_override_sha256: header
            .told_override
            .as_ref()
            .map(|t| serde_json::to_vec(t).map(|b| crate::notebook::sha_hex(&b)))
            .transpose()?,
        transport: row.transport,
        step_deadline_secs,
        rebuild_secs,
        told_placement: play.told_placement,
        why: play.why,
        history_steps: play.history_steps,
        sees: if play.picture { "picture" } else { "text" }.into(),
        continue_until_budget,
        max_resumes,
        config_sha256: header.config.as_ref().map(|c| c.sha256.clone()),
        lexicon_sha256: s.lexicon,
    })
}

/// A notebook's name without this machine's folders: a relative path as it is, an absolute one from the
/// workspace, else the file's own name.
fn portable(workspace: &Path, notebook: &Path) -> String {
    let short = match notebook.strip_prefix(workspace) {
        Ok(inside) => inside,
        Err(_) if notebook.is_relative() => notebook,
        Err(_) => Path::new(notebook.file_name().unwrap_or_default()),
    };
    short.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::real_run::{fresh, game};

    #[test]
    fn a_notebook_name_keeps_its_folder_inside_the_workspace_and_no_other_path() {
        let ws = Path::new("/home/u/ws");
        let name = |p: &str| portable(ws, Path::new(p));
        assert_eq!(
            name("/home/u/ws/experiments/g/e/n.jsonl"),
            "experiments/g/e/n.jsonl"
        );
        assert_eq!(name("arm-a.jsonl"), "arm-a.jsonl");
        assert_eq!(name("/elsewhere/private/n.jsonl"), "n.jsonl");
    }

    #[test]
    fn a_run_made_with_no_settings_resolves_to_every_default() {
        let root = tempfile::tempdir().unwrap();
        let dir = fresh(&game(&root.path().join("game")));
        let r = resolved_settings(&dir, None).unwrap();
        assert_eq!((r.goal, r.lose, r.tick_budget), (None, None, None));
        assert_eq!(r.note_limit, crate::settings::DEFAULT_NOTE_LIMIT);
        assert_eq!(r.told_placement, "help");
        assert_eq!((r.history_steps, r.sees.as_str()), (None, "text"));
    }
}
