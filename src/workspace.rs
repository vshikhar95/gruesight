//! Operations on a workspace and its runs that need no engine: which workspace a run directory belongs to, the key of
//! a run (`locate`), the database a command is pointed at (`open_by_arg`), closing a run without an engine
//! (`close_command`) and the orphan check (`workspace_check`). May depend on `store`, `config`, `outcome` and
//! `run_store`'s store-backed helpers (`open_stored`, `closed_error`); the engine (`run`) does not appear here.

use crate::config::Game;
use crate::run_store::{LOCK_WAIT, closed_error, open_stored};
use crate::store::lock::RunLock;
use crate::store::runs::{EndReason, RunRefusal};
use anyhow::{Result, bail, ensure};
use rusqlite::Connection;
use std::path::Path;
use std::time::Duration;

/// The workspace the run in `dir` lives in: `GRUESIGHT_WORKSPACE`, else its game's runs folder. The game is
/// found from the run directory (or `--game`); a symlinked run directory is also tried by its real path, since the
/// relay links run directories into place.
pub(crate) fn workspace_of(dir: &Path, game: Option<&Path>) -> Result<std::path::PathBuf> {
    // With the variable set the workspace does not depend on the game, so a run directory the game cannot be
    // found from (a symlink) still resolves; `workspace_for` takes the variable and ignores its argument then.
    if std::env::var_os("GRUESIGHT_WORKSPACE").is_some_and(|v| !v.is_empty()) {
        return crate::store::workspace_for(Path::new(""));
    }
    let live = Game::for_run_live(dir, game).or_else(|e| match dir.canonicalize() {
        Ok(real) if real != dir => Game::for_run_live(&real, game),
        _ => Err(e),
    })?;
    crate::store::workspace_for(&live.runs_dir())
}

/// The workspace and the run id of the run in `dir`: the one place that turns a run directory into the key of its
/// lock, its socket and its row. A directory with no `run.id` is a legacy run (`RunRefusal::Legacy`).
pub(crate) fn locate(dir: &Path, game: Option<&Path>) -> Result<(std::path::PathBuf, String)> {
    let Some(id) = crate::store::runs::read_run_id(dir)? else {
        ensure!(dir.is_dir(), "no such directory: {}", dir.display());
        return Err(RunRefusal::Legacy {
            dir: dir.to_path_buf(),
        }
        .into());
    };
    Ok((workspace_of(dir, game)?, id))
}

/// The database and run id a command that reads one run's rows is pointed at: a run DIRECTORY (its workspace is
/// resolved through `workspace_for` for its game, its id is its `run.id`), or a bare run id with the workspace from
/// `GRUESIGHT_WORKSPACE`. A reader never creates a database.
pub(crate) fn open_by_arg(arg: &str) -> Result<(Connection, String)> {
    let dir = Path::new(arg);
    if dir.is_dir() {
        let (workspace, id) = locate(dir, None)?;
        ensure!(
            workspace.join(crate::store::DB_FILE).exists(),
            "no workspace database at {}; the run {id} is not in that workspace (set GRUESIGHT_WORKSPACE to the one it was created in)",
            workspace.join(crate::store::DB_FILE).display()
        );
        return Ok((crate::store::open(&workspace)?, id));
    }
    Ok((crate::store::open_existing()?, arg.to_owned()))
}

/// `gruesight close RUN --reason ...`: close a run by the harness without an engine (the run has nothing more
/// to replay: every committed step carries the hash at its last tick). Takes the run lock like any committer,
/// so a daemon holding the engine makes it `run_busy`.
pub fn close_command(dir: &Path, game: Option<&Path>, reason: EndReason) -> Result<()> {
    ensure!(
        matches!(
            reason,
            EndReason::Quit
                | EndReason::ClosedByHarness
                | EndReason::TurnCap
                | EndReason::PlayerStuck
        ),
        "`close` ends a run for {}, {}, {} or {}; {} is written by the harness itself",
        EndReason::Quit.as_str(),
        EndReason::ClosedByHarness.as_str(),
        EndReason::TurnCap.as_str(),
        EndReason::PlayerStuck.as_str(),
        reason.as_str()
    );
    let live = Game::for_run_live(dir, game)?;
    let workspace = crate::store::workspace_for(&live.runs_dir())?;
    let (mut conn, row) = open_stored(dir, &workspace)?;
    let id = row.id;
    let _lock = RunLock::acquire(&workspace, &id, Some(LOCK_WAIT))?;
    if !crate::store::commit::close_run(&mut conn, &id, reason)? {
        return Err(closed_error(dir));
    }
    crate::store::export::project_run(&conn, &id, dir)
}

/// `gruesight workspace migrate`: bring the workspace's database to this build's schema version. Refused while a run is held by a process (a daemon, a relay
/// playing) or an experiment is not sealed: its pinned binary is the old build, which refuses the new version. `allow_unsealed` accepts the second for
/// experiments that will not be continued.
pub fn migrate_command(allow_unsealed: bool) -> Result<()> {
    let workspace = crate::store::workspace()?;
    migrate_in(&workspace, allow_unsealed)
}

fn migrate_in(workspace: &Path, allow_unsealed: bool) -> Result<()> {
    let db = workspace.join(crate::store::DB_FILE);
    ensure!(db.exists(), "no workspace database at {}", db.display());
    {
        let c = Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let (app, ver) = crate::store::ids(&c)?;
        ensure!(
            app == crate::store::APPLICATION_ID,
            "not a Gruesight workspace database"
        );
        if ver == crate::store::SCHEMA_VERSION {
            println!("already up to date");
            return Ok(());
        }
        let list = |sql: &str| -> Result<Vec<String>> {
            Ok(c.prepare(sql)?
                .query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?)
        };
        for id in list("SELECT id FROM runs WHERE closed = 0")? {
            if RunLock::acquire(workspace, &id, None).is_err() {
                bail!("run {id} is being played: migrate when nothing is running");
            }
        }
        if crate::store::table_exists(&c, "experiments")?
            && crate::store::table_exists(&c, "seal_events")?
        {
            let open = list(
                "SELECT id FROM experiments e WHERE coalesce((SELECT event FROM seal_events WHERE experiment = e.id ORDER BY n DESC LIMIT 1), 'unseal') <> 'seal' ORDER BY id",
            )?;
            if !open.is_empty() && !allow_unsealed {
                bail!(
                    "not sealed: {}. The binary these experiments pinned cannot open a migrated database, so finish them first, or pass --allow-unsealed when they will not be continued",
                    open.join(", ")
                );
            }
        }
    }
    match crate::store::migrate(workspace)? {
        crate::store::Migrated::Already => println!("already up to date"),
        crate::store::Migrated::Done { backup } => {
            println!("migrated; the database as it was is {}", backup.display())
        }
    }
    Ok(())
}

/// Orphans younger than this are never closed by `workspace check`.
const ORPHAN_MIN_AGE: Duration = Duration::from_secs(300);

/// Whether the run's ROW was inserted less than `age` ago (`runs.created_at`, set by the store). A time that cannot be
/// read, or is in the future, counts as young: a doubtful run is skipped, never closed.
fn created_within(c: &Connection, id: &str, age: Duration) -> bool {
    let at = c
        .query_row("SELECT created_at FROM runs WHERE id = ?1", [id], |r| {
            r.get::<_, String>(0)
        })
        .ok()
        .and_then(|t| humantime::parse_rfc3339(&t).ok());
    at.is_none_or(|t| {
        std::time::SystemTime::now()
            .duration_since(t)
            .map_or(true, |d| d < age)
    })
}

/// `gruesight workspace check --runs DIR...`: the open runs whose directory (`<DIR>/<label>`) has no `run.id` naming
/// them: a crash between `create_run` or `fork_run` and the first projection leaves such a row. Read-only unless
/// `close_orphans`, which closes each one `closed_by_harness`, taking its lock first WITHOUT waiting and skipping
/// any run somebody holds or that was created in the last few minutes (a run that is being created right now looks orphaned for a moment), re-checking its `run.id` and row once the lock is held. A run row carries
/// only its directory's name, so the folders to look in must be named: with `GRUESIGHT_WORKSPACE` unset the single
/// `--runs` folder is the workspace too; with it set, any number of folders are searched.
pub fn workspace_check(runs: &[std::path::PathBuf], close_orphans: bool) -> Result<()> {
    ensure!(
        !runs.is_empty(),
        "name the runs folder(s) to look in with --runs <dir>: a run's row holds only its directory's name, so without folders every run would look orphaned"
    );
    let workspace = match std::env::var_os("GRUESIGHT_WORKSPACE").filter(|v| !v.is_empty()) {
        Some(_) => crate::store::workspace()?,
        None => {
            ensure!(
                runs.len() == 1,
                "without GRUESIGHT_WORKSPACE the runs folder is the workspace: pass exactly one --runs"
            );
            crate::store::workspace_for(&runs[0])?
        }
    };
    ensure!(
        workspace.join(crate::store::DB_FILE).exists(),
        "no workspace database at {}",
        workspace.join(crate::store::DB_FILE).display()
    );
    let mut conn = crate::store::open(&workspace)?;
    let open: Vec<(String, Option<String>)> = conn
        .prepare("SELECT id, label FROM runs WHERE closed = 0 ORDER BY rowid")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let (mut orphans, mut unlocated) = (0, 0);
    for (id, label) in &open {
        let Some(label) = label else {
            unlocated += 1;
            println!("unlocated {id} (no label: cannot tell where its directory is)");
            continue;
        };
        let found = runs.iter().any(|d| {
            crate::store::runs::read_run_id(&d.join(label))
                .ok()
                .flatten()
                .as_deref()
                == Some(id.as_str())
        });
        if found {
            continue;
        }
        orphans += 1;
        if !close_orphans {
            println!("orphan {id} {label}");
            continue;
        }
        // A run is created row first, then `run.id`, then its lock: a row that young may be a run being made right now.
        if created_within(&conn, id, ORPHAN_MIN_AGE) {
            println!(
                "orphan {id} {label}: created less than {} minutes ago (it may be being created), left open",
                ORPHAN_MIN_AGE.as_secs() / 60
            );
            continue;
        }
        match RunLock::acquire(&workspace, id, None) {
            Err(_) => println!("orphan {id} {label}: held by another process, left open"),
            Ok(_lock) => {
                // Under the lock, look again: the creator may have written `run.id` or the run may have closed.
                let still_open =
                    crate::store::runs::read_run(&conn, id)?.is_some_and(|r| !r.closed);
                let found = runs.iter().any(|d| {
                    crate::store::runs::read_run_id(&d.join(label))
                        .ok()
                        .flatten()
                        .as_deref()
                        == Some(id.as_str())
                });
                if !still_open || found {
                    println!("orphan {id} {label}: no longer an orphan, left alone");
                    continue;
                }
                crate::store::commit::close_run(&mut conn, id, EndReason::ClosedByHarness)?;
                println!("orphan {id} {label}: closed (closed_by_harness)");
            }
        }
    }
    println!(
        "{} open run(s), {orphans} orphan(s), {unlocated} unlocated",
        open.len()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrate_rejects_foreign_application_id_even_at_current_schema_version() {
        let d = tempfile::tempdir().unwrap();
        let db = d.path().join(crate::store::DB_FILE);
        let c = Connection::open(&db).unwrap();
        c.pragma_update(None, "application_id", i32::from_be_bytes(*b"PTRW") as i64)
            .unwrap();
        c.pragma_update(None, "user_version", crate::store::SCHEMA_VERSION)
            .unwrap();
        drop(c);
        let err = migrate_in(d.path(), false).unwrap_err().to_string();
        assert!(err.contains("not a Gruesight workspace database"), "{err}");
    }
}
