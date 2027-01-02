//! The connector side of the MCP step contract: `step`, `look` and `help` talk to the run's
//! daemon directly, and the connector keeps the last receipt as *pending* until it knows the player saw it.
//!
//! The state is in memory only, and the daemon knows nothing of it:
//! - `head`: the sequence of the last receipt this connector holds (what a `step` sends as `prior_seq`);
//! - `pending`: the last receipt and the id of the request that carried it (`None` after a start or a resync);
//! - `unseen`: the pending receipt may not have reached the model (a cancellation named its request, or this connector
//!   started on a run that already had steps);
//! - `cancelled`: the ids of the last 64 cancelled requests.
//!
//! Every sentence it adds is in `player_text`.
//!
//! Two locks, never held together across I/O: `io` serialises calls (`try_lock`: a second call is `step_busy`), and `st`
//! guards the state for a few instructions at a time. `on_cancelled` takes only `st`, with no `.await`, so it can never
//! wait for a step that is running. See the table in PROTOCOL.md "MCP player server".

use crate::daemon::ViewOpts;
use crate::player::{ToolOut, envelope};
use crate::player_text::{self as text, Knobs, PlayerText, Tpl};
use crate::store::commit::{Receipt, normalise_action};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::{Mutex, TryLockError};
use std::time::{Duration, Instant};

/// The nested timeouts of one run, computed in one place: the step deadline and the rebuild budget fit inside
/// the connector's wait for a daemon reply, which fits inside the client's per-call tool timeout.
#[derive(Debug, PartialEq, Eq, serde::Serialize)]
pub struct Timeouts {
    pub step_deadline_secs: u64,
    pub rebuild_secs: u64,
    pub connector_wait_secs: u64,
    pub client_tool_timeout_ms: u64,
}

/// Margin between two levels of the nest, seconds.
const MARGIN_SECS: u64 = 60;

pub fn timeouts(step_deadline_secs: u64, rebuild_secs: u64) -> Timeouts {
    let connector_wait_secs = step_deadline_secs + rebuild_secs + MARGIN_SECS;
    Timeouts {
        step_deadline_secs,
        rebuild_secs,
        connector_wait_secs,
        client_tool_timeout_ms: (connector_wait_secs + MARGIN_SECS) * 1000,
    }
}

/// The request a call answers: its id, and whether the client has cancelled it by now.
pub struct Req {
    pub id: String,
    pub cancelled: Box<dyn Fn() -> bool + Send>,
    /// The client's own id of the tool call, when it sends one: stored with the step, so its turn can be joined to it exactly.
    pub tool_use_id: Option<String>,
}

impl Req {
    /// A call with no client behind it (the built-in tool loop, the surface probe).
    pub fn local() -> Req {
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        Req {
            id: format!(
                "local-{}",
                N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ),
            cancelled: Box::new(|| false),
            tool_use_id: None,
        }
    }
}

struct Pending {
    /// `None` for a receipt read from the store (start-up, resync).
    id: Option<String>,
    receipt: Receipt,
}

#[derive(Default)]
struct State {
    inited: bool,
    head: u64,
    tick: u64,
    pending: Option<Pending>,
    unseen: bool,
    cancelled: VecDeque<String>,
}

const CANCELLED_KEPT: usize = 64;

pub struct Connector {
    bin: PathBuf,
    run: PathBuf,
    game: Option<PathBuf>,
    role: String,
    transport: &'static str,
    sock: PathBuf,
    /// The run's settings a player can feel (the budget line).
    knobs: Knobs,
    /// The per-call `view` object of a request.
    view: Value,
    /// The player session of the calls (`record::open`); 0 until one is set.
    session: std::sync::atomic::AtomicU64,
    /// The whole call's budget for reaching the daemon: both exchanges and a daemon start fit inside it.
    wait: Duration,
    /// The most a daemon start may take (the run's `rebuild_secs`).
    rebuild: Duration,
    /// `GRUESIGHT_RESUMED=1` (players/codex/run-child.sh, `codex exec resume`): the model's thread has already seen the run's last result.
    resumed: bool,
    io: Mutex<()>,
    st: Mutex<State>,
}

/// Why a request got no usable answer.
struct Unanswered;

impl Connector {
    pub fn new(
        bin: PathBuf,
        run: PathBuf,
        game: Option<PathBuf>,
        role: String,
        transport: &'static str,
        view: ViewOpts,
        knobs: Knobs,
    ) -> anyhow::Result<Connector> {
        let sock = crate::daemon::socket_for(&run, game.as_deref())?;
        let (deadline, rebuild) = crate::settings::daemon_timing(&run);
        let wait = Duration::from_secs(timeouts(deadline, rebuild).connector_wait_secs);
        let resumed = std::env::var_os("GRUESIGHT_RESUMED").is_some_and(|v| v == "1");
        Ok(Connector {
            bin,
            run,
            game,
            role,
            transport,
            sock,
            knobs,
            view: serde_json::to_value(view)?,
            session: Default::default(),
            wait,
            rebuild: Duration::from_secs(rebuild),
            resumed,
            io: Mutex::new(()),
            st: Mutex::new(State::default()),
        })
    }

    /// A connector that talks to nothing (unit tests of argument checks).
    #[cfg(test)]
    pub fn dummy() -> Connector {
        Connector {
            bin: "/nonexistent/gruesight".into(),
            run: "/nonexistent/run".into(),
            game: None,
            role: "player".into(),
            transport: "mcp",
            sock: "/nonexistent/sock".into(),
            knobs: Knobs::default(),
            view: json!({}),
            session: Default::default(),
            wait: Duration::from_secs(1),
            rebuild: Duration::from_secs(1),
            resumed: false,
            io: Mutex::new(()),
            st: Mutex::new(State::default()),
        }
    }

    pub fn set_transport(&mut self, t: &'static str) {
        self.transport = t;
    }

    fn with<R>(&self, f: impl FnOnce(&mut State) -> R) -> R {
        f(&mut self.st.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// A cancellation notification named request `id`. No `.await` and no I/O: it takes `st` for a moment and returns.
    pub fn on_cancelled(&self, id: &str) {
        self.with(|s| {
            if !s.cancelled.iter().any(|c| c == id) {
                s.cancelled.push_back(id.to_owned());
                if s.cancelled.len() > CANCELLED_KEPT {
                    s.cancelled.pop_front();
                }
            }
            if s.pending
                .as_ref()
                .is_some_and(|p| p.id.as_deref() == Some(id))
            {
                s.unseen = true;
            }
        });
    }

    pub fn set_session(&self, n: u64) {
        self.session.store(n, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn session(&self) -> Option<u64> {
        Some(self.session.load(std::sync::atomic::Ordering::Relaxed)).filter(|n| *n > 0)
    }

    fn view(&self) -> Value {
        let mut view = self.view.clone();
        if let Some(n) = self.session() {
            view["session"] = json!(n);
        }
        view
    }

    // ------------------------------------------------------------------ the three tools

    pub fn step(&self, action: &str, req: &Req) -> ToolOut {
        let norm = normalise_action(action);
        if norm.is_empty() {
            return self.usage("step", text::EMPTY_ACTION, text::EMPTY_ACTION_FIX);
        }
        if action.chars().count() > 2000 {
            return self.usage("step", text::TOO_LONG, text::TOO_LONG_FIX);
        }
        let of = norm.split("; ").count() as u64;
        let Some(_g) = self.guard() else {
            return self.refuse("step", "step_busy", text::STEP_BUSY);
        };
        if let Err(o) = self.ensure_init("step") {
            return o;
        }
        // The state is read once, here. A cancellation that arrived before this call is in it (spawn order, then the yield
        // in `mcp.rs`); one that arrives later is seen by `keep`.
        let (unseen, prior) = self.with(|s| {
            (
                s.unseen
                    .then(|| s.pending.as_ref().map(|p| p.receipt.clone()))
                    .flatten(),
                s.head,
            )
        });
        if let Some(r) = unseen {
            self.keep(req, &r);
            if r.action == norm {
                return self.shown("step", &r, of);
            }
            return self.error("step", "unseen_result", text::UNSEEN_RESULT, Some(&r));
        }
        let mut view = self.view();
        if let (Some(id), Some(inv)) = (
            &req.tool_use_id,
            view.get_mut("invocation").and_then(Value::as_object_mut),
        ) {
            inv.insert("tool_use_id".into(), json!(id));
        }
        let v = match self
            .send(&json!({"op": "step", "prior_seq": prior, "action": action, "view": view}))
        {
            Ok(v) => v,
            Err(Unanswered) => return self.unreachable("step"),
        };
        match v["ok"].as_str().or(v["err"].as_str()) {
            Some("receipt") => match serde_json::from_value::<Receipt>(v) {
                Ok(r) => {
                    self.with(|s| {
                        s.head = r.seq;
                        s.tick = r.tick_after;
                    });
                    self.keep(req, &r);
                    self.shown("step", &r, of)
                }
                Err(_) => self.error("step", "failed", text::UNREADABLE_RECEIPT, None),
            },
            Some("head_moved" | "stale_sequence") => self.resync("step"),
            _ => self.settle_error("step", &v, req),
        }
    }

    pub fn look(&self, req: &Req) -> ToolOut {
        let Some(_g) = self.guard() else {
            return self.refuse("look", "step_busy", text::STEP_BUSY);
        };
        if let Err(o) = self.ensure_init("look") {
            return o;
        }
        let unseen = self.with(|s| {
            s.unseen
                .then(|| s.pending.as_ref().map(|p| p.receipt.clone()))
                .flatten()
        });
        let v = match self.send(&json!({"op": "look", "read": "look", "view": self.view()})) {
            Ok(v) => v,
            Err(Unanswered) => return self.unreachable("look"),
        };
        if v["ok"] != "view" {
            return self.settle_error("look", &v, req);
        }
        let view = PlayerText::game(v["text"].as_str().unwrap_or_default()).redacted();
        let tick = v["tick"].as_u64().unwrap_or(0);
        let body = match unseen {
            // the player may have missed the last step's result: show it, then the view; the reply becomes the pending one
            Some(r) => {
                self.keep(req, &r);
                self.render(&r).then(&view)
            }
            None => view,
        };
        self.with(|s| s.tick = tick);
        ok_out("look", body, tick, tick, false, 1, 1, None)
    }

    pub fn help(&self, req: &Req) -> ToolOut {
        let Some(_g) = self.guard() else {
            return self.refuse("help", "step_busy", text::STEP_BUSY);
        };
        if let Err(o) = self.ensure_init("help") {
            return o;
        }
        let v = match self.send(&json!({"op": "look", "read": "help", "view": self.view()})) {
            Ok(v) => v,
            Err(Unanswered) => return self.unreachable("help"),
        };
        if v["ok"] != "view" {
            return self.settle_error("help", &v, req);
        }
        let tick = v["tick"].as_u64().unwrap_or(0);
        self.with(|s| s.tick = tick);
        ok_out(
            "help",
            PlayerText::served_help(&crate::command::help_for_tools(
                v["text"].as_str().unwrap_or_default(),
            ))
            .redacted(),
            tick,
            tick,
            false,
            1,
            1,
            None,
        )
    }

    // ------------------------------------------------------------------ state changes

    /// The reply to request `req` carried receipt `r`: it becomes the pending one, unseen if a cancellation already names
    /// the request (it arrived while the call ran, or the client's token says so).
    fn keep(&self, req: &Req, r: &Receipt) {
        // `s.cancelled` alone is sufficient: the cancellation notification names the request and reaches `on_cancelled` in
        // stdio order. The client's token is read too as belt and braces, for a cancel the notification has not been
        // dispatched for yet when the reply is stored.
        let cancelled = (req.cancelled)();
        self.with(|s| {
            s.unseen = cancelled || s.cancelled.iter().any(|c| *c == req.id);
            s.pending = Some(Pending {
                id: Some(req.id.clone()),
                receipt: r.clone(),
            });
            s.tick = r.tick_after;
        });
    }

    /// Another session stepped (`head_moved`, `stale_sequence`): read the store's head, make its last receipt the pending
    /// one (unseen), and tell the player.
    fn resync(&self, tool: &str) -> ToolOut {
        let h = match self.send(&json!({"op": "head"})) {
            Ok(h) => h,
            Err(Unanswered) => return self.unreachable(tool),
        };
        self.adopt_head(&h);
        self.error(tool, "run_changed", text::RUN_CHANGED, None)
    }

    /// Take the store's head and last receipt (a `head` reply); the last receipt is pending and unseen, but only when this run
    /// has played steps of its own: a forked run starts with its parent's steps (`fork_seq` of them), which this player never
    /// played, so whatever `last` says it starts with no pending receipt.
    fn adopt_head(&self, h: &Value) {
        let head = h["head"].as_u64().unwrap_or(0);
        let last = h["last"]
            .as_object()
            .and_then(|_| serde_json::from_value::<Receipt>(h["last"].clone()).ok())
            .filter(|_| head > self.knobs.fork_seq);
        self.with(|s| {
            s.inited = true;
            s.head = h["head"].as_u64().unwrap_or(0);
            match last {
                Some(r) => {
                    s.tick = r.tick_after;
                    s.pending = Some(Pending {
                        id: None,
                        receipt: r,
                    });
                    s.unseen = true;
                }
                None => {
                    s.pending = None;
                    s.unseen = false;
                }
            }
        });
    }

    /// At start the connector asks the store where the run is. A run with steps starts with its last result pending and unseen,
    /// except for a resumed player thread (`resumed`); a later `resync` marks it unseen either way.
    fn ensure_init(&self, tool: &str) -> Result<(), ToolOut> {
        if self.with(|s| s.inited) {
            return Ok(());
        }
        match self.send(&json!({"op": "head"})) {
            Ok(h) if h.get("head").is_some() => {
                self.adopt_head(&h);
                if self.resumed {
                    self.with(|s| s.unseen = false);
                }
                Ok(())
            }
            Ok(h) => {
                if let Some(m) = h["message"].as_str() {
                    eprintln!("gruesight mcp: the head request was refused: {m}"); // the operator's detail; the player never reads a message from outside the table
                }
                Err(self.error(tool, "failed", text::HEAD_REFUSED.text(), None))
            }
            Err(Unanswered) => Err(self.unreachable(tool)),
        }
    }

    // ------------------------------------------------------------------ replies

    /// A receipt as the player reads it: its text, then, when it closed the run, the word `closed` (rendered from the flag);
    /// otherwise, when the run shows its budget at every step, the steps left (from the receipt's sequence and the run row).
    fn render(&self, r: &Receipt) -> PlayerText {
        let t = PlayerText::game(&r.text).redacted();
        if r.closed {
            let t = r
                .end_reason
                .and_then(text::ending_line)
                .map_or(t.clone(), |l| t.with_line(&l));
            t.with_line(&text::CLOSED_WORD.text())
        } else if let Some(l) = self.knobs.left_line(r.seq, r.tick_after) {
            t.with_line(&l)
        } else {
            t
        }
    }

    /// An `err` reply of the daemon.
    fn settle_error(&self, tool: &str, v: &Value, req: &Req) -> ToolOut {
        match v["err"].as_str() {
            Some("run_closed") => {
                let last = v["last"]
                    .as_object()
                    .and_then(|_| serde_json::from_value::<Receipt>(v["last"].clone()).ok());
                let failed = v["end_reason"] == "adapter_failed";
                if failed && v["during_call"] == true {
                    let d = self.run.join("cycle");
                    let _ = std::fs::create_dir_all(&d).and_then(|()| {
                        std::fs::write(
                            d.join("adapter-error.txt"),
                            format!("{}\n", v["message"].as_str().unwrap_or_default()),
                        )
                    });
                }
                if let Some(r) = &last {
                    self.with(|s| s.head = r.seq);
                    // `help` shows nothing of the run (and the surface probe is no player): it never counts as showing the result
                    if tool != "help" {
                        self.keep(req, r);
                    }
                }
                let (code, msg) = if failed {
                    ("run_failed", text::RUN_FAILED)
                } else {
                    ("run_closed", text::RUN_CLOSED)
                };
                let msg = if last.is_some() {
                    msg.text().then_space(&text::LAST_RESULT_BELOW.text())
                } else {
                    msg.text()
                };
                self.error(tool, code, msg, last.as_ref())
            }
            Some("usage") => {
                let st: crate::outcome::Stats =
                    serde_json::from_value(v["stats"].clone()).unwrap_or_default();
                let code = crate::outcome::known_code(v["code"].as_str().unwrap_or("usage"));
                let msg = v["text"]
                    .as_str()
                    .map_or_else(|| text::CALL_REFUSED.text(), PlayerText::from_daemon);
                let t = crate::outcome::three_lines(code, &msg, &st).scrubbed();
                ToolOut {
                    text: t,
                    is_error: true,
                    envelope: envelope(
                        tool,
                        false,
                        0,
                        st.of as u64,
                        Some(st.tick_before),
                        Some(st.tick_after),
                        false,
                        Some(code),
                    ),
                }
            }
            _ => {
                let st: crate::outcome::Stats =
                    serde_json::from_value(v["stats"].clone()).unwrap_or_default();
                if let Some(m) = v["message"].as_str() {
                    eprintln!("gruesight mcp: the call failed: {m}"); // the operator's detail (it may name a path); the player reads the table's sentence only
                }
                let msg = text::CALL_FAILED.text();
                let t = crate::outcome::three_lines("failed", &msg, &st).scrubbed();
                ToolOut {
                    text: t,
                    is_error: true,
                    envelope: envelope(
                        tool,
                        false,
                        0,
                        0,
                        Some(st.tick_before),
                        Some(st.tick_after),
                        false,
                        Some("failed"),
                    ),
                }
            }
        }
    }

    /// A successful step whose receipt is `r` (also a pending one shown again).
    fn shown(&self, tool: &str, r: &Receipt, of: u64) -> ToolOut {
        let mut o = ok_out(
            tool,
            self.render(r),
            r.tick_before,
            r.tick_after,
            r.closed,
            of,
            of,
            Some(r.seq),
        );
        o.envelope["end_reason"] = self.knobs.envelope_end_reason(r.end_reason);
        o
    }

    /// An error whose text is `error[code]: msg`, then the receipt's text when there is one.
    fn error(
        &self,
        tool: &str,
        code: &'static str,
        msg: impl Into<PlayerText>,
        receipt: Option<&Receipt>,
    ) -> ToolOut {
        let tick = self.with(|s| s.tick);
        let line = text::fill(
            text::ERROR_LINE,
            &[("code", code), ("msg", msg.into().as_str())],
        );
        let body = match receipt {
            Some(r) => line.then(&self.render(r)),
            None => line,
        };
        ToolOut {
            text: body.scrubbed(),
            is_error: true,
            envelope: envelope(
                tool,
                false,
                0,
                0,
                Some(tick),
                Some(tick),
                receipt.is_some_and(|r| r.closed),
                Some(code),
            ),
        }
    }

    fn refuse(&self, tool: &str, code: &'static str, msg: Tpl) -> ToolOut {
        self.error(tool, code, msg, None)
    }

    fn unreachable(&self, tool: &str) -> ToolOut {
        self.error(tool, "daemon_unreachable", text::DAEMON_UNREACHABLE, None)
    }

    fn usage(&self, tool: &str, msg: Tpl, fix: Tpl) -> ToolOut {
        let tick = self.with(|s| s.tick);
        let body = text::three_lines(
            "usage",
            &msg.text(),
            &text::fill(text::NOTHING_RAN, &[("tick", &tick.to_string())]),
            fix,
        );
        ToolOut {
            text: body.scrubbed(),
            is_error: true,
            envelope: envelope(
                tool,
                false,
                0,
                0,
                Some(tick),
                Some(tick),
                false,
                Some("usage"),
            ),
        }
    }

    // ------------------------------------------------------------------ the socket

    fn guard(&self) -> Option<std::sync::MutexGuard<'_, ()>> {
        match self.io.try_lock() {
            Ok(g) => Some(g),
            Err(TryLockError::Poisoned(g)) => Some(g.into_inner()),
            Err(TryLockError::WouldBlock) => None,
        }
    }

    /// One request, one reply line. Any failure to get a parsed reply is `Unanswered`.
    fn exchange(&self, req: &Value, wait: Duration) -> Result<Value, Unanswered> {
        if wait.is_zero() {
            return Err(Unanswered);
        }
        let mut s = UnixStream::connect(&self.sock).map_err(|_| Unanswered)?;
        s.set_read_timeout(Some(wait))
            .and_then(|()| s.set_write_timeout(Some(Duration::from_secs(10))))
            .map_err(|_| Unanswered)?;
        writeln!(s, "{req}").map_err(|_| Unanswered)?;
        let mut line = String::new();
        match BufReader::new(s).read_line(&mut line) {
            Ok(n) if n > 0 => serde_json::from_str(&line).map_err(|_| Unanswered),
            _ => Err(Unanswered),
        }
    }

    /// Send `req`; if the socket breaks or times out, send the SAME request once more, starting a daemon first when none
    /// answers. Re-sending is safe: the daemon looks a step up before it runs it, and every other request reads.
    /// The whole call (both exchanges and the daemon start) fits in `wait`, so it ends before the client's tool timeout.
    fn send(&self, req: &Value) -> Result<Value, Unanswered> {
        let end = Instant::now() + self.wait;
        let left = || end.saturating_duration_since(Instant::now());
        if let Ok(v) = self.exchange(req, left()) {
            return Ok(v);
        }
        self.ensure_daemon(left().min(self.rebuild));
        self.exchange(req, left())
    }

    /// `gruesight daemon start RUN`: a no-op when one answers, else it replays the run and waits (up to `budget`) for a holder.
    fn ensure_daemon(&self, budget: Duration) {
        if self
            .exchange(&json!({"op": "ping"}), budget.min(Duration::from_secs(5)))
            .is_ok()
        {
            return;
        }
        let mut c = std::process::Command::new(&self.bin);
        c.args(["daemon", "start"])
            .arg(&self.run)
            .arg("--ready-secs")
            .arg(budget.as_secs().max(1).to_string());
        if let Some(g) = &self.game {
            c.arg("--game").arg(g);
        }
        c.env("GRUESIGHT_ROLE", &self.role)
            .env("GRUESIGHT_TRANSPORT", self.transport);
        if std::env::var_os("GRUESIGHT_ADAPTER_STDERR").is_none_or(|v| v.is_empty()) {
            c.env(
                "GRUESIGHT_ADAPTER_STDERR",
                self.run.join("adapter-stderr.log"),
            );
        }
        let _ = c
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
}

#[allow(clippy::too_many_arguments)]
fn ok_out(
    tool: &str,
    text: PlayerText,
    before: u64,
    after: u64,
    closed: bool,
    ran: u64,
    of: u64,
    seq: Option<u64>,
) -> ToolOut {
    let mut envelope = envelope(tool, true, ran, of, Some(before), Some(after), closed, None);
    if let Some(s) = seq {
        envelope["seq"] = json!(s);
    }
    ToolOut {
        text,
        is_error: false,
        envelope,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeouts_nest_for_the_defaults_and_a_changed_deadline() {
        for (d, r) in [
            (
                crate::settings::DEFAULT_STEP_DEADLINE_SECS,
                crate::settings::DEFAULT_REBUILD_SECS,
            ),
            (30, 20),
            (1000, 600),
        ] {
            let t = timeouts(d, r);
            assert!(
                t.step_deadline_secs + t.rebuild_secs < t.connector_wait_secs,
                "{t:?}"
            );
            assert!(
                t.connector_wait_secs * 1000 < t.client_tool_timeout_ms,
                "{t:?}"
            );
        }
        assert_eq!(
            timeouts(300, 600),
            Timeouts {
                step_deadline_secs: 300,
                rebuild_secs: 600,
                connector_wait_secs: 960,
                client_tool_timeout_ms: 1_020_000
            }
        );
    }

    /// A forked run starts with its parent's steps: whatever the daemon's `head` reply carries as `last`, a connector on a run
    /// with no played steps has no pending receipt and nothing unseen.
    #[test]
    fn a_run_with_no_played_steps_starts_with_no_pending_receipt() {
        let last = json!({"seq": 3, "action": "hold right 2", "tick_before": 4, "tick_after": 6, "text": "tick 6\n", "closed": false, "end_reason": null});
        let mut c = Connector::dummy();
        c.knobs.fork_seq = 3;
        c.adopt_head(&json!({"head": 3, "closed": false, "end_reason": null, "last": last}));
        c.with(|s| assert_eq!((s.head, s.pending.is_none(), s.unseen), (3, true, false)));
        c.adopt_head(&json!({"head": 4, "closed": false, "end_reason": null, "last": last}));
        c.with(|s| assert_eq!((s.head, s.pending.is_some(), s.unseen), (4, true, true)));
    }

    #[test]
    fn cancelled_ids_are_bounded() {
        let c = Connector::dummy();
        for i in 0..100 {
            c.on_cancelled(&format!("r{i}"));
        }
        c.with(|s| {
            assert_eq!(s.cancelled.len(), CANCELLED_KEPT);
            assert_eq!(s.cancelled.front().map(String::as_str), Some("r36"));
        });
    }
}
