//! The step deadline: a watcher thread that kills the adapter's process group when one call has kept it busy for
//! too long (design D9 item 5), without being able to hit the daemon, a later run's adapter, or a commit.
//!
//! The adapter runs in its own process group (`adapter::set_own_process_group`), so `killpg(pgid)` takes the
//! adapter and anything it spawned and nothing else. All the state sits behind ONE mutex, and the watcher
//! kills while holding it. That is what makes the three races below come out right.
//!
//! **Race 1: the kill lands after the call finished.** The engine thread calls `disarm` (or `fence`) when the
//! call is over. Both take the mutex, so either the watcher fired first (then `disarm` returns `true` and the
//! caller treats the call as killed) or the call is disarmed and the watcher can no longer fire for it: after
//! `disarm` returns there is no pending kill. The deadline is re-read from the state after every wake, so a
//! kill is never sent for a deadline that was disarmed or replaced while the watcher slept.
//!
//! **Race 2: the kill races a commit.** `Run::commit_call` calls `fence` after the tick is sealed and before the
//! commit. Under the mutex it either finds the kill already sent (`false`: nothing is committed, the run is
//! closed `adapter_failed`) or disarms the call (`true`): from then on no kill can be sent for this call, so a
//! commit that is in flight, or has landed, stands and its receipt is the reply. The kill signals only the
//! adapter's group, never the database, so even a kill sent just before the fence cannot corrupt a commit; the
//! fence decides, deterministically, which side wins.
//!
//! **Race 3: pid reuse after the adapter exited.** A group id is the adapter's pid. `killpg` on it is safe only
//! while that child has not been reaped (an unreaped child, even a dead one, keeps its pid). So the adapter
//! calls `retire` before every point that reaps or kills its child (`died`, `quit`, `Drop`); `retire` takes the
//! mutex and clears the pid for good, and the watcher never signals a retired watch. There is no window between
//! the reap and the retire in which the watcher could still fire, because the reap comes after the retire.

use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

#[derive(Default)]
struct State {
    /// The adapter's process group id (its pid); `None` before it is attached and after `retire`.
    pgid: Option<libc::pid_t>,
    /// When the armed call runs out; `None` when no call is armed.
    due: Option<Instant>,
    /// The watcher sent the kill for the call that is (or was) armed.
    fired: bool,
    stop: bool,
    /// The watcher thread is running. It is cleared when the thread ends for any reason (a panic included), and
    /// `arm` then fails: a daemon whose watcher is gone must not go on stepping with no deadline.
    alive: bool,
}

pub struct Watch {
    state: Mutex<State>,
    wake: Condvar,
}

impl Watch {
    /// A watch with its watcher thread. The thread ends with `shutdown` (or with the process).
    pub fn spawn() -> Arc<Watch> {
        let w = Arc::new(Watch {
            state: Mutex::new(State {
                alive: true,
                ..State::default()
            }),
            wake: Condvar::new(),
        });
        let t = w.clone();
        std::thread::spawn(move || {
            struct Gone(Arc<Watch>);
            impl Drop for Gone {
                fn drop(&mut self) {
                    self.0.lock().alive = false;
                }
            }
            let t = Gone(t);
            t.0.watch();
        });
        w
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn watch(&self) {
        let mut s = self.lock();
        loop {
            if s.stop {
                return;
            }
            match s.due {
                None => s = self.wake.wait(s).unwrap_or_else(|e| e.into_inner()),
                Some(due) => {
                    let now = Instant::now();
                    if now < due {
                        s = self
                            .wake
                            .wait_timeout(s, due - now)
                            .unwrap_or_else(|e| e.into_inner())
                            .0;
                        continue; // re-read: it may have been disarmed or re-armed meanwhile
                    }
                    s.due = None;
                    if let Some(pg) = s.pgid {
                        // SAFETY: killpg only signals; `pg` is the group of a child that is not yet reaped (see race 3),
                        // and the mutex is held, so `retire` cannot run between the check and the signal.
                        unsafe { libc::killpg(pg, libc::SIGKILL) };
                        s.fired = true;
                    }
                }
            }
        }
    }

    /// The adapter's group. Called once the adapter is spawned.
    pub fn attach(&self, pgid: libc::pid_t) {
        self.lock().pgid = Some(pgid);
    }

    /// Start timing one call: it may keep the adapter busy for `limit`. Fails when the watcher thread is gone, so
    /// a call never runs with a deadline that nobody enforces.
    pub fn arm(&self, limit: Duration) -> anyhow::Result<()> {
        let mut s = self.lock();
        anyhow::ensure!(
            s.alive,
            "the step deadline's watcher thread is gone: refusing to run a call with no deadline"
        );
        s.fired = false;
        s.due = Some(Instant::now() + limit);
        self.wake.notify_all();
        Ok(())
    }

    /// The call is over. Returns whether the watcher killed the adapter during it.
    pub fn disarm(&self) -> bool {
        let mut s = self.lock();
        s.due = None;
        self.wake.notify_all();
        s.fired
    }

    /// The commit fence: `true` when the call is disarmed and nothing can kill it from now on; `false` when the
    /// kill was already sent (then nothing may be committed).
    pub fn fence(&self) -> bool {
        let mut s = self.lock();
        if s.fired {
            return false;
        }
        s.due = None;
        self.wake.notify_all();
        true
    }

    /// Whether the kill was sent during the latest armed call.
    pub fn fired(&self) -> bool {
        self.lock().fired
    }

    /// The adapter's pid is about to be reaped or killed by its owner: never signal the group again.
    pub fn retire(&self) {
        let mut s = self.lock();
        s.pgid = None;
        s.due = None;
    }

    #[cfg(test)]
    pub fn shutdown(&self) {
        self.lock().stop = true;
        self.wake.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::CommandExt;
    use std::process::{Child, Command};

    fn sleeper() -> Child {
        Command::new("sleep")
            .arg("30")
            .process_group(0)
            .spawn()
            .unwrap()
    }

    fn alive(c: &mut Child) -> bool {
        c.try_wait().unwrap().is_none()
    }

    /// Poll `cond` for up to 20 s: a loaded machine delays a thread, it must not fail a test.
    fn eventually(mut cond: impl FnMut() -> bool) -> bool {
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(20) {
            if cond() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        cond()
    }

    #[test]
    fn an_armed_call_that_runs_out_is_killed() {
        let w = Watch::spawn();
        let mut c = sleeper();
        w.attach(c.id() as libc::pid_t);
        w.arm(Duration::from_millis(50)).unwrap();
        assert!(eventually(|| !alive(&mut c)), "the group was killed");
        assert!(w.fired() && w.disarm());
        assert!(!w.fence(), "after a kill the fence refuses");
        w.shutdown();
    }

    /// Race 1: disarmed in time, so nothing fires later. The limit is far above the time `disarm` takes, and the
    /// wait that follows is longer than the limit, so a deadline that was not really cancelled would fire inside it.
    #[test]
    fn a_call_that_finished_in_time_is_never_killed() {
        let w = Watch::spawn();
        let mut c = sleeper();
        w.attach(c.id() as libc::pid_t);
        w.arm(Duration::from_secs(2)).unwrap();
        assert!(!w.disarm());
        std::thread::sleep(Duration::from_millis(2600));
        assert!(alive(&mut c) && !w.fired());
        // and re-arming starts a fresh deadline, not the old one
        w.arm(Duration::from_secs(30)).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        assert!(alive(&mut c));
        w.disarm();
        c.kill().unwrap();
        c.wait().unwrap();
        w.shutdown();
    }

    /// Race 2: the fence ends the call's exposure; a deadline that would have passed during the commit does nothing.
    #[test]
    fn the_fence_decides_between_a_commit_and_a_kill() {
        let w = Watch::spawn();
        let mut c = sleeper();
        w.attach(c.id() as libc::pid_t);
        w.arm(Duration::from_secs(2)).unwrap();
        assert!(w.fence(), "fence first: the commit may go ahead");
        std::thread::sleep(Duration::from_millis(2600)); // the deadline passes while the "commit" runs
        assert!(alive(&mut c) && !w.disarm());
        c.kill().unwrap();
        c.wait().unwrap();
        w.shutdown();
    }

    /// Race 3: a retired watch never signals, even if a call is still armed when the child is reaped.
    #[test]
    fn a_retired_watch_never_signals_a_reused_pid() {
        let w = Watch::spawn();
        let mut victim = sleeper(); // stands for the unrelated process that got the pid
        let mut gone = sleeper();
        w.attach(victim.id() as libc::pid_t); // as if `gone`'s pid had been reused by `victim`
        w.arm(Duration::from_secs(2)).unwrap();
        w.retire(); // the owner reaps its child
        gone.kill().unwrap();
        gone.wait().unwrap();
        std::thread::sleep(Duration::from_millis(2600));
        assert!(alive(&mut victim) && !w.fired());
        victim.kill().unwrap();
        victim.wait().unwrap();
        w.shutdown();
    }

    #[test]
    fn arm_fails_loudly_when_the_watcher_is_gone() {
        let w = Watch::spawn();
        assert!(w.arm(Duration::from_secs(1)).is_ok());
        w.disarm();
        w.shutdown();
        assert!(
            eventually(|| w.arm(Duration::from_secs(1)).is_err()),
            "a watcher that ended must make `arm` fail"
        );
        assert!(
            w.arm(Duration::from_secs(1))
                .unwrap_err()
                .to_string()
                .contains("watcher thread is gone")
        );
    }
}
