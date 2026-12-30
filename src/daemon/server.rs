//! `daemon serve`: the process that holds a run's engine, its lock and its socket: the request loop with its idle timeout and the
//! step deadline. May depend on the protocol types in `super` and the handlers in `ops`; the client half does not appear here.

use super::ops::{failure_reply, handle};
use super::{EXIT_SERVED, Request, socket_path};
use crate::config::Game;
use crate::outcome::Stats;
use crate::player_text;
use crate::run::Run;
use crate::run_store::Held;
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub(super) struct RemoveOnDrop(PathBuf);
impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

// ---------------------------------------------------------------- the server

/// Who answers: an engine, or (for a run that is closed) nothing but the lock and the database.
pub(super) enum Holder {
    Engine(Box<Run>),
    Closed(Box<Held>),
}

impl Holder {
    pub(super) fn store(&self) -> (&rusqlite::Connection, &str) {
        match self {
            Holder::Engine(r) => r.store_ref().expect("a served run is linked to its store"),
            Holder::Closed(h) => (&h.conn, h.id.as_str()),
        }
    }

    pub(super) fn tick(&self) -> u64 {
        match self {
            Holder::Engine(r) => r.tick,
            Holder::Closed(h) => h.row.tick,
        }
    }

    /// The run's row as the database has it now.
    pub(super) fn row(&self) -> Result<crate::store::runs::RunRow> {
        let (conn, id) = self.store();
        crate::store::runs::read_run(conn, id)?
            .with_context(|| format!("run {id} vanished from the database"))
    }
}

/// What the loop does after replying.
pub(super) enum Next {
    Go,
    /// Close up and exit; the reply is sent after the socket is gone and the engine is stopped.
    Finish,
    /// The call failed (the engine is gone or stale): exit after the reply.
    Dead,
}

/// What `handle` needs from `serve`.
pub(super) struct Ctx {
    pub(super) dir: PathBuf,
}

pub(super) fn serve(
    dir: &Path,
    game: Option<&Path>,
    idle_secs: u64,
    ready_secs: Option<u64>,
) -> Result<()> {
    let game_flag = game;
    // Only the daemon kills an adapter on a deadline, so only its adapters get their own process group.
    crate::adapter::set_own_process_group(true);
    let dir = dir
        .canonicalize()
        .with_context(|| format!("{}", dir.display()))?;
    let (step_secs, rebuild_default) = crate::settings::daemon_timing(&dir);
    let rebuild_secs = ready_secs.unwrap_or(rebuild_default);
    // The replay's own budget: a replay that wedges ends this process instead of leaving it behind its starter.
    let ready = Arc::new(AtomicBool::new(false));
    {
        let ready = ready.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(rebuild_secs));
            if !ready.load(Ordering::SeqCst) {
                eprintln!("the run was not rebuilt within {rebuild_secs} s; giving up");
                // The adapter is in its own process group and would outlive this process: take it with us.
                crate::adapter::kill_own_group();
                std::process::exit(1);
            }
        });
    }
    // The lock settles who serves, and it is taken before anything is rebuilt or replayed: no waiting.
    let held = match Held::take(&dir, game_flag, None) {
        Ok(h) => h,
        Err(e) if crate::outcome::code_of(&e) == Some("run_busy") => {
            eprintln!(
                "run {} is already served: another process holds its lock (`playtrace daemon stop {}` stops its daemon)",
                dir.display(),
                dir.display()
            );
            std::process::exit(EXIT_SERVED);
        }
        Err(e) => return Err(e),
    };
    let sock = socket_path(&held.workspace, &held.id)?;
    let g = Game::for_run(&dir, game)?;
    // what the player reads: this run's lexicon, and no path under a role or a lexicon
    if let Some(h) = crate::settings::header_of(&dir) {
        crate::lexicon::install_run(Some(&g.dir), &dir, None, &h)?;
    }
    let watch = crate::deadline::Watch::spawn();
    let mut holder = if held.row.closed {
        Holder::Closed(Box::new(held))
    } else {
        // The daemon holds the run's engine, and so its lock, for its whole life: it is the only committer.
        let mut run = Run::acquire_held(held, &dir, game_flag, true)?;
        run.watch(watch.clone());
        Holder::Engine(Box::new(run))
    };
    let _ = std::fs::remove_file(&sock); // stale: we hold the lock, so no live daemon owns it
    let listener =
        UnixListener::bind(&sock).with_context(|| format!("binding {}", sock.display()))?;
    {
        // No race: the parent directory is verified ours and 0700, so nobody else can swap the path.
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&sock, std::fs::Permissions::from_mode(0o600))?;
    }
    // Every exit path removes the socket BEFORE the lock is released (the holder is finished after this guard is
    // dropped explicitly), so a successor's socket is never unlinked by its predecessor.
    let mut guard = Some(RemoveOnDrop(sock));
    eprintln!(
        "serving {} at tick {} (pid {})",
        dir.display(),
        holder.tick(),
        std::process::id()
    );
    ready.store(true, Ordering::SeqCst);
    {
        let mut out = std::io::stdout().lock();
        writeln!(out, "ready {}", holder.tick())?;
        out.flush()?;
    }
    let ctx = Ctx { dir: dir.clone() };
    // The end of the latest timed request (or readiness).
    let mut last = Instant::now();
    let step_limit = Duration::from_secs(step_secs);
    loop {
        // Poll rather than block in `accept`: the idle exit must not depend on the socket path still existing.
        if !wait_readable(&listener, Duration::from_secs(idle_secs), last)? {
            eprintln!("idle for {idle_secs}s; exiting");
            drop(guard.take());
            return finish_timed(holder, &watch, step_limit);
        }
        let (stream, _) = listener.accept()?;
        stream.set_read_timeout(Some(Duration::from_secs(10)))?;
        let mut line = String::new();
        // bounded read so a junk client can't wedge the loop or eat memory
        if BufReader::new(&stream)
            .take(1 << 20)
            .read_line(&mut line)
            .is_err()
        {
            continue;
        }
        let (resp, next) = match serde_json::from_str::<Request>(&line) {
            Ok(req) => {
                let timed = !matches!(req, Request::Ping | Request::Head);
                if timed {
                    watch.arm(step_limit)?; // a dead watcher ends the daemon loudly: no call runs without a deadline
                }
                let (mut resp, mut next) = handle(&mut holder, &ctx, req);
                if timed {
                    // Race 1 (see deadline.rs): disarm under the watcher's lock. If the kill was sent during a call that
                    // nothing else turned into a failure (a read), the call is over and so is the run.
                    let fired = watch.disarm();
                    if fired
                        && matches!(next, Next::Go)
                        && let Holder::Engine(run) = &mut holder
                    {
                        let e = run.deadline_passed();
                        (resp, next) =
                            (failure_reply(run, &e, &Stats::default(), &ctx), Next::Dead);
                    }
                    last = Instant::now(); // status checks don't keep it alive
                }
                (resp, next)
            }
            Err(e) => (
                json!({"err": "usage", "text": crate::lexicon::player_text(player_text::fill(player_text::OP_BAD_REQUEST, &[("why", &e.to_string())]).as_str()), "code": "usage", "exit": 1}),
                Next::Go,
            ),
        };
        match next {
            Next::Go => {
                let _ = send(&stream, &resp);
            }
            Next::Finish => {
                drop(guard.take()); // the socket goes first, then the lock
                let r = finish_timed(holder, &watch, step_limit); // a wedged adapter's quit is under the deadline too
                let _ = send(&stream, &resp);
                // The reply stands (the step and its close are one commit); a failure to stop the adapter is
                // logged here and is the daemon's exit status.
                return r.context("the run's adapter did not stop cleanly after the close");
            }
            Next::Dead => {
                drop(guard.take());
                drop(holder); // the lock is free before the client hears the news: a starter that follows is not told "served"
                let _ = send(&stream, &resp);
                return Ok(());
            }
        }
    }
}

/// Stop the engine (the run stays as it is in the store) and release the lock. An engine-less holder has nothing to stop.
/// An error here is the adapter's quit failing: every reply that matters was decided before it.
pub(super) fn finish(holder: Holder) -> Result<()> {
    match holder {
        Holder::Engine(run) => run.finish(false),
        Holder::Closed(_) => Ok(()),
    }
}

/// `finish`, with the step deadline armed: the adapter's `quit` can wedge like any other call.
pub(super) fn finish_timed(
    holder: Holder,
    watch: &crate::deadline::Watch,
    limit: Duration,
) -> Result<()> {
    watch.arm(limit)?;
    let r = finish(holder);
    watch.disarm();
    r
}

/// Waits for a connection on `listener`; `false` once `idle` has passed since `last`.
fn wait_readable(listener: &UnixListener, idle: Duration, last: Instant) -> std::io::Result<bool> {
    let mut fd = libc::pollfd {
        fd: listener.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    loop {
        let left = idle.saturating_sub(last.elapsed());
        if left.is_zero() {
            return Ok(false);
        }
        // whole ms, rounded up, so the last fraction of a millisecond is not a busy loop
        let ms = left
            .as_nanos()
            .div_ceil(1_000_000)
            .min(libc::c_int::MAX as u128) as libc::c_int;
        // SAFETY: one valid pollfd, and the listener outlives the call.
        match unsafe { libc::poll(&mut fd, 1, ms) } {
            0 => {}
            n if n > 0 => return Ok(true),
            _ => {
                let e = std::io::Error::last_os_error();
                if e.kind() != std::io::ErrorKind::Interrupted {
                    return Err(e);
                }
            }
        }
    }
}

pub(super) fn send(mut s: &UnixStream, r: &Value) -> std::io::Result<()> {
    writeln!(
        s,
        "{}",
        serde_json::to_string(r).expect("a reply serializes")
    )
}
