//! The workspace database: opener, version checks and the one write helper.
//! The step commit path is `commit`, run rows are `runs`; `counts` derives episodes and run counts, `export` writes the canonical run files and the run directory's projection, `lock` is the per-run engine lock; `import` brings a legacy run directory in.

pub mod commit;
pub mod counts;
pub mod export;
pub mod import;
pub mod lock;
pub mod notes;
#[cfg(test)]
pub(crate) mod real_run;
mod record_export;
pub mod runs;
pub mod sessions;
pub mod turns;

use anyhow::{Context, Result, bail, ensure};
use rusqlite::{Connection, OpenFlags, Transaction, TransactionBehavior};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const DB_FILE: &str = "gruesight.db";
pub const SCHEMA_SQL: &str = include_str!("../../schema/workspace.sql");
pub(crate) const SCHEMA_VERSION: i64 = 4;
pub(crate) const APPLICATION_ID: i64 = i32::from_be_bytes(*b"GRST") as i64;
/// Below this SQLite has a rare WAL corruption bug (sqlite.org/wal.html section 11).
const MIN_SQLITE: i32 = 3_051_003;
const BUSY_TIMEOUT_MS: u64 = 10_000;

pub fn schema_sha() -> String {
    crate::notebook::sha_hex(SCHEMA_SQL.as_bytes())
}

pub fn table_exists(c: &Connection, name: &str) -> rusqlite::Result<bool> {
    Ok(c.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
        [name],
        |r| r.get::<_, i64>(0),
    )? > 0)
}

pub(crate) fn reject_stale_workspace_env(cur: Option<&std::ffi::OsStr>) -> Result<()> {
    if cur.is_none_or(|v| v.is_empty())
        && std::env::var_os("PLAYTRACE_WORKSPACE").is_some_and(|v| !v.is_empty())
    {
        bail!(
            "PLAYTRACE_WORKSPACE is set, but gruesight uses GRUESIGHT_WORKSPACE; update your environment"
        );
    }
    Ok(())
}

pub fn workspace() -> Result<PathBuf> {
    let cur = std::env::var_os("GRUESIGHT_WORKSPACE");
    reject_stale_workspace_env(cur.as_deref())?;
    workspace_from(cur)
}

pub fn workspace_for(runs_dir: &Path) -> Result<PathBuf> {
    let home = std::env::var_os("HOME").context("HOME is not set")?;
    let cur = std::env::var_os("GRUESIGHT_WORKSPACE");
    reject_stale_workspace_env(cur.as_deref())?;
    workspace_for_with(cur, runs_dir, Path::new(&home))
}

fn workspace_for_with(
    var: Option<std::ffi::OsString>,
    runs_dir: &Path,
    home: &Path,
) -> Result<PathBuf> {
    let real = match var.filter(|v| !v.is_empty()) {
        Some(v) => realpath(&std::env::current_dir()?.join(v))?,
        None => realpath(&std::env::current_dir()?.join(runs_dir))?,
    };
    check_not_synced(&real, home)?;
    check_not_vacuous(&real, home)?;
    Ok(real)
}

fn workspace_from(var: Option<std::ffi::OsString>) -> Result<PathBuf> {
    let v = var
        .filter(|v| !v.is_empty())
        .context("GRUESIGHT_WORKSPACE is not set")?;
    let real = realpath(&std::env::current_dir()?.join(v))?;
    check_not_vacuous(
        &real,
        Path::new(&std::env::var_os("HOME").context("HOME is not set")?),
    )?;
    Ok(real)
}

fn check_not_vacuous(real: &Path, home: &Path) -> Result<()> {
    let home = realpath(home)?;
    ensure!(
        !home.starts_with(real),
        "refusing {}: it is the home folder or a folder that contains it, so \"inside the workspace\" would mean almost anything; name a folder of its own",
        real.display()
    );
    Ok(())
}

pub fn confinement_root(var: &Path) -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    let real = realpath(&std::env::current_dir().ok()?.join(var)).ok()?;
    check_not_vacuous(&real, Path::new(&home))
        .is_ok()
        .then_some(real)
}

/// Realpath of the deepest existing ancestor, plus the components that do not exist yet.
fn realpath(p: &Path) -> Result<PathBuf> {
    let mut rest = Vec::new();
    let mut cur = p.to_path_buf();
    loop {
        match cur.canonicalize() {
            Ok(mut real) => {
                real.extend(rest.iter().rev());
                return Ok(real);
            }
            Err(_) => {
                let name = cur.file_name().map(|n| n.to_owned());
                match (name, cur.parent()) {
                    (Some(n), Some(parent)) => {
                        rest.push(n);
                        cur = parent.to_path_buf();
                    }
                    _ => bail!("cannot resolve {}", p.display()),
                }
            }
        }
    }
}

fn check_not_synced(real: &Path, home: &Path) -> Result<()> {
    let home = realpath(home)?;
    for d in [
        "Desktop",
        "Documents",
        "Library/Mobile Documents",
        "Library/CloudStorage",
        "Dropbox",
    ] {
        let d = realpath(&home.join(d))?;
        ensure!(
            !real.starts_with(&d),
            "refusing {}: it is under {}, which a sync tool may copy mid-write; use a folder outside it",
            real.display(),
            d.display()
        );
    }
    check_local_filesystem(real)
}

#[cfg(target_os = "macos")]
fn check_local_filesystem(real: &Path) -> Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let mut probe = real;
    while !probe.exists() {
        probe = probe.parent().context("no existing ancestor")?;
    }
    let c = std::ffi::CString::new(probe.as_os_str().as_bytes())?;
    let mut st: libc::statfs = unsafe { std::mem::zeroed() };
    ensure!(
        unsafe { libc::statfs(c.as_ptr(), &mut st) } == 0,
        "statfs {}: {}",
        probe.display(),
        std::io::Error::last_os_error()
    );
    let name = unsafe { std::ffi::CStr::from_ptr(st.f_fstypename.as_ptr()) }
        .to_string_lossy()
        .into_owned();
    ensure!(
        !["nfs", "smbfs", "afpfs", "webdav", "macfuse"].contains(&name.as_str()),
        "refusing {}: it is on a network filesystem ({name}); SQLite's WAL needs one local host",
        real.display()
    );
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn check_local_filesystem(_: &Path) -> Result<()> {
    Ok(())
}

/// Open (creating if needed) the workspace database. Refuses synced folders, an unknown schema
/// version and an old SQLite.
pub fn open(workspace: &Path) -> Result<Connection> {
    let home = std::env::var_os("HOME").context("HOME is not set")?;
    open_with(workspace, Path::new(&home), rusqlite::version_number())
}

/// Open an existing workspace database read-only (the viewer): never creates, migrates, locks or sets a pragma.
pub fn open_ro(workspace: &Path) -> Result<Connection> {
    let path = realpath(&std::env::current_dir()?.join(workspace))?.join(DB_FILE);
    ensure!(
        path.exists(),
        "no workspace database in {}",
        workspace.display()
    );
    let c = Connection::open_with_flags(
        &path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    c.busy_timeout(Duration::from_millis(BUSY_TIMEOUT_MS))?;
    let (app, ver) = ids(&c)?;
    check_ids(app, ver)?;
    Ok(c)
}

/// Open the workspace database for `run-counts` and `export`: it must already exist (reading never creates one).
pub fn open_existing() -> Result<Connection> {
    let ws = workspace()?;
    ensure!(
        ws.join(DB_FILE).exists(),
        "no workspace database at {}; run `gruesight workspace init` first",
        ws.join(DB_FILE).display()
    );
    open(&ws)
}

fn open_with(workspace: &Path, home: &Path, sqlite_version: i32) -> Result<Connection> {
    ensure!(
        sqlite_version >= MIN_SQLITE,
        "SQLite {sqlite_version} is older than 3.51.3 (WAL corruption bug); refusing to write"
    );
    let real = realpath(&std::env::current_dir()?.join(workspace))?;
    check_not_synced(&real, home)?;
    // The database file itself may be a symlink into a synced folder: resolve it and check where it lands.
    // SQLite then opens the resolved path, so its -wal and -shm files sit beside the real file.
    let mut path = real.join(DB_FILE);
    if path.symlink_metadata().is_ok() {
        path = path
            .canonicalize()
            .with_context(|| format!("{} is a link that does not resolve", path.display()))?;
        check_not_synced(&path, home)?;
    } else if real.join("playtrace.db").exists() {
        bail!(
            "{} contains a legacy playtrace.db and no {DB_FILE}; migrate a copy offline or use a fresh GRUESIGHT_WORKSPACE directory",
            real.display()
        );
    }
    std::fs::create_dir_all(&real).with_context(|| format!("creating {}", real.display()))?;
    let mut c = Connection::open_with_flags(
        &path,
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .with_context(|| crate::player_text::opening(&path))?;
    c.busy_timeout(Duration::from_millis(BUSY_TIMEOUT_MS))?;

    // Refuse a foreign or unknown file before changing anything about it (WAL included).
    // One read transaction: another opener may commit the schema between the ids and the table count.
    {
        let tx = c.transaction()?;
        let (app, ver) = ids(&tx)?;
        if (app, ver) == (0, 0) {
            let objects: i64 =
                tx.query_row("SELECT count(*) FROM sqlite_schema", [], |r| r.get(0))?;
            ensure!(
                objects == 0,
                "{} already holds tables that are not a Gruesight workspace",
                path.display()
            );
        } else {
            check_ids(app, ver)?;
        }
    }
    // WAL is a property of the file: set it once, outside any transaction. BUSY is retried.
    let mut mode = String::new();
    for attempt in 0..100 {
        match c.query_row("PRAGMA journal_mode=WAL", [], |r| r.get::<_, String>(0)) {
            Ok(m) => {
                mode = m;
                break;
            }
            Err(e) if attempt < 99 && is_busy(&e) => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => return Err(e.into()),
        }
    }
    ensure!(
        mode == "wal",
        "could not switch {} to WAL (got {mode})",
        path.display()
    );

    // Durability settings first, so the schema-creating commit is durable too.
    c.pragma_update(None, "synchronous", "FULL")?;
    c.pragma_update(None, "fullfsync", true)?;
    c.pragma_update(None, "checkpoint_fullfsync", true)?;
    c.pragma_update(None, "foreign_keys", true)?;
    c.pragma_update(None, "recursive_triggers", true)?;

    write_tx(&mut c, |tx| {
        let (app, ver) = ids(tx)?;
        if (app, ver) == (0, 0) {
            let objects: i64 =
                tx.query_row("SELECT count(*) FROM sqlite_schema", [], |r| r.get(0))?;
            ensure!(
                objects == 0,
                "{} already holds tables that are not a Gruesight workspace",
                path.display()
            );
            tx.execute_batch(SCHEMA_SQL)?;
            tx.pragma_update(None, "application_id", APPLICATION_ID)?;
            tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        } else {
            check_ids(app, ver)?;
        }
        Ok(())
    })?;

    let (app, ver) = ids(&c)?;
    check_ids(app, ver)?;
    let mode: String = c.query_row("PRAGMA journal_mode", [], |r| r.get(0))?;
    ensure!(mode == "wal", "journal_mode is {mode}, not wal");
    Ok(c)
}

/// The parts of the schema file, version 1 first: each later part is what a migration to that version runs.
fn schema_parts() -> [&'static str; SCHEMA_VERSION as usize] {
    let (v1, rest) = SCHEMA_SQL
        .split_once("\n-- ==== schema version 2 ====\n")
        .expect("schema/workspace.sql has the version 2 line");
    let (v2, rest) = rest
        .split_once("\n-- ==== schema version 3 ====\n")
        .expect("schema/workspace.sql has the version 3 line");
    let (v3, v4) = rest
        .split_once("\n-- ==== schema version 4 ====\n")
        .expect("schema/workspace.sql has the version 4 line");
    [v1, v2, v3, v4]
}

/// What `migrate` did.
#[derive(Debug, PartialEq)]
pub enum Migrated {
    /// The database is this build's version now; the copy of it as it was before.
    Done {
        backup: PathBuf,
    },
    Already,
}

/// Bring an older workspace database to this build's version: a copy of it is written beside it first (`gruesight.v<its version>.db`), then the parts of
/// the schema it lacks run in one transaction. Nothing that is already there changes. There is no way back but the copy. Whether it is safe to migrate now (no
/// experiment running or unsealed) is the caller's question.
pub fn migrate(workspace: &Path) -> Result<Migrated> {
    let path = realpath(&std::env::current_dir()?.join(workspace))?.join(DB_FILE);
    ensure!(path.exists(), "no workspace database at {}", path.display());
    let mut c = Connection::open_with_flags(
        &path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    c.busy_timeout(Duration::from_millis(BUSY_TIMEOUT_MS))?;
    let version = |c: &Connection| -> Result<i64> {
        let (app, ver) = ids(c)?;
        ensure!(app == APPLICATION_ID, "not a Gruesight workspace database");
        ensure!(
            (1..=SCHEMA_VERSION).contains(&ver),
            "unsupported Gruesight workspace schema version {ver} (this build knows {SCHEMA_VERSION})"
        );
        Ok(ver)
    };
    let from = version(&c)?;
    if from == SCHEMA_VERSION {
        return Ok(Migrated::Already);
    }
    let backup = path.with_file_name(format!("gruesight.v{from}.db"));
    ensure!(
        !backup.exists(),
        "{} already exists (an earlier migration's copy): move it away first",
        backup.display()
    );
    c.pragma_update(None, "synchronous", "FULL")?;
    c.pragma_update(None, "fullfsync", true)?;
    c.pragma_update(None, "foreign_keys", false)?; // version 3 rebuilds `runs`; checked below, before the commit
    c.execute(
        "VACUUM INTO ?1",
        [backup.to_str().context("the workspace path is not UTF-8")?],
    )?;
    std::fs::set_permissions(&backup, std::fs::metadata(&path)?.permissions())?;
    write_tx(&mut c, |tx| {
        for part in &schema_parts()[usize::try_from(version(tx)?)?..] {
            tx.execute_batch(part)?;
        }
        ensure!(
            !tx.prepare("PRAGMA foreign_key_check")?.exists([])?,
            "the migrated database would hold a row that points at nothing; nothing was changed"
        );
        tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        Ok(())
    })?;
    Ok(Migrated::Done { backup })
}

fn is_busy(e: &rusqlite::Error) -> bool {
    matches!(
        e.sqlite_error_code(),
        Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked)
    )
}

pub(crate) fn ids(c: &Connection) -> Result<(i64, i64)> {
    Ok((
        c.pragma_query_value(None, "application_id", |r| r.get(0))?,
        c.pragma_query_value(None, "user_version", |r| r.get(0))?,
    ))
}

/// Validate the database application_id and schema user_version.
fn check_ids(app: i64, ver: i64) -> Result<()> {
    ensure!(app == APPLICATION_ID, "not a Gruesight workspace database");
    ensure!(
        !(1..SCHEMA_VERSION).contains(&ver),
        "this workspace database is schema version {ver} and this build needs {SCHEMA_VERSION}: run `gruesight workspace migrate` (when no experiment is running)"
    );
    ensure!(
        ver == SCHEMA_VERSION,
        "unsupported Gruesight workspace schema version {ver} (this build knows {SCHEMA_VERSION})"
    );
    Ok(())
}

/// Every write goes through here: one `BEGIN IMMEDIATE` transaction, committed on `Ok`.
pub fn write_tx<T>(c: &mut Connection, f: impl FnOnce(&Transaction) -> Result<T>) -> Result<T> {
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let out = f(&tx)?;
    tx.commit()?;
    Ok(out)
}

/// Shared by the store's tests: a database in a temp dir and runs with committed steps.
#[cfg(test)]
pub(crate) mod testkit {
    use super::commit::{EventRow, InputRow, StepOutcome, StepWall, commit_step};
    use super::runs::{NewRun, create_run};
    use super::*;

    /// A header that parses as a run header (the export reads `runs.header_json` as one).
    pub const HEADER: &str = r#"{"protocol":"gruesight/1","game":"g","game_version":"1","git":null,"seed":7,"start":"s","settings":{},"tick_rate":60,"screen":{"w":1,"h":1},"mode":"assisted","hash_interval":30,"created":"2026-11-30T10:00:00Z"}"#;

    pub fn open_tmp() -> (tempfile::TempDir, Connection) {
        let d = tempfile::tempdir().unwrap();
        let c = open_with(
            d.path(),
            Path::new("/nonexistent-home"),
            rusqlite::version_number(),
        )
        .unwrap();
        (d, c)
    }

    pub fn new_run(c: &mut Connection, r: NewRun) -> String {
        create_run(
            c,
            &NewRun {
                header_json: HEADER.into(),
                ..r
            },
        )
        .unwrap()
    }

    pub fn ev(tick: u64, standard_kind: Option<&str>) -> EventRow {
        EventRow {
            tick,
            kind: standard_kind.unwrap_or("note").into(),
            standard_kind: standard_kind.map(str::to_owned),
            span: None,
            data: "{}".into(),
            sources: None,
        }
    }

    /// One step of one input of `ticks` ticks from `from`, with `events`; returns the new tick.
    pub fn step(
        c: &mut Connection,
        run: &str,
        prior: u64,
        from: u64,
        ticks: u64,
        events: Vec<EventRow>,
    ) -> u64 {
        let o = StepOutcome {
            inputs: if ticks > 0 {
                vec![InputRow {
                    start_tick: from,
                    ticks,
                    buttons: r#"["right"]"#.into(),
                }]
            } else {
                vec![]
            },
            events,
            hashes: vec![],
            tick_after: from + ticks,
            text: format!("at tick {}", from + ticks),
            dropped_inputs: 0,
            skills: vec![],
        };
        commit_step(
            c,
            run,
            prior,
            "tap right",
            StepWall::new("2026-11-30T10:00:00.000Z", "2026-11-30T10:00:00.250Z"),
            o,
        )
        .unwrap();
        from + ticks
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOME_SYNCED: [&str; 5] = [
        "Desktop",
        "Documents",
        "Library/Mobile Documents",
        "Library/CloudStorage",
        "Dropbox",
    ];

    fn open_in(dir: &Path) -> Result<Connection> {
        open_with(
            dir,
            Path::new("/nonexistent-home"),
            rusqlite::version_number(),
        )
    }

    fn pragma(c: &Connection, name: &str) -> i64 {
        c.pragma_query_value(None, name, |r| r.get(0)).unwrap()
    }

    #[test]
    fn openers_set_pragmas() {
        let d = tempfile::tempdir().unwrap();
        let c = open_in(d.path()).unwrap();
        assert_eq!(
            c.query_row("PRAGMA journal_mode", [], |r| r.get::<_, String>(0))
                .unwrap(),
            "wal"
        );
        assert_eq!(pragma(&c, "synchronous"), 2);
        assert_eq!(pragma(&c, "fullfsync"), 1);
        assert_eq!(pragma(&c, "checkpoint_fullfsync"), 1);
        assert_eq!(pragma(&c, "busy_timeout"), 10_000);
        assert_eq!(pragma(&c, "foreign_keys"), 1);
        assert_eq!(pragma(&c, "recursive_triggers"), 1);
        assert_eq!(pragma(&c, "application_id"), APPLICATION_ID);
        assert_eq!(pragma(&c, "user_version"), SCHEMA_VERSION);
    }

    #[test]
    fn refuses_synced_folder() {
        let home = tempfile::tempdir().unwrap();
        for d in HOME_SYNCED {
            let ws = home.path().join(d).join("ws");
            let err = open_with(&ws, home.path(), rusqlite::version_number())
                .unwrap_err()
                .to_string();
            assert!(err.contains("sync tool"), "{d}: {err}");
            assert!(!ws.exists(), "{d}: created a folder before refusing");
        }
        open_with(
            &home.path().join("elsewhere/ws"),
            home.path(),
            rusqlite::version_number(),
        )
        .unwrap();
    }

    #[test]
    fn refuses_symlinked_database_into_synced_folder() {
        let home = tempfile::tempdir().unwrap();
        let ws = home.path().join("ws");
        let synced = home.path().join("Documents");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&synced).unwrap();
        // A real database inside the synced folder, reached through the link.
        open_with(
            &home.path().join("elsewhere"),
            home.path(),
            rusqlite::version_number(),
        )
        .unwrap();
        std::fs::rename(
            home.path().join("elsewhere").join(DB_FILE),
            synced.join(DB_FILE),
        )
        .unwrap();
        std::os::unix::fs::symlink(synced.join(DB_FILE), ws.join(DB_FILE)).unwrap();
        let err = open_with(&ws, home.path(), rusqlite::version_number())
            .unwrap_err()
            .to_string();
        assert!(err.contains("sync tool"), "{err}");
        // A dangling link is refused too, and nothing is created through it.
        std::fs::remove_file(ws.join(DB_FILE)).unwrap();
        std::os::unix::fs::symlink(synced.join("missing.db"), ws.join(DB_FILE)).unwrap();
        assert!(open_with(&ws, home.path(), rusqlite::version_number()).is_err());
        assert!(!synced.join("missing.db").exists());
        // A link to a database outside the synced folders is fine.
        std::fs::remove_file(ws.join(DB_FILE)).unwrap();
        let plain = home.path().join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        std::fs::rename(synced.join(DB_FILE), plain.join("real.db")).unwrap();
        std::os::unix::fs::symlink(plain.join("real.db"), ws.join(DB_FILE)).unwrap();
        open_with(&ws, home.path(), rusqlite::version_number()).unwrap();
    }

    #[test]
    fn refuses_old_sqlite() {
        let d = tempfile::tempdir().unwrap();
        let err = open_with(d.path(), Path::new("/nonexistent-home"), 3_051_002)
            .unwrap_err()
            .to_string();
        assert!(err.contains("older than 3.51.3"), "{err}");
        assert!(!d.path().join(DB_FILE).exists());
    }

    #[test]
    fn refuses_unknown_schema_version() {
        let d = tempfile::tempdir().unwrap();
        open_in(d.path())
            .unwrap()
            .pragma_update(None, "user_version", 999)
            .unwrap();
        let err = open_in(d.path()).unwrap_err().to_string();
        assert!(err.contains("999"), "{err}");
    }

    /// Every object of a database, as SQLite stores it.
    fn objects(c: &Connection) -> Vec<(String, String, Option<String>)> {
        c.prepare("SELECT type, name, sql FROM sqlite_schema ORDER BY type, name")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }

    #[test]
    fn a_migrated_database_is_a_fresh_one_with_the_old_rows() {
        for from in 1..SCHEMA_VERSION {
            migrates_from(from);
        }
    }

    /// The same run is written to a new database (what its export must be) and, as rows, to one of version `from`.
    fn migrates_from(from: i64) {
        let (_new, mut now) = testkit::open_tmp();
        let run = testkit::new_run(&mut now, runs::NewRun::default());
        testkit::step(&mut now, &run, 0, 0, 4, vec![testkit::ev(2, Some("fail"))]);
        commit::close_run(&mut now, &run, runs::EndReason::Quit).unwrap();
        let sha = export::read_export(&now, &run).unwrap().run_sha256;

        let d = tempfile::tempdir().unwrap();
        let old = Connection::open(d.path().join(DB_FILE)).unwrap();
        for part in &schema_parts()[..usize::try_from(from).unwrap()] {
            old.execute_batch(part).unwrap();
        }
        old.pragma_update(None, "application_id", APPLICATION_ID)
            .unwrap();
        old.pragma_update(None, "user_version", from).unwrap();
        old.execute("ATTACH ?1 AS now", [now.path().unwrap()])
            .unwrap();
        for t in [
            "games",
            "game_builds",
            "runs",
            "steps",
            "inputs",
            "events",
            "hashes",
            "observations",
        ] {
            let cols: Vec<String> = old
                .prepare(&format!(
                    "SELECT name FROM pragma_table_info('{t}', 'main')"
                ))
                .unwrap()
                .query_map([], |r| r.get(0))
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap();
            // the rows of a closed run go in while it is open
            let pick = cols.join(", ");
            let from_cols = if t == "runs" {
                pick.replace(", closed, end_reason", ", 0, NULL")
            } else {
                pick.clone()
            };
            old.execute_batch(&format!(
                "INSERT INTO main.{t} ({pick}) SELECT {from_cols} FROM now.{t}"
            ))
            .unwrap();
        }
        old.execute_batch("UPDATE main.runs SET closed = 1, end_reason = 'quit'; DETACH now")
            .unwrap();
        drop(old);

        let e = open_in(d.path()).unwrap_err().to_string();
        assert!(e.contains("workspace migrate"), "{e}");
        let Migrated::Done { backup } = migrate(d.path()).unwrap() else {
            panic!("not migrated")
        };
        assert_eq!(migrate(d.path()).unwrap(), Migrated::Already);
        let c = open_in(d.path()).unwrap();
        let fresh = tempfile::tempdir().unwrap();
        assert_eq!(objects(&c), objects(&open_in(fresh.path()).unwrap()));
        assert_eq!(
            export::read_export(&c, &run).unwrap().run_sha256,
            sha,
            "a run's export is what it was"
        );
        // the copy is the database as it was
        let old = Connection::open(&backup).unwrap();
        assert_eq!(
            backup.file_name().unwrap().to_str().unwrap(),
            format!("gruesight.v{from}.db")
        );
        assert_eq!(
            (
                ids(&old).unwrap(),
                old.query_row("SELECT count(*) FROM steps", [], |r| r.get::<_, i64>(0))
                    .unwrap()
            ),
            ((APPLICATION_ID, from), 1)
        );
        // the rules of a closed run hold after the rebuild
        assert!(
            c.execute("UPDATE runs SET label = 'x'", [])
                .unwrap_err()
                .to_string()
                .contains("closed_run_is_frozen")
        );
        assert!(
            c.execute("DELETE FROM steps", [])
                .unwrap_err()
                .to_string()
                .contains("closed_run_is_immutable")
        );
    }

    #[test]
    fn refuses_a_foreign_database() {
        let d = tempfile::tempdir().unwrap();
        Connection::open(d.path().join(DB_FILE))
            .unwrap()
            .execute_batch("CREATE TABLE t(x)")
            .unwrap();
        assert!(
            open_in(d.path())
                .unwrap_err()
                .to_string()
                .contains("not a Gruesight")
        );
        let mode: String = Connection::open(d.path().join(DB_FILE))
            .unwrap()
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .unwrap();
        assert_eq!(mode, "delete", "a refused file must not be switched to WAL");
    }

    #[test]
    fn workspace_path_is_canonical() {
        let d = tempfile::tempdir().unwrap();
        let real = d.path().canonicalize().unwrap();
        std::fs::create_dir(real.join("real")).unwrap();
        std::os::unix::fs::symlink(real.join("real"), real.join("link")).unwrap();
        let got = workspace_from(Some(real.join("link/../link").into())).unwrap();
        assert_eq!(got, real.join("real"));
        assert!(workspace_from(None).is_err());
    }

    #[test]
    fn workspace_for_prefers_the_variable() {
        let d = tempfile::tempdir().unwrap();
        let real = d.path().canonicalize().unwrap();
        let (ws, runs, home) = (real.join("ws"), real.join("game/runs"), real.join("home"));
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&runs).unwrap();
        std::os::unix::fs::symlink(&runs, real.join("link")).unwrap();
        let var = |p: &Path| Some(p.as_os_str().to_owned());

        // The variable wins; an empty one counts as unset; with none, the game's runs folder is the workspace.
        assert_eq!(workspace_for_with(var(&ws), &runs, &home).unwrap(), ws);
        assert_eq!(workspace_for_with(None, &runs, &home).unwrap(), runs);
        assert_eq!(
            workspace_for_with(Some("".into()), &runs, &home).unwrap(),
            runs
        );
        // Both are resolved to their realpath; a runs folder that does not exist yet still resolves.
        assert_eq!(
            workspace_for_with(None, &real.join("link"), &home).unwrap(),
            runs
        );
        assert_eq!(
            workspace_for_with(None, &real.join("link/../later/runs"), &home).unwrap(),
            real.join("game/later/runs")
        );
        assert_eq!(
            workspace_for_with(var(&real.join("link/../../ws")), &runs, &home).unwrap(),
            ws
        );
        // The refusals apply to whichever is chosen, and only to that one.
        let synced = home.join("Documents/x");
        assert!(
            workspace_for_with(var(&synced), &runs, &home)
                .unwrap_err()
                .to_string()
                .contains("sync tool")
        );
        assert!(
            workspace_for_with(None, &synced, &home)
                .unwrap_err()
                .to_string()
                .contains("sync tool")
        );
        assert_eq!(workspace_for_with(var(&ws), &synced, &home).unwrap(), ws);
        assert_eq!(workspace_for_with(None, &runs, &home).unwrap(), runs);
        // `workspace()` itself still wants the variable.
        assert!(workspace_from(None).is_err());
    }

    #[test]
    fn a_workspace_that_makes_confinement_vacuous_is_refused() {
        let d = tempfile::tempdir().unwrap();
        let real = d.path().canonicalize().unwrap();
        let (home, runs, ws) = (
            real.join("home"),
            real.join("game/runs"),
            real.join("home/ws"),
        );
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&runs).unwrap();
        let var = |p: &Path| Some(p.as_os_str().to_owned());
        for bad in [Path::new("/"), real.as_path(), home.as_path()] {
            let e = workspace_for_with(var(bad), &runs, &home)
                .unwrap_err()
                .to_string();
            assert!(
                e.contains("home folder or a folder that contains it"),
                "{bad:?}: {e}"
            );
        }
        assert_eq!(
            workspace_for_with(var(&ws), &runs, &home).unwrap(),
            ws,
            "a folder under the home folder is fine"
        );
        assert_eq!(
            workspace_for_with(None, &runs, &home).unwrap(),
            runs,
            "the runs folder as the fallback workspace is not under the home folder here"
        );
        assert!(workspace_from(Some("/".into())).is_err());
    }

    #[test]
    fn two_openers_create_one_schema() {
        let d = tempfile::tempdir().unwrap();
        let n = 4;
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(n));
        let handles: Vec<_> = (0..n)
            .map(|_| {
                let (p, b) = (d.path().to_path_buf(), barrier.clone());
                std::thread::spawn(move || {
                    b.wait();
                    open_in(&p).map(|_| ())
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap().unwrap();
        }
        let c = open_in(d.path()).unwrap();
        let tables: i64 = c
            .query_row(
                "SELECT count(*) FROM sqlite_schema WHERE type='table' AND name='runs'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(tables, 1);
        assert_eq!(
            c.query_row("PRAGMA journal_mode", [], |r| r.get::<_, String>(0))
                .unwrap(),
            "wal"
        );
    }

    fn err_of(c: &mut Connection, sql: &str) -> String {
        write_tx(c, |tx| Ok(tx.execute_batch(sql)))
            .unwrap()
            .unwrap_err()
            .to_string()
    }

    #[test]
    fn writes_refused_by_triggers() {
        let d = tempfile::tempdir().unwrap();
        let mut c = open_in(d.path()).unwrap();
        c.execute_batch(
            "INSERT INTO games VALUES ('g','G'); INSERT INTO game_builds VALUES ('b','g','{}');
             INSERT INTO runs (id,build_id,header_json,clock,transport,step_grain)
               VALUES ('00000000000000000000000000000001','b','{}','stepped','mcp','call');
             INSERT INTO steps VALUES ('00000000000000000000000000000001',1,'hold right 1',0,1,NULL,NULL,0,NULL);
             INSERT INTO inputs VALUES ('00000000000000000000000000000001',0,1,'[]',1);
             INSERT INTO hashes VALUES ('00000000000000000000000000000001',1,'h');
             INSERT INTO events VALUES ('00000000000000000000000000000001',1,0,'k',NULL,NULL,'{}',NULL);
             INSERT INTO observations VALUES ('00000000000000000000000000000001',1,1,1,'t','s',NULL);
             UPDATE runs SET head_seq=1, tick=1;",
        )
        .unwrap();
        c.execute_batch("UPDATE runs SET closed=1, end_reason='quit'")
            .unwrap();
        let r = "'00000000000000000000000000000001'";
        for (what, sql) in [
            ("insert step", format!("INSERT INTO steps VALUES ({r},2,'x',1,1,NULL,NULL,0,NULL)")),
            ("replace step", format!("INSERT OR REPLACE INTO steps VALUES ({r},1,'x',0,1,NULL,NULL,0,NULL)")),
            ("update step", "UPDATE steps SET action='y'".into()),
            ("delete step", "DELETE FROM steps".into()),
            ("insert input", format!("INSERT INTO inputs VALUES ({r},1,1,'[]',NULL)")),
            ("replace input", format!("INSERT OR REPLACE INTO inputs VALUES ({r},0,1,'[]',1)")),
            ("update input", "UPDATE inputs SET ticks=2".into()),
            ("delete input", "DELETE FROM inputs".into()),
            ("insert event", format!("INSERT INTO events VALUES ({r},1,1,'k',NULL,NULL,'{{}}',NULL)")),
            ("replace event", format!("INSERT OR REPLACE INTO events VALUES ({r},1,0,'k',NULL,NULL,'{{}}',NULL)")),
            ("update event", "UPDATE events SET kind='z'".into()),
            ("delete event", "DELETE FROM events".into()),
            ("insert hash", format!("INSERT INTO hashes VALUES ({r},2,'h')")),
            ("replace hash", format!("INSERT OR REPLACE INTO hashes VALUES ({r},1,'h')")),
            ("update hash", "UPDATE hashes SET hash='z'".into()),
            ("delete hash", "DELETE FROM hashes".into()),
            ("insert observation", format!("INSERT INTO observations VALUES ({r},2,1,1,'t','s',NULL)")),
            ("replace observation", format!("INSERT OR REPLACE INTO observations VALUES ({r},1,1,1,'t','s',NULL)")),
            ("update observation", "UPDATE observations SET text='z'".into()),
            ("delete observation", "DELETE FROM observations".into()),
            ("head_seq", "UPDATE runs SET head_seq=5".into()),
            ("tick", "UPDATE runs SET tick=5".into()),
            ("reopen", "UPDATE runs SET closed=0, end_reason=NULL".into()),
            ("edit label", "UPDATE runs SET label='x'".into()),
            ("replace run", "INSERT OR REPLACE INTO runs (id,build_id,header_json,clock,transport,step_grain) VALUES ('00000000000000000000000000000001','b','{}','stepped','mcp','call')".into()),
            ("delete run", "DELETE FROM runs".into()),
        ] {
            let e = err_of(&mut c, &sql);
            assert!(e.contains("closed_run_is_"), "{what}: {e}");
            assert!(!e.contains("CHECK"), "{what}: {e}");
        }
        let n: i64 = c.query_row("SELECT (SELECT count(*) FROM steps)+(SELECT count(*) FROM inputs)+(SELECT count(*) FROM events)+(SELECT count(*) FROM hashes)+(SELECT count(*) FROM observations)", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 5);

        let row = r#"'{"idx":1,"arm":"a","role":"writer","status":"ok","cost":0.5}'"#;
        c.execute_batch(&format!(
            "INSERT INTO experiments VALUES ('g/e','m','p',NULL,'c',1);
             INSERT INTO experiment_runs (experiment,row_json) VALUES ('g/e',{row});"
        ))
        .unwrap();
        c.execute_batch("INSERT INTO experiments VALUES ('g/f','m','p',NULL,'c',1)")
            .unwrap();
        // The first event must be a seal.
        assert!(
            err_of(
                &mut c,
                "INSERT INTO seal_events VALUES ('g/f',1,'unseal',NULL,'r','t',NULL)"
            )
            .contains("seal_events_alternate")
        );
        // Sealed or not, an experiments row is never edited, and a seal must cover every row.
        assert!(
            err_of(&mut c, "UPDATE experiments SET git_commit='d'")
                .contains("experiment_records_are_append_only")
        );
        assert!(
            err_of(&mut c, "UPDATE experiment_runs SET row_json=row_json")
                .contains("experiment_records_are_append_only")
        );
        assert!(
            err_of(&mut c, "DELETE FROM experiment_runs")
                .contains("experiment_records_are_append_only")
        );
        assert!(
            err_of(
                &mut c,
                "INSERT INTO seal_events VALUES ('g/e',1,'seal','sha',NULL,'t',0)"
            )
            .contains("seal_covers_all_rows")
        );
        assert!(
            err_of(
                &mut c,
                "INSERT INTO seal_events VALUES ('g/e',1,'seal','sha',NULL,'t',NULL)"
            )
            .contains("seal_covers_all_rows")
        );
        assert!(
            err_of(
                &mut c,
                "INSERT INTO seal_events VALUES ('g/e',1,'seal','sha',NULL,'t',2)"
            )
            .contains("seal_covers_all_rows")
        );
        c.execute_batch("INSERT INTO seal_events VALUES ('g/e',1,'seal','sha',NULL,'t',1)")
            .unwrap();
        for (what, sql) in [
            ("insert row", "INSERT INTO experiment_runs (experiment,row_json) VALUES ('g/e','{\"idx\":2,\"arm\":\"a\",\"role\":\"r\",\"status\":\"ok\"}')".into()),
            ("replace row", format!("INSERT OR REPLACE INTO experiment_runs (experiment,row_json) VALUES ('g/e',{row})")),
            ("replace experiment", "INSERT OR REPLACE INTO experiments VALUES ('g/e','m','p',NULL,'c',1)".into()),
            // NEW is in unsealed g/f; only the delete trigger on the replaced row refuses it.
            ("replace across experiments", "INSERT OR REPLACE INTO experiment_runs (row_no,experiment,row_json) VALUES (1,'g/f','{\"idx\":1,\"arm\":\"a\",\"role\":\"r\",\"status\":\"ok\"}')".into()),
        ] {
            let e = err_of(&mut c, &sql);
            assert!(e.contains("sealed_experiment_is_immutable") || e.contains("experiment_records_are_append_only"), "{what}: {e}");
        }
        for (what, sql, rule) in [
            (
                "update seal",
                "UPDATE seal_events SET reason='x'",
                "seal_events_are_append_only",
            ),
            (
                "delete seal",
                "DELETE FROM seal_events",
                "seal_events_are_append_only",
            ),
            (
                "replace seal",
                "INSERT OR REPLACE INTO seal_events VALUES ('g/e',1,'seal','sha',NULL,'t',1)",
                "seal_",
            ),
            (
                "gap",
                "INSERT INTO seal_events VALUES ('g/e',3,'unseal',NULL,'r','t',NULL)",
                "seal_event_n_is_next",
            ),
            (
                "repeat",
                "INSERT INTO seal_events VALUES ('g/e',1,'unseal',NULL,'r','t',NULL)",
                "seal_",
            ),
            (
                "double seal",
                "INSERT INTO seal_events VALUES ('g/e',2,'seal','sha',NULL,'t',1)",
                "seal_events_alternate",
            ),
        ] {
            let e = err_of(&mut c, sql);
            assert!(e.contains(rule), "{what}: {e}");
        }
        // With recursive_triggers off the same cross-experiment replace slips through: the pragma does work.
        c.execute_batch("PRAGMA recursive_triggers=OFF; INSERT OR REPLACE INTO experiment_runs (row_no,experiment,row_json) VALUES (1,'g/f','{\"idx\":1,\"arm\":\"a\",\"role\":\"r\",\"status\":\"ok\"}'); PRAGMA recursive_triggers=ON").unwrap();
        // Unseal, then rows can be added again (never edited); n counts per experiment.
        c.execute_batch("INSERT INTO seal_events VALUES ('g/e',2,'unseal',NULL,'reason','t',NULL)")
            .unwrap();
        c.execute_batch("INSERT INTO experiment_runs (experiment,row_json) VALUES ('g/e','{\"idx\":2,\"arm\":\"a\",\"role\":\"r\",\"status\":\"ok\"}')").unwrap();
        assert!(
            err_of(&mut c, "UPDATE experiment_runs SET row_json=row_json")
                .contains("experiment_records_are_append_only")
        );
        c.execute_batch("INSERT INTO seal_events VALUES ('g/f',1,'seal','sha',NULL,'t',1)")
            .unwrap();
    }

    #[test]
    fn ledger_row_types_are_checked() {
        let d = tempfile::tempdir().unwrap();
        let mut c = open_in(d.path()).unwrap();
        c.execute_batch("INSERT INTO experiments VALUES ('g/e','m','p',NULL,'c',1)")
            .unwrap();
        let ins = |c: &mut Connection, j: &str| {
            write_tx(c, |tx| {
                Ok(tx.execute(
                    "INSERT INTO experiment_runs (experiment,row_json) VALUES ('g/e',?1)",
                    [j],
                ))
            })
            .unwrap()
        };
        let base = r#""idx":1,"arm":"a","role":"w","status":"ok""#;
        ins(&mut c, &format!("{{{base}}}")).unwrap();
        let ok = r#"{"idx":2,"arm":"a","role":"w","status":"ok","replaces":null,"note_cost":null,"cost":3}"#;
        ins(&mut c, ok).unwrap();
        for bad in [
            r#"{"idx":"3","arm":"a","role":"w","status":"ok"}"#,
            r#"{"arm":"a","role":"w","status":"ok"}"#,
            r#"{"idx":4,"arm":"a","role":"w","status":"ok","cost":"3.2"}"#,
            r#"{"idx":5,"arm":"a","role":"w","status":"ok","replaces":"1"}"#,
            r#"{"idx":6,"arm":"a","role":"w","status":"ok","probe_cost":"0"}"#,
        ] {
            assert!(ins(&mut c, bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn open_refuses_split_brain_when_legacy_playtrace_db_exists() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("playtrace.db"), b"").unwrap();
        let err = open_in(d.path()).unwrap_err().to_string();
        assert!(err.contains("legacy playtrace.db"), "{err}");
        assert!(!d.path().join(DB_FILE).exists());
    }
}
