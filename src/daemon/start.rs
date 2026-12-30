//! `daemon start`: spawn `daemon serve` for a run, wait for its readiness line, or join the process that already holds the run.
//! May depend on the protocol types in `super` and the client's `call`; it never touches an engine.

use super::client::call;
use super::{EXIT_SERVED, Request};
use anyhow::{Context, Result, bail};
use std::io::{BufRead, BufReader};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

pub(super) fn start(
    dir: &Path,
    game: Option<&Path>,
    idle_secs: u64,
    ready_secs: Option<u64>,
) -> Result<()> {
    // A directory this command will refuse (a legacy run, a run of another workspace) is refused before `daemon.log` is created in it.
    crate::workspace::workspace_of(dir, game)
        .and_then(|ws| crate::run_store::open_stored(dir, &ws))?;
    if call(dir, game, &Request::Ping).is_some() {
        println!("already running");
        return Ok(());
    }
    // The daemon's replay has its own budget (`rebuild_secs`), not the step deadline's and not a short ready timeout.
    let wait =
        Duration::from_secs(ready_secs.unwrap_or_else(|| crate::settings::daemon_timing(dir).1));
    let t = Instant::now();
    loop {
        // One budget for all attempts: each gets what is left of it.
        let left = wait.saturating_sub(t.elapsed());
        if left.is_zero() {
            bail!(
                "the run's lock keeps changing hands and no daemon answers within {}s",
                wait.as_secs()
            );
        }
        // The holder that made our daemon exit 75 may be on its way out (a daemon that just finished, a one-shot
        // call): then its lock is free again and we try to serve ourselves.
        if start_once(dir, game, idle_secs, left, ready_secs)? {
            return Ok(());
        }
    }
}

/// One attempt to start a daemon. `Ok(false)`: the run was held by a process that let go before it answered.
pub(super) fn start_once(
    dir: &Path,
    game: Option<&Path>,
    idle_secs: u64,
    wait: Duration,
    ready_secs: Option<u64>,
) -> Result<bool> {
    let log_path = dir.join("daemon.log");
    // Appended, never truncated: an earlier daemon of this run may still be writing its log.
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .with_context(|| format!("creating {}", log_path.display()))?;
    let mut c = std::process::Command::new(std::env::current_exe()?);
    c.args(["daemon", "serve"])
        .arg(dir)
        .arg("--idle-secs")
        .arg(idle_secs.to_string());
    if let Some(g) = game {
        c.arg("--game").arg(g);
    }
    if let Some(r) = ready_secs {
        c.arg("--ready-secs").arg(r.to_string()); // the daemon's own rebuild timer agrees with our wait
    }
    // The daemon's stdout is a readiness pipe: it writes one `ready <tick>` line once bound.
    let (reader, writer) = std::io::pipe()?;
    let mut child = c
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::from(writer))
        .stderr(log)
        .process_group(0)
        .spawn()?;
    drop(c); // releases the parent's copy of the writer so a dead child gives EOF
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let _ = BufReader::new(reader).read_line(&mut line);
        let _ = tx.send(line);
    });
    match rx.recv_timeout(wait) {
        Ok(line) => match line.trim().strip_prefix("ready ") {
            Some(tick) => {
                println!("daemon serving {} at tick {tick}", dir.display());
                Ok(true)
            }
            None => {
                let status = child.wait()?;
                if status.code() == Some(EXIT_SERVED) {
                    // The run is already served: another process holds its lock. Wait for its socket (a daemon binds
                    // after its replay) and become its client.
                    return join_holder(dir, game, wait);
                }
                bail!(
                    "daemon exited ({status}) before serving:\n{}",
                    log_tail(&log_path)
                )
            }
        },
        Err(_) => bail!(
            "daemon not answering after {}s (pid {}); log tail:\n{}",
            wait.as_secs(),
            child.id(),
            log_tail(&log_path)
        ),
    }
}

/// Wait up to `wait` for the process that holds the run to answer as a daemon. `Ok(false)`: it let go of the lock
/// without ever answering (it was not a daemon, or it was one that exited), so the caller may try to serve.
pub(super) fn join_holder(dir: &Path, game: Option<&Path>, wait: Duration) -> Result<bool> {
    let t = Instant::now();
    // Operator-side only: the connector that starts daemons for a player discards this command's stderr.
    eprintln!(
        "daemon start: the run is held by another process; waiting up to {}s for its socket {}",
        wait.as_secs(),
        super::socket_for(dir, game)
            .map(|p| p.display().to_string())
            .unwrap_or_default()
    );
    loop {
        if let Some(v) = call(dir, game, &Request::Ping) {
            println!("daemon serving {} at tick {}", dir.display(), v["tick"]);
            return Ok(true);
        }
        if lock_is_free(dir, game) {
            return Ok(false);
        }
        if t.elapsed() >= wait {
            bail!(
                "the run is held by another process that did not answer as a daemon on {} within {}s. Find the holder with `playtrace daemon status {}`; if it is a daemon of this run, `playtrace daemon stop {}` stops it",
                super::socket_for(dir, game)
                    .map(|p| p.display().to_string())
                    .unwrap_or_default(),
                wait.as_secs(),
                dir.display(),
                dir.display()
            );
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Whether nobody holds the run's lock right now (taken and given back at once).
pub(super) fn lock_is_free(dir: &Path, game: Option<&Path>) -> bool {
    let Ok((workspace, id)) = crate::workspace::locate(dir, game) else {
        return false;
    };
    crate::store::lock::RunLock::acquire(&workspace, &id, None).is_ok()
}

pub(super) fn log_tail(p: &Path) -> String {
    let text = std::fs::read_to_string(p).unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(20)..].join("\n")
}
