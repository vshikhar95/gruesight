use crate::config::Game;
use crate::protocol::{EndReason as FileEnd, Header};
use crate::run::Run;
use crate::store::import::{find_imported, insert_legacy, read_legacy};
use crate::store::runs::{read_run_id, write_run_id};
use anyhow::{Context, Result, bail, ensure};
use std::path::{Path, PathBuf};

// `run.id` is written last so an interrupted write leaves a partial directory a retry can repair.
fn write_dir(
    conn: &rusqlite::Connection,
    legacy: &Path,
    header: &Header,
    id: &str,
    dir: &Path,
) -> Result<()> {
    if dir.exists() {
        ensure!(
            read_run_id(dir)?.is_none(),
            "{} already belongs to another run",
            dir.display()
        );
    }
    let created = !dir.exists();
    let made = (|| -> Result<()> {
        std::fs::create_dir_all(dir)?;
        crate::fork::copy_sidecars(legacy, dir, header, u64::MAX, Default::default())?;
        crate::store::export::project_run(conn, id, dir)?;
        write_run_id(dir, id)
    })();
    if made.is_err() && created {
        let _ = std::fs::remove_dir_all(dir);
    }
    made
}

pub fn import_dir(legacy: &Path, out: Option<&Path>, game: Option<&Path>) -> Result<PathBuf> {
    let legacy = std::path::absolute(legacy)?;
    ensure!(legacy.is_dir(), "no such directory: {}", legacy.display());
    if let Some(id) = read_run_id(&legacy)? {
        bail!(
            "{} has a run.id ({id}): it is already a stored run, and `import` is for runs from before the run store",
            legacy.display()
        );
    }
    let l = read_legacy(&legacy)?;
    let live = Game::for_run_live(&legacy, game)?;
    let workspace = crate::store::workspace_for(&live.runs_dir())?;
    let dir = match out {
        Some(o) => std::path::absolute(o)?,
        None => {
            let name = legacy
                .file_name()
                .context("the legacy directory has no name")?
                .to_string_lossy()
                .into_owned();
            legacy.with_file_name(format!("{name}-imported"))
        }
    };
    let name_of = |p: &Path| {
        p.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    if workspace.join(crate::store::DB_FILE).exists() {
        let conn = crate::store::open(&workspace)?;
        if let Some((id, label)) = find_imported(&conn, &l, &serde_json::to_string(&l.header)?)?
            .into_iter()
            .next()
        {
            if read_run_id(&dir).ok().flatten().as_deref() == Some(id.as_str()) {
                bail!("this legacy run is already imported at {}", dir.display());
            }
            if name_of(&dir) != label {
                bail!(
                    "this legacy run is already stored as run {id} under the directory name {label}; to restore its directory, pass --out <a parent>/{label}"
                );
            }
            write_dir(&conn, &legacy, &l.header, &id, &dir).with_context(|| {
                format!(
                    "completing the interrupted import of run {id} into {}",
                    dir.display()
                )
            })?;
            eprintln!(
                "note: an interrupted import of this legacy run was completed: run {id} now has its directory {}",
                dir.display()
            );
            return Ok(dir);
        }
    }
    ensure!(
        !dir.exists(),
        "{} already exists; pass --out to import into another directory",
        dir.display()
    );

    let g = Game::for_run(&legacy, Some(&live.dir))?;
    let (mut engine, _replayed) = Run::replay(&legacy, &g, &[])
        .with_context(|| format!("{} does not replay: nothing was imported", legacy.display()))?;
    ensure!(
        engine.tick == l.ticks(),
        "the replay ends at tick {} but the inputs hold {} ticks",
        engine.tick,
        l.ticks()
    );
    let have_last = l
        .steps
        .last()
        .is_some_and(|s| s.hashes.last().is_some_and(|h| h.0 == l.ticks()))
        || l.ticks() == 0;
    let last_hash = if have_last {
        None
    } else {
        Some(engine.current_hash()?.hash)
    };
    engine.finish(false)?;

    let mut new = crate::run_store::new_run_row(
        &l.header,
        &dir,
        crate::settings::StoreCfg {
            transport: Some("none".into()),
            ..Default::default()
        },
        l.opening.clone(),
        l.hash0.clone(),
    )?;
    new.step_grain = "input".into();
    let mut conn = crate::store::open(&workspace)?;
    let id = insert_legacy(&mut conn, &l, &new, last_hash, true)?;
    if let Err(e) = write_dir(&conn, &legacy, &l.header, &id, &dir) {
        return Err(e.context(format!("run {id} was stored but its directory could not be written; run the same import again to complete it")));
    }
    if l.header.parent.is_some() {
        eprintln!(
            "note: the legacy run is a fork child; it is imported as a plain run (no parent link, its inherited inputs are its own steps)"
        );
    }
    if l.end == Some(FileEnd::AdapterError) {
        eprintln!(
            "note: the legacy run ended with an adapter error; the adapter's error text is not carried over (it stays in the legacy directory)"
        );
    }
    Ok(dir)
}
