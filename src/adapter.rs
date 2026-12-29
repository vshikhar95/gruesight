//! The adapter child process: one JSON request line out, one response line back.

use crate::protocol::*;
use anyhow::{Context, Result, anyhow, bail};
use serde::de::DeserializeOwned;
use std::collections::HashSet;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::os::unix::process::CommandExt;
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering};
use std::time::Duration;

/// Spawn adapters in their own process group (`killpg` can then take one adapter and what it started, and nothing
/// else). Set once by the processes that kill an adapter on a deadline, the daemon and `lint --probes`; every other
/// command keeps the adapter in the caller's group, so a Ctrl-C at a terminal still reaches it.
static OWN_GROUP: AtomicBool = AtomicBool::new(false);

pub fn set_own_process_group(on: bool) {
    OWN_GROUP.store(on, Ordering::SeqCst);
}

/// How many adapters spawned under `OWN_GROUP` are alive in this process. The daemon watches ONE adapter with its
/// deadline, so a second one while the first lives is refused: no adapter in the daemon may run unwatched.
// No test: the own-group flag is process-wide and the crate has no lib, so a test would have to flip it inside the bin's
// shared unit-test process, where it would make parallel tests spawn into their own groups and trip this very check.
static LIVE_OWN: AtomicUsize = AtomicUsize::new(0);

/// The process group of the live own-group adapter (0: none). The daemon's rebuild timer kills it before it
/// exits, since the adapter is in its own group and would outlive the daemon.
static OWN_PGID: AtomicI32 = AtomicI32::new(0);

/// Kill the own-group adapter's group, if one is live. Last resort for a process that is about to exit.
// ponytail: racy against a reap by design (the caller exits right after); a pid reused in that window is the ceiling
pub fn kill_own_group() {
    let pg = OWN_PGID.load(Ordering::SeqCst);
    if pg > 0 {
        // SAFETY: killpg only signals.
        unsafe { libc::killpg(pg, libc::SIGKILL) };
    }
}

/// The adapter answered with an `error` response: it refused the request and is still talking (`lint --probes`
/// tells that apart from a crash or a broken line).
#[derive(Debug)]
pub struct Refused(String);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refused {}

pub struct Adapter {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
    /// Kept after `hello` so `reset` can validate its opening events.
    hello: Option<Hello>,
    /// The step deadline's watch, once the daemon installs one: told before this adapter's child is reaped or killed.
    watch: Option<Arc<crate::deadline::Watch>>,
    /// Counted in `LIVE_OWN` (spawned under `OWN_GROUP`).
    own: bool,
}

impl Adapter {
    /// Spawn the adapter and complete the `hello` handshake.
    pub fn spawn(argv: &[String], cwd: &Path) -> Result<(Adapter, Hello)> {
        let mut adapter = Adapter::spawn_raw(argv, cwd)?;
        let hello: Hello = adapter.call(Op::Hello)?;
        validate_hello(&hello)?;
        adapter.hello = Some(hello.clone());
        Ok((adapter, hello))
    }

    /// Spawn without the handshake (`lint` checks `hello` itself).
    pub fn spawn_raw(argv: &[String], cwd: &Path) -> Result<Adapter> {
        let (prog, args) = argv.split_first().context("adapter command is empty")?;
        // PLAYTRACE_ADAPTER_STDERR=<path>: append the adapter's stderr to that file (a file, never a pipe) instead of
        // inheriting it, so a noisy adapter's log never reaches an agent reading the CLI's output.
        let stderr = match std::env::var_os("PLAYTRACE_ADAPTER_STDERR").filter(|p| !p.is_empty()).map(PathBuf::from).or_else(crate::lexicon::adapter_stderr_default) {
            Some(p) => Stdio::from(std::fs::OpenOptions::new().create(true).append(true).open(&p).with_context(|| crate::player_text::opening(&p))?),
            None => Stdio::inherit(), // never piped: an undrained stderr pipe deadlocks
        };
        let mut cmd = Command::new(prog);
        let own = OWN_GROUP.load(Ordering::SeqCst);
        if own {
            if LIVE_OWN.fetch_add(1, Ordering::SeqCst) > 0 {
                LIVE_OWN.fetch_sub(1, Ordering::SeqCst);
                bail!("a second adapter was spawned in the daemon while one is alive: only one adapter is under the step deadline");
            }
            cmd.process_group(0);
        }
        let child = cmd
            .args(args)
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(stderr)
            .spawn()
            .with_context(|| format!("spawning adapter {argv:?} in {}", cwd.display()));
        let mut child = match child {
            Ok(c) => c,
            Err(e) => {
                if own {
                    LIVE_OWN.fetch_sub(1, Ordering::SeqCst);
                }
                return Err(e);
            }
        };
        if own {
            OWN_PGID.store(child.id() as i32, Ordering::SeqCst);
        }
        let stdin = child.stdin.take().expect("piped stdin");
        let stdout = BufReader::new(child.stdout.take().expect("piped stdout"));
        Ok(Adapter { child, stdin, stdout, next_id: 1, hello: None, watch: None, own })
    }

    /// One request, the response payload unparsed.
    pub fn raw(&mut self, op: Op) -> Result<serde_json::Value> {
        self.call(op)
    }

    fn call<T: DeserializeOwned>(&mut self, op: Op) -> Result<T> {
        let name = op_name(&op);
        let id = self.next_id;
        self.next_id += 1;
        let line = serde_json::to_string(&Request { id, op })?;
        if writeln!(self.stdin, "{line}").and_then(|_| self.stdin.flush()).is_err() {
            return Err(self.died(name));
        }
        let mut buf = String::new();
        match self.stdout.read_line(&mut buf) {
            Ok(0) | Err(_) => return Err(self.died(name)),
            Ok(_) => {}
        }
        let resp: Response = serde_json::from_str(&buf)
            .with_context(|| format!("adapter sent an invalid response to {name}: {}", buf.trim_end()))?;
        let is_err = matches!(resp.outcome, Outcome::Error(_));
        if resp.id != Some(id) && !(resp.id.is_none() && is_err) {
            bail!("adapter answered request {id} ({name}) with id {:?}", resp.id);
        }
        match resp.outcome {
            Outcome::Error(e) => {
                let code = serde_json::to_value(e.code)?;
                Err(Refused(format!("adapter error on {name} ({}): {}", code.as_str().unwrap_or("?"), e.message)).into())
            }
            Outcome::Ok(v) => serde_json::from_value(v).with_context(|| format!("adapter sent an invalid {name} payload")),
        }
    }

    /// Put this adapter under the daemon's step deadline: its process group is the kill target.
    pub fn watch(&mut self, w: Arc<crate::deadline::Watch>) {
        w.attach(self.child.id() as libc::pid_t);
        self.watch = Some(w);
    }

    /// Before any wait or kill of the child: the deadline watch must not signal a pid that is about to be reaped.
    fn retire(&self) {
        if self.own {
            OWN_PGID.store(0, Ordering::SeqCst);
        }
        if let Some(w) = &self.watch {
            w.retire();
        }
    }

    fn died(&mut self, during: &str) -> anyhow::Error {
        let killed = self.watch.as_ref().is_some_and(|w| w.fired());
        self.retire();
        match self.reap() {
            Ok(Some(status)) if killed => anyhow!("adapter killed by the step deadline during {during} ({status})"),
            Ok(Some(status)) => anyhow!("adapter exited unexpectedly during {during} ({status})"),
            Ok(None) => anyhow!("adapter closed its pipe during {during} but did not exit within 2 s; killed"),
            Err(e) => anyhow!("adapter died during {during}: {e}"),
        }
    }

    /// Wait up to 2 s for the child to exit, else SIGKILL and reap it (`None`). Call `retire` first.
    fn reap(&mut self) -> std::io::Result<Option<ExitStatus>> {
        let pid = self.child.id() as libc::pid_t;
        let (tx, rx) = std::sync::mpsc::channel();
        // wait() blocks in a scoped thread; on timeout SIGKILL makes it return and the scope joins it
        std::thread::scope(|sc| {
            sc.spawn(|| tx.send(self.child.wait()));
            match rx.recv_timeout(Duration::from_secs(2)) {
                Ok(r) => r.map(Some),
                Err(_) => {
                    // SAFETY: pid is our still-unreaped child (the waiter hasn't returned).
                    unsafe { libc::kill(pid, libc::SIGKILL) };
                    Ok(None)
                }
            }
        })
    }

    /// Reset; returns the validated tick-0 events (usually none).
    pub fn reset(&mut self, seed: u32, start: &str, settings: &Object) -> Result<Vec<Event>> {
        let r: ResetResponse = self.call(Op::Reset { seed, start: start.into(), settings: settings.clone() })?;
        if r.tick != 0 {
            bail!("adapter reset to tick {}, expected 0", r.tick);
        }
        if let Some(hello) = &self.hello {
            check_events(hello, &r.events, 0, 0)?;
        }
        Ok(r.events)
    }

    /// Step from `prev` and validate the response against the contract.
    pub fn step(&mut self, hello: &Hello, buttons: &[String], frames: u32, prev: u64) -> Result<Vec<Event>> {
        let r: StepResponse = self.call(Op::Step { buttons: buttons.to_vec(), frames })?;
        let end = prev + u64::from(frames);
        if r.tick != end {
            bail!("adapter stepped to tick {} from {prev} with {frames} frames, expected {end}", r.tick);
        }
        check_events(hello, &r.events, prev + 1, end)?;
        Ok(r.events)
    }

    pub fn perceive(&mut self, mode: Mode) -> Result<Perception> {
        let p: Perception = self.call(Op::Perceive { mode })?;
        if crate::provenance::text_mismatch(&p) {
            static WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            if !WARNED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                crate::lexicon::warn(&format!("warning: perception.text at tick {} is not the join of perception.lines with \"\\n\"; the core reads text", p.tick));
            }
        }
        Ok(p)
    }

    pub fn state_hash(&mut self) -> Result<StateHashResponse> {
        self.call(Op::StateHash)
    }

    pub fn state_dump(&mut self) -> Result<StateDumpResponse> {
        self.call(Op::StateDump)
    }

    pub fn layout(&mut self) -> Result<LayoutResponse> {
        self.call(Op::Layout)
    }

    /// Send `quit` and wait briefly for a clean exit; kill otherwise.
    pub fn quit(self) -> Result<()> {
        self.quit_status().map(|_| ())
    }

    /// `quit`, also returning the `ok` payload and the exit status.
    pub fn quit_status(mut self) -> Result<(serde_json::Value, ExitStatus)> {
        let ok: serde_json::Value = self.call(Op::Quit)?;
        self.retire();
        match self.reap()? {
            Some(status) => Ok((ok, status)),
            None => bail!("adapter did not exit within 2 s of quit"),
        }
    }
}

impl Drop for Adapter {
    fn drop(&mut self) {
        self.retire();
        let _ = self.child.kill();
        let _ = self.child.wait();
        if self.own {
            LIVE_OWN.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

fn op_name(op: &Op) -> &'static str {
    match op {
        Op::Hello => "hello",
        Op::Reset { .. } => "reset",
        Op::Step { .. } => "step",
        Op::Perceive { .. } => "perceive",
        Op::StateHash => "state_hash",
        Op::Layout => "layout",
        Op::StateDump => "state_dump",
        Op::Quit => "quit",
    }
}

pub fn validate_hello(h: &Hello) -> Result<()> {
    if h.protocol != PROTOCOL && h.protocol != PROTOCOL_ALIAS {
        bail!("adapter speaks {:?}, core speaks {PROTOCOL:?}", h.protocol);
    }
    if h.tick_rate == 0 {
        bail!("adapter tick_rate is 0");
    }
    if h.starts.is_empty() {
        bail!("adapter declares no starts");
    }
    if let Some(s) = h.continuous_starts.iter().find(|s| !h.starts.contains(s)) {
        bail!("adapter lists continuous start {s:?} that is not in starts");
    }
    let mut seen = HashSet::new();
    if let Some(b) = h.buttons.iter().find(|b| !seen.insert(b.as_str())) {
        bail!("adapter declares button {b:?} twice");
    }
    let mut seen = HashSet::new();
    for k in &h.event_kinds {
        if CoreKind::ALL.iter().any(|c| c.name() == k.kind) {
            bail!("adapter declares core-reserved event kind {:?}", k.kind);
        }
        if !seen.insert(k.kind.as_str()) {
            bail!("adapter declares event kind {:?} twice", k.kind);
        }
    }
    Ok(())
}

/// Events must lie in `lo..=hi` in non-decreasing order, use declared kinds, and carry valid
/// standard data. Shared by `step` (`prev+1..=end`), `reset` (`0..=0`) and `lint`.
pub fn check_events(hello: &Hello, events: &[Event], lo: u64, hi: u64) -> Result<()> {
    let mut last = lo;
    for e in events {
        if e.tick < last || e.tick > hi {
            bail!("adapter emitted {:?} at tick {} outside {lo}..={hi} or out of order", e.kind, e.tick);
        }
        last = e.tick;
        let Some(decl) = hello.event_kinds.iter().find(|k| k.kind == e.kind) else {
            bail!("adapter emitted undeclared event kind {:?} at tick {}", e.kind, e.tick);
        };
        if let Some(std) = decl.standard
            && let Err(err) = StandardEvent::parse(std, &e.data)
        {
            let std = serde_json::to_value(std)?;
            bail!("adapter emitted {:?} (standard {std}) at tick {} with invalid data {}: {err}", e.kind, e.tick, e.data);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hello(protocol: &str) -> Hello {
        serde_json::from_value(serde_json::json!({
            "protocol": protocol, "game": "g", "game_version": "1", "tick_rate": 60, "screen": {"w": 1, "h": 1},
            "buttons": [], "event_kinds": [], "capabilities": [], "starts": ["a"]
        }))
        .unwrap()
    }

    #[test]
    fn protocol_one_and_its_zero_alias_are_accepted() {
        assert!(validate_hello(&hello("playtrace/1")).is_ok());
        assert!(validate_hello(&hello("playtrace/0")).is_ok());
        assert!(validate_hello(&hello("playtrace/2")).is_err());
    }
}
