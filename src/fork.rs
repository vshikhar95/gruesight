//! `playtrace fork`: a new, open run holding a parent run up to one tick.

use crate::autoplay::CONFIG;
use crate::config::Game;
use crate::protocol::*;
use crate::run::{Run, new_run_dir};
use crate::run_store::Acquire;
use crate::store::runs;
use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// Cut `parent` at `at` into a new run dir (`out`, else a sibling of the parent) and return it.
///
/// The child is a new run row made by `store::runs::fork_run` in one read-and-write transaction on the
/// parent's rows (no run lock: the parent is only read); its directory is then written by the projection
/// writer, plus the sidecar files a run carries (config, lexicon, snapshot, autoplay config). `run_end` is
/// never inherited, so the fork is open for `act`/`autoplay`. The header's `agent` is the forking process's
/// (env), or absent: never the parent's. The child is acquired and replayed (hashes and events verified) before
/// it is returned, and the hash at the cut tick, which the store cannot compute, is stored by that engine.
pub fn fork(
    parent: &Path,
    at: u64,
    out: Option<&Path>,
    game: Option<&Path>,
    edit: Option<&crate::settings::ForkEdit>,
) -> Result<PathBuf> {
    let parent = std::path::absolute(parent)?;
    let live = Game::for_run_live(&parent, game)?;
    let (game_dir, runs_dir) = (live.dir.clone(), live.runs_dir());
    let workspace = crate::store::workspace_for(&runs_dir)?;
    let (mut conn, row) = crate::run_store::open_stored(&parent, &workspace)?;
    if at > row.tick {
        bail!(
            "--at {at} is past the end of {} (it has {} ticks)",
            parent.display(),
            row.tick
        );
    }
    let mut header: Header = serde_json::from_str(&runs::read_header_json(&conn, &row.id)?)
        .with_context(|| format!("{}: the run's header", parent.display()))?;
    let name = parent
        .file_name()
        .map_or("run".into(), |n| n.to_string_lossy().into_owned());

    header.agent = crate::run::agent_ref(); // the forking process's session, never the parent's
    header.parent = Some(ParentRef {
        run: name.clone(),
        tick: at,
    });
    // run settings flags apply to the child before its header is kept (spec 0, 1.2)
    let copies = edit
        .map(|e| crate::settings::apply_fork(&mut header, e, &runs_dir))
        .transpose()?
        .unwrap_or_default();

    let dir = match out {
        Some(o) => {
            if o.exists() {
                bail!("{} already exists", o.display());
            }
            std::fs::create_dir_all(o)?;
            std::path::absolute(o)?
        }
        None => new_run_dir(
            parent.parent().context("the run has no parent directory")?,
            &format!("{name}-fork{at}"),
        )?,
    };
    let mut child: Option<String> = None;
    let made = (|| -> Result<()> {
        let mut new = runs::new_run_like(&conn, &row.id)?;
        new.header_json = serde_json::to_string(&header)?;
        new.label = dir.file_name().map(|n| n.to_string_lossy().into_owned());
        // the child's budget and settings are the parent's, with the fork's own config laid over them
        let cfg = crate::settings::StoreCfg {
            goal: new.ends.goal.clone(),
            goal_text: new.ends.goal_text.clone(),
            lose: new.ends.lose.clone(),
            tick_budget: new.ends.tick_budget,
            step_budget: new.step_budget,
            turn_cap: new.turn_cap,
            note_limit: Some(new.note_limit),
            budget_shown: Some(new.budget_shown.clone()),
            claims_told: Some(new.claims_told),
            transport: Some(new.transport.clone()),
            ..Default::default()
        }
        .over(&copies.store);
        new.ends = runs::Ends {
            goal: cfg.goal,
            goal_text: cfg.goal_text,
            lose: cfg.lose,
            tick_budget: cfg.tick_budget,
        };
        (new.step_budget, new.turn_cap, new.note_limit) = (
            cfg.step_budget,
            cfg.turn_cap,
            cfg.note_limit.unwrap_or(new.note_limit),
        );
        (new.budget_shown, new.claims_told, new.transport) = (
            cfg.budget_shown.unwrap_or(new.budget_shown),
            cfg.claims_told.unwrap_or(new.claims_told),
            cfg.transport.unwrap_or(new.transport),
        );
        let id = runs::fork_run(&mut conn, &row.id, at, &new)?;
        child = Some(id.clone());
        runs::write_run_id(&dir, &id)?;
        copy_sidecars(&parent, &dir, &header, at, copies)?;
        // Take the child like any run (lock, projection, replay: the fork must replay), then store the hash at
        // the cut, which only an engine can make.
        let how = Acquire {
            wait: Some(crate::run_store::LOCK_WAIT),
            strict_tail: false,
        };
        let mut run = Run::acquire_with(&dir, Some(&game_dir), how)
            .with_context(|| format!("the fork at tick {at} does not replay"))?;
        run.record_head_hash()?;
        run.finish(false)
    })();
    if made.is_err() {
        let _ = std::fs::remove_dir_all(&dir);
        if let Some(id) = child {
            let _ =
                crate::store::commit::close_run(&mut conn, &id, runs::EndReason::ClosedByHarness); // no orphan stays open
        }
    }
    made.map(|()| dir)
}

/// The files a run carries beside the projection: its snapshot, config, lexicon and autoplay config.
pub(crate) fn copy_sidecars(
    parent: &Path,
    dir: &Path,
    header: &Header,
    at: u64,
    copies: crate::settings::ForkCopies,
) -> Result<()> {
    if let Some(snap) = header.build.as_ref().and_then(|b| b.snapshot.as_ref()) {
        crate::pin::copy_dir(&parent.join(snap), &dir.join(snap))?;
    }
    // the run config travels with the fork: the new one, else the parent's
    let config_copy = copies.config.or_else(|| {
        header
            .config
            .as_ref()
            .and_then(|_| std::fs::read(parent.join(crate::settings::CONFIG_COPY)).ok())
    });
    if let Some(raw) = config_copy {
        std::fs::write(dir.join(crate::settings::CONFIG_COPY), raw)?;
    }
    // so does the lexicon (inherited unless the fork names another)
    let lexicon_copy = copies.lexicon.or_else(|| {
        header
            .lexicon
            .as_ref()
            .and_then(|_| std::fs::read(parent.join(crate::lexicon::FILE)).ok())
    });
    if let Some(raw) = lexicon_copy {
        std::fs::create_dir_all(dir.join("private"))?;
        std::fs::write(dir.join(crate::lexicon::FILE), raw)?;
    }
    let config = parent.join("autoplay").join(CONFIG);
    if let Ok(text) = std::fs::read_to_string(&config)
        && let Ok(mut v) = serde_json::from_str::<Value>(&text)
        && let Some(segs) = v["segments"].as_array_mut()
    {
        segs.retain(|s| s["from_tick"].as_u64().is_some_and(|t| t < at));
        // the notebook snapshots the retained segments read travel with them (12.3)
        for sha in segs
            .iter()
            .filter_map(|s| s["notes_snapshot"]["sha256"].as_str())
        {
            if !crate::notebook::valid_sha(sha) {
                crate::lexicon::warn(&format!(
                    "warning: not copying notes snapshot {sha:?}: not a sha256"
                ));
                continue;
            }
            let (from, to) = (
                parent
                    .join("autoplay")
                    .join("notes")
                    .join(format!("{sha}.jsonl")),
                dir.join("autoplay")
                    .join("notes")
                    .join(format!("{sha}.jsonl")),
            );
            if from.is_file() {
                std::fs::create_dir_all(dir.join("autoplay").join("notes"))?;
                std::fs::copy(&from, &to)?;
            }
        }
        // and the plugin scripts they name (`plugins/<sha>-<name>`, always directly in that folder)
        for name in segs
            .iter()
            .flat_map(|s| [&s["policy_cmd"], &s["planner"]["cmd"]])
            .filter_map(Value::as_array)
            .flatten()
            .filter_map(|a| a.as_str()?.strip_prefix("plugins/"))
        {
            let from = parent.join("autoplay/plugins").join(name);
            if !name.contains('/') && name != ".." && from.is_file() {
                std::fs::create_dir_all(dir.join("autoplay/plugins"))?;
                std::fs::copy(&from, dir.join("autoplay/plugins").join(name))?;
            }
        }
        if !segs.is_empty() {
            std::fs::create_dir_all(dir.join("autoplay"))?;
            std::fs::write(
                dir.join("autoplay").join(CONFIG),
                serde_json::to_string_pretty(&v)?,
            )?;
        }
    }
    Ok(())
}

/// What `playtrace fork` cut before the run store, from the parent's files: the reference the store's
/// `fork_run` is checked against byte for byte (`store::runs` tests). Writes `inputs.jsonl`, `trace.jsonl` and
/// `hashes.jsonl` of the cut into `out`, with no replay (so no hash is added at the cut).
#[cfg(test)]
pub(crate) fn legacy_cut(parent: &Path, at: u64, out: &Path) -> Result<()> {
    use crate::run::{HASHES, INPUTS, TRACE, append, read_jsonl};
    let mut records = read_jsonl::<TraceRecord>(&parent.join(TRACE))?.into_iter();
    let Some(TraceRecord::Header(header)) = records.next() else {
        bail!("not a header")
    };
    let mut kept_inputs = vec![];
    let mut tick = 0u64;
    for i in read_jsonl::<InputRecord>(&parent.join(INPUTS))? {
        if tick >= at {
            break;
        }
        let frames = u64::from(i.frames).min(at - tick);
        kept_inputs.push(InputRecord {
            buttons: i.buttons,
            frames: frames as u32,
        });
        tick += frames;
    }
    let mut kept = vec![TraceRecord::Header(header)];
    for r in records {
        let TraceRecord::Event(mut e) = r else {
            bail!("second header")
        };
        let keep = match &e.kind {
            EventKind::Core(CoreKind::RunEnd) => false,
            EventKind::Core(CoreKind::Act) => {
                let frames = e.data["frames"].as_u64().unwrap_or(0);
                if e.tick + frames > at && e.tick < at {
                    e.data["frames"] = Value::from(at - e.tick);
                    if let Some(d) = e.data.as_object_mut() {
                        d.remove("until");
                    }
                }
                e.tick < at
            }
            EventKind::Core(CoreKind::Decision | CoreKind::Goal) => e.tick < at,
            _ => e.tick <= at,
        };
        if keep {
            kept.push(TraceRecord::Event(e));
        }
    }
    let hashes: Vec<HashRecord> = read_jsonl::<HashRecord>(&parent.join(HASHES))?
        .into_iter()
        .filter(|h| h.tick <= at)
        .collect();
    std::fs::create_dir_all(out)?;
    append(&out.join(TRACE), &kept)?;
    append(&out.join(INPUTS), &kept_inputs)?;
    append(&out.join(HASHES), &hashes)
}
