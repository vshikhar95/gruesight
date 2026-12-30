//! What the api reads from the workspace database, read-only (`store::open_ro`): a base-layer run's steps and
//! observations (`run.timeline` groups, hux §2.3), its model turns, and a sealed experiment's rows (`studies`). Never
//! `steps.invocation_json` (it holds home paths). A failure is a path-free warning string, never an error:
//! the caller shows the file-derived view with the warning beside it.

use super::envelope::strip_paths;
use super::ids::RunRef;
use crate::store::turns::{self, Turn};
use rusqlite::{Connection, OptionalExtension, params};
use std::path::Path;

#[derive(Debug, Clone)]
pub struct Step {
    pub seq: u64,
    pub action: String,
    pub tick_before: u64,
    pub tick_after: u64,
    pub wall_start: Option<String>,
    pub wall_end: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Obs {
    pub n: u64,
    pub step_seq: Option<u64>,
    pub tick: u64,
    pub text: String,
    pub sha256: String,
}

#[derive(Debug, Clone, Default)]
pub struct StoredRun {
    pub steps: Vec<Step>,
    /// The observation each step returned, joined on `step_seq` (never on tick: a look and a step can share one).
    pub obs: Vec<Option<Obs>>,
    /// Looks (`step_seq` NULL) in `n` order, after the step whose observation precedes them.
    pub looks: Vec<Vec<Obs>>,
    /// Looks before any step.
    pub start: Vec<Obs>,
    /// What the run's models said and did; empty for a run whose turns were never stored (`turns ingest`).
    pub turns: Vec<Turn>,
}

/// The workspace database for a game's runs folder, read-only, or why not (path-free).
pub fn open(runs_dir: &Path) -> Result<(Connection, String), String> {
    let ws = crate::store::workspace_for(runs_dir).map_err(|e| strip_paths(&format!("{e:#}")))?;
    let name = ws
        .file_name()
        .map_or(String::new(), |n| n.to_string_lossy().into_owned());
    crate::store::open_ro(&ws)
        .map(|c| (c, name))
        .map_err(|e| strip_paths(&format!("{e:#}")))
}

/// `None` for a run with no `run.id` (a file-only run). Otherwise its rows, or the warning that explains why
/// they are missing: a run with a `run.id` is never silently shown from its files.
pub fn run(run: &RunRef) -> Option<Result<StoredRun, String>> {
    let id = match crate::store::runs::read_run_id(&run.dir) {
        Ok(None) => return None,
        Ok(Some(id)) => id,
        Err(e) => return Some(Err(strip_paths(&format!("run.id: {e:#}")))),
    };
    let name = run.name.clone();
    let missing =
        |ws: &str| format!("run {id} not found in workspace {ws}; set PLAYTRACE_WORKSPACE");
    Some(match open(&run.game.runs_dir) {
        Err(e) => Err(format!(
            "run {id}: workspace database unavailable ({e}); set PLAYTRACE_WORKSPACE"
        )),
        Ok((c, ws)) => match rows(&c, &id) {
            Ok(Some(_)) if label(&c, &id).as_deref() != Some(name.as_str()) => Err(format!(
                "run {id} in workspace {ws} belongs to another run folder (its label is not {name}); the run.id file was copied or the workspace is the wrong one"
            )),
            Ok(Some(r)) => Ok(r),
            Ok(None) => Err(missing(&ws)),
            Err(e) => Err(strip_paths(&format!("run {id}: {e}"))),
        },
    })
}

/// `runs.label`: the run folder's name, which the store sets at creation.
fn label(c: &Connection, id: &str) -> Option<String> {
    c.query_row("SELECT label FROM runs WHERE id = ?1", [id], |r| r.get(0))
        .ok()
        .flatten()
}

fn rows(c: &Connection, id: &str) -> rusqlite::Result<Option<StoredRun>> {
    if c.query_row("SELECT 1 FROM runs WHERE id = ?1", [id], |_| Ok(()))
        .optional()?
        .is_none()
    {
        return Ok(None);
    }
    let steps: Vec<Step> = c
        .prepare("SELECT seq, action, tick_before, tick_after, wall_start, wall_end FROM steps WHERE run_id = ?1 ORDER BY seq")?
        .query_map(params![id], |r| Ok(Step { seq: r.get(0)?, action: r.get(1)?, tick_before: r.get(2)?, tick_after: r.get(3)?, wall_start: r.get(4)?, wall_end: r.get(5)? }))?
        .collect::<rusqlite::Result<_>>()?;
    let obs: Vec<Obs> = c
        .prepare(
            "SELECT n, step_seq, tick, text, sha256 FROM observations WHERE run_id = ?1 ORDER BY n",
        )?
        .query_map(params![id], |r| {
            Ok(Obs {
                n: r.get(0)?,
                step_seq: r.get(1)?,
                tick: r.get(2)?,
                text: r.get(3)?,
                sha256: r.get(4)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    let mut out = StoredRun {
        turns: turns::read(c, id)?,
        obs: vec![None; steps.len()],
        looks: vec![vec![]; steps.len()],
        ..Default::default()
    };
    let mut cur: Option<usize> = None;
    for o in obs {
        match o.step_seq {
            Some(s) => {
                cur = steps.iter().position(|st| st.seq == s);
                if let Some(i) = cur {
                    out.obs[i] = Some(o);
                }
            }
            None => match cur {
                Some(i) => out.looks[i].push(o),
                None => out.start.push(o),
            },
        }
    }
    out.steps = steps;
    Ok(Some(out))
}
