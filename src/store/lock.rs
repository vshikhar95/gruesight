//! The run lock: whoever holds a run's engine holds this, and is the only process that commits its steps
//! (design D9, option A).
//!
//! The lock is keyed by run id inside the workspace, `<workspace>/locks/<run_id>.lock`, never a file in the
//! run directory: the relay symlinks run directories, and a copied directory must not yield a second
//! engine holder. It is `flock(LOCK_EX | LOCK_NB)` on one file descriptor, opened once and held for the
//! guard's life, so the kernel drops it the moment the holder dies. Rust opens files close-on-exec, so an
//! adapter child the holder spawns does not inherit the descriptor and cannot keep the lock after the
//! holder lets go (tested below).

use anyhow::{Context, Result, ensure};
use std::fs::{File, OpenOptions};
use std::os::fd::AsRawFd;
use std::path::Path;
use std::time::{Duration, Instant};

/// How often a waiting `acquire` retries.
const POLL: Duration = Duration::from_millis(20);

/// How many lock files this process has opened. An engine holder opens its run's lock once and never again
/// while it holds the engine; the daemon reports this in `ping` so a test can see it never reopened.
static OPENS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

pub fn opens() -> usize {
    OPENS.load(std::sync::atomic::Ordering::SeqCst)
}

/// The held lock. Dropping it closes the descriptor, which releases the lock.
#[derive(Debug)]
pub struct RunLock {
    _file: File,
}

impl RunLock {
    /// Take the lock for `run_id` in `workspace`. With `wait = None` a held lock fails at once (the daemon);
    /// with `Some(d)` it is retried until `d` has passed. Either way the failure is the coded error `run_busy`.
    pub fn acquire(workspace: &Path, run_id: &str, wait: Option<Duration>) -> Result<RunLock> {
        ensure!(
            super::runs::is_run_id(run_id),
            "run id {run_id:?} is not 32 lowercase hex"
        );
        let dir = workspace.join("locks");
        std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        let path = dir.join(format!("{run_id}.lock"));
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .with_context(|| crate::player_text::opening(&path))?;
        OPENS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let start = Instant::now();
        loop {
            // SAFETY: `file` owns a valid descriptor for the whole call.
            if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
                return Ok(RunLock { _file: file });
            }
            let e = std::io::Error::last_os_error();
            if e.raw_os_error() != Some(libc::EWOULDBLOCK) {
                return Err(e).with_context(|| format!("locking {}", path.display()));
            }
            match wait {
                Some(d) if start.elapsed() < d => std::thread::sleep(POLL),
                Some(d) => {
                    return Err(crate::outcome::coded(
                        "run_busy",
                        format!(
                            "another process has held run {run_id} for {} s; try again",
                            d.as_secs()
                        ),
                    ));
                }
                None => {
                    return Err(crate::outcome::coded(
                        "run_busy",
                        format!("run {run_id} is held by another process"),
                    ));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    const A: &str = "0123456789abcdef0123456789abcdef";
    const B: &str = "fedcba9876543210fedcba9876543210";

    fn busy(e: &anyhow::Error) -> bool {
        crate::outcome::code_of(e) == Some("run_busy")
    }

    #[test]
    fn lock_is_exclusive_and_not_inherited() {
        let ws = tempfile::tempdir().unwrap();
        let first = RunLock::acquire(ws.path(), A, None).unwrap();
        assert!(ws.path().join("locks").join(format!("{A}.lock")).is_file());

        // A second holder of the same run is refused at once (no wait) or after the wait; another run is free.
        assert!(busy(&RunLock::acquire(ws.path(), A, None).unwrap_err()));
        let t = Instant::now();
        assert!(busy(
            &RunLock::acquire(ws.path(), A, Some(Duration::from_millis(150))).unwrap_err()
        ));
        assert!(t.elapsed() >= Duration::from_millis(150));
        let other = RunLock::acquire(ws.path(), B, None).unwrap();

        // A waiter gets the lock as soon as the holder lets go.
        let dir = ws.path().to_path_buf();
        let waiter = std::thread::spawn(move || {
            RunLock::acquire(&dir, A, Some(Duration::from_secs(10))).map(|_| ())
        });
        std::thread::sleep(Duration::from_millis(100));
        // A child spawned while the lock is held must not keep it after the guard drops.
        let mut child = Command::new("sleep").arg("30").spawn().unwrap();
        drop(first);
        waiter.join().unwrap().unwrap();
        // (the waiter's guard is gone too) the child still runs, and the lock is free
        assert!(
            child.try_wait().unwrap().is_none(),
            "the child must still be running"
        );
        let again = RunLock::acquire(ws.path(), A, None).unwrap();
        drop(again);
        drop(other);
        child.kill().unwrap();
        child.wait().unwrap();
    }

    #[test]
    fn a_dead_holder_releases_the_lock() {
        // The kernel drops a flock with the descriptor: no stale lock file blocks the next holder.
        let ws = tempfile::tempdir().unwrap();
        drop(RunLock::acquire(ws.path(), A, None).unwrap());
        assert!(ws.path().join("locks").join(format!("{A}.lock")).exists());
        RunLock::acquire(ws.path(), A, None).unwrap();
    }

    #[test]
    fn a_run_id_is_a_file_name_and_nothing_else() {
        let ws = tempfile::tempdir().unwrap();
        for bad in [
            "",
            "../x",
            "ABCDEF0123456789abcdef0123456789",
            &"a".repeat(31),
        ] {
            assert!(RunLock::acquire(ws.path(), bad, None).is_err(), "{bad}");
        }
        assert!(!ws.path().join("locks").exists());
    }
}
