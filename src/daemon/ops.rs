//! What the daemon does for each request once it holds the run: `step`, `look`, `close` and `head`, in fixed order.
//! May depend on the server's `Holder`, `Ctx` and `Next`, the protocol types in `super`, the command language and the store.

use super::client::segments;
use super::server::{Ctx, Holder, Next};
use super::{Request, ViewOpts, receipt_json};
use crate::command::{Flow, LineClass, Show, line_class, run_line_st};
use crate::outcome::Stats;
use crate::player_text::{self, PlayerText};
use crate::run::Run;
use crate::store::commit::{Lookup, Receipt};
use crate::store::runs::EndReason;
use anyhow::Result;
use serde_json::{Value, json};

/// The receipt of the run's head step, `None` unless the run has PLAYED steps (`head_seq > fork_seq`): a fork's
/// inherited steps were played by its parent's player, whose observations are not copied, so they are no "last result".
pub(super) fn last_receipt(conn: &rusqlite::Connection, id: &str) -> Option<Receipt> {
    let row = crate::store::runs::read_run(conn, id).ok().flatten()?;
    if row.head_seq <= row.fork_seq {
        None
    } else {
        crate::store::commit::receipt_at(conn, id, row.head_seq)
            .ok()
            .flatten()
            .map(|(_, r)| r)
    }
}

/// `head`'s answer.
pub(super) fn head_reply(h: &Holder) -> Result<Value> {
    let row = h.row()?;
    let (conn, id) = h.store();
    Ok(
        json!({"head": row.head_seq, "closed": row.closed, "end_reason": row.end_reason, "last": last_receipt(conn, id)}),
    )
}

/// A `usage` reply. Its text is player text (the connector prints it to the player), so it takes the table's type.
pub(super) fn usage(text: PlayerText, code: &str, exit: i32, st: &Stats) -> Value {
    json!({"err": "usage", "text": text.as_str(), "code": code, "exit": exit, "stats": st})
}

pub(super) fn closed_text(ctx: &Ctx) -> String {
    crate::run_store::closed_error(&ctx.dir).to_string()
}

pub(super) fn run_closed(h: &Holder, ctx: &Ctx) -> Value {
    let (conn, id) = h.store();
    json!({"err": "run_closed", "end_reason": h.row().ok().and_then(|r| r.end_reason), "last": last_receipt(conn, id), "message": closed_text(ctx), "during_call": false})
}

/// The reply to a call that failed in the engine: the run is closed `adapter_failed` (`run_closed`, `during_call`),
/// or it failed and left the run open and the engine stale (`failed`); either way the daemon exits after it.
pub(super) fn failure_reply(run: &Run, e: &anyhow::Error, st: &Stats, ctx: &Ctx) -> Value {
    let mut st = st.clone();
    st.tick_after = run.tick;
    // What the database says decides: `run.closed` is set even when the store refused the close.
    let closed = row_of(run).1;
    st.closed = closed;
    if closed {
        let last = run.store_ref().and_then(|(c, id)| last_receipt(c, id));
        json!({"err": "run_closed", "end_reason": "adapter_failed", "last": last, "message": format!("{e:#}"), "during_call": true, "stats": st, "text": closed_text(ctx)})
    } else {
        json!({"err": "failed", "message": format!("{e:#}"), "stats": st})
    }
}

pub(super) fn handle(h: &mut Holder, ctx: &Ctx, req: Request) -> (Value, Next) {
    match req {
        Request::Ping => {
            let row = h.row().ok();
            (
                json!({"ok": "pong", "tick": h.tick(), "head": row.as_ref().map(|r| r.head_seq), "closed": row.is_some_and(|r| r.closed), "pid": std::process::id(), "lock_opens": crate::store::lock::opens()}),
                Next::Go,
            )
        }
        Request::Stop => (json!({"ok": "stopped"}), Next::Finish),
        Request::Head => match head_reply(h) {
            Ok(v) => (v, Next::Go),
            Err(e) => (
                json!({"err": "failed", "message": format!("{e:#}")}),
                Next::Go,
            ),
        },
        Request::Close { reason } => close_op(h, &reason),
        Request::Look { read, view } => look_op(h, ctx, &read, view),
        Request::Step {
            prior_seq,
            action,
            view,
        } => step_op(h, ctx, prior_seq, &action, view),
    }
}

pub(super) fn close_op(h: &mut Holder, reason: &str) -> (Value, Next) {
    let reason = match reason.parse::<EndReason>() {
        Ok(
            r @ (EndReason::Quit
            | EndReason::ClosedByHarness
            | EndReason::TurnCap
            | EndReason::PlayerStuck),
        ) => r,
        _ => {
            return (
                usage(
                    player_text::fill(
                        player_text::OP_CLOSE_REASON,
                        &[("reason", &format!("{reason:?}"))],
                    ),
                    "usage",
                    2,
                    &Stats::default(),
                ),
                Next::Go,
            );
        }
    };
    match h {
        Holder::Closed(held) => (
            json!({"closed": true, "already": true, "tick": held.row.tick, "end_reason": held.row.end_reason}),
            Next::Finish,
        ),
        Holder::Engine(run) => {
            let tick = run.tick;
            // The close in the store is the reply's truth; the adapter's quit afterwards (`finish`) is housekeeping.
            match run.close_in_store(reason) {
                Ok(()) => (
                    json!({"closed": true, "already": false, "tick": tick}),
                    Next::Finish,
                ),
                // The close landed and the directory rebuild after it failed: the run IS closed, so that is the
                // answer; the failure is logged and the next acquire rebuilds the directory.
                Err(e) if row_of(run).1 => {
                    eprintln!(
                        "the run was closed, but its directory could not be rebuilt (the next acquire rebuilds it): {e:#}"
                    );
                    (
                        json!({"closed": true, "already": false, "tick": tick}),
                        Next::Finish,
                    )
                }
                Err(e) => (
                    json!({"err": "failed", "message": format!("{e:#}")}),
                    Next::Finish,
                ),
            }
        }
    }
}

/// The view options of one call, as the `Show` that builds its text.
pub(super) fn show_of(run: &mut Run, view: ViewOpts) -> Result<Show, String> {
    run.invocation = view.invocation.unwrap_or_default();
    run.session = view.session;
    let v = crate::facts::View::of_run(&run.header, view.strict, view.facts.as_deref())
        .map_err(|e| format!("{e:#}"))?;
    let strict = v.strict;
    if let Some(c) = &view.notes {
        crate::lexicon::add_path(&c.path, "<notebook>");
    }
    Ok(Show {
        view: v,
        notes: view.notes.map(|c| {
            crate::notebook::Reader::new(c.path, c.runs_dir, &run.header)
                .strict(strict)
                .tags(c.tags)
        }),
        exp_since_fork: view.exp_since_fork,
        lex: crate::lexicon::current(),
    })
}

/// What a line that is not a step of the kind an op takes answers: `Err` is the usage reply.
pub(super) fn classify(
    run: &Run,
    line: &str,
    want: LineClass,
    wrong: &PlayerText,
) -> Result<(), Value> {
    match line_class(line, &run.hello) {
        Err(Flow::Usage(text, code)) => Err(usage(
            text,
            code,
            2,
            &Stats {
                of: segments(line),
                tick_before: run.tick,
                tick_after: run.tick,
                ..Stats::default()
            },
        )),
        Err(_) => Err(usage(
            player_text::EMPTY_COMMAND.text(),
            "usage",
            1,
            &Stats::default(),
        )),
        Ok(c) if std::mem::discriminant(&c) == std::mem::discriminant(&want) => Ok(()),
        Ok(_) => Err(usage(
            wrong.clone(),
            "usage",
            2,
            &Stats {
                of: segments(line),
                tick_before: run.tick,
                tick_after: run.tick,
                ..Stats::default()
            },
        )),
    }
}

pub(super) fn look_op(h: &mut Holder, ctx: &Ctx, read: &str, view: ViewOpts) -> (Value, Next) {
    if let Holder::Closed(_) = h {
        return (run_closed(h, ctx), Next::Go);
    }
    let Holder::Engine(run) = h else {
        unreachable!("checked above")
    };
    if let Err(u) = classify(
        run,
        read,
        LineClass::Read,
        &player_text::fill(player_text::OP_NOT_A_READ, &[("read", read)]),
    ) {
        return (u, Next::Go);
    }
    let show = match show_of(run, view) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("gruesight daemon: the view could not be built: {e}"); // daemon.log, for the operator; the player reads the table's sentence only
            return (
                usage(
                    player_text::VIEW_FAILED.text(),
                    "usage",
                    2,
                    &Stats::default(),
                ),
                Next::Go,
            );
        }
    };
    let (mut buf, mut st) = (Vec::new(), Stats::start_at(run.tick));
    match run_line_st(run, read, &mut buf, &show, &mut st) {
        Ok(Flow::Done) => {
            let (head, closed, end_reason) = row_of(run);
            (
                json!({"ok": "view", "text": String::from_utf8_lossy(&buf), "head": head, "closed": closed, "end_reason": end_reason, "tick": run.tick}),
                Next::Go,
            )
        }
        Ok(_) => (
            json!({"err": "failed", "message": player_text::D_READ_INCOMPLETE.as_str()}),
            Next::Go,
        ),
        Err(e) => (failure_reply(run, &e, &st, ctx), Next::Dead),
    }
}

/// `(head, closed, end_reason)` of the engine's run row.
pub(super) fn row_of(run: &Run) -> (u64, bool, Option<EndReason>) {
    run.store_ref()
        .and_then(|(c, id)| crate::store::runs::read_run(c, id).ok().flatten())
        .map_or((0, false, None), |r| (r.head_seq, r.closed, r.end_reason))
}

/// The `step` op, in fixed order: lookup, closed, head, parse, run and commit.
pub(super) fn step_op(
    h: &mut Holder,
    ctx: &Ctx,
    prior_seq: u64,
    action: &str,
    view: ViewOpts,
) -> (Value, Next) {
    // (1) The lookup comes first: a saved receipt is the answer even on a closed run, and the engine is not touched.
    let found = {
        let (conn, id) = h.store();
        crate::store::commit::lookup(conn, id, prior_seq, action)
    };
    match found {
        Ok(Lookup::Saved(r)) => return (receipt_json(&r), Next::Go),
        Ok(Lookup::HeadMoved { head, at_next }) => {
            return (
                json!({"ok": "head_moved", "head": head, "at_next": at_next}),
                Next::Go,
            );
        }
        Ok(Lookup::Free) => {}
        Err(e) => {
            return (
                json!({"err": "failed", "message": format!("{e:#}")}),
                Next::Go,
            );
        }
    }
    // (2) The run is closed.
    let row = match h.row() {
        Ok(r) => r,
        Err(e) => {
            return (
                json!({"err": "failed", "message": format!("{e:#}")}),
                Next::Go,
            );
        }
    };
    if row.closed {
        let (conn, id) = h.store();
        if let Err(e) =
            crate::store::sessions::refused_call(conn, id, view.session, action, "run_closed")
        {
            crate::record::warn("a refused call was not recorded", &e);
        }
        return (run_closed(h, ctx), Next::Go);
    }
    // (3) The caller is ahead of the store (as after a restore or a fork): refused, nothing runs.
    if row.head_seq != prior_seq {
        return (
            json!({"err": "stale_sequence", "head": row.head_seq}),
            Next::Go,
        );
    }
    let Holder::Engine(run) = h else {
        unreachable!("an open run is held with its engine")
    };
    // (4) The action parses and is a step; a typo, a read or a `quit` answers `usage` and nothing runs.
    let wrong = match (
        line_class(action, &run.hello),
        action.split_whitespace().next(),
    ) {
        (Ok(LineClass::Quit), _) => player_text::D_QUIT_AS_STEP.text(),
        (_, Some("look")) => player_text::D_LOOK_AS_STEP.text(),
        (_, Some("help")) => player_text::D_HELP_AS_STEP.text(),
        _ => player_text::fill(player_text::D_READ_NOT_AVAILABLE, &[("action", action)]),
    };
    run.session = view.session;
    if let Err(u) = classify(run, action, LineClass::Step, &wrong) {
        run.refused(action, u["text"].as_str().unwrap_or_default());
        return (u, Next::Go);
    }
    let show = match show_of(run, view) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("gruesight daemon: the view could not be built: {e}"); // daemon.log, for the operator; the player reads the table's sentence only
            return (
                usage(
                    player_text::VIEW_FAILED.text(),
                    "usage",
                    2,
                    &Stats::default(),
                ),
                Next::Go,
            );
        }
    };
    // (5) Run the call exactly as the one-shot path does: into a buffer, one `commit_call`, the reply after it.
    let (mut buf, mut st) = (Vec::new(), Stats::start_at(run.tick));
    match run_line_st(run, action, &mut buf, &show, &mut st) {
        Ok(Flow::Done) => match run.take_receipt() {
            Some(r) => {
                let next = if r.closed { Next::Finish } else { Next::Go };
                (receipt_json(&r), next)
            }
            None => (
                json!({"err": "failed", "message": player_text::D_NO_STEP.as_str()}),
                Next::Dead,
            ),
        },
        Ok(_) => (
            json!({"err": "failed", "message": player_text::D_NOT_A_STEP.as_str()}),
            Next::Dead,
        ),
        Err(e) => (failure_reply(run, &e, &st, ctx), Next::Dead),
    }
}
