//! The client half of the daemon protocol: what `act`, `close` and the one-shot fallback do to reach a run's daemon over its socket
//! and how a reply becomes the text and the status the one-shot path would have printed. May depend on the protocol types in
//! `super`, `outcome` and the store's lookup; it never touches an engine.

use super::{Request, ViewOpts, receipt_json, socket_for};
use crate::outcome::{Fail, Stats};
use crate::store::commit::{Lookup, Receipt};
use crate::store::runs::EndReason;
use anyhow::Result;
use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;

/// Send one request to the daemon at `sock`; `None` if nobody answers (no socket, refused, stale file, no reply).
pub(super) fn call_at(sock: &Path, req: &Request) -> Option<Value> {
    let mut s = UnixStream::connect(sock).ok()?;
    writeln!(s, "{}", serde_json::to_string(req).ok()?).ok()?;
    let mut line = String::new();
    BufReader::new(s).read_line(&mut line).ok()?;
    serde_json::from_str(&line).ok()
}

pub(super) fn call(dir: &Path, game: Option<&Path>, req: &Request) -> Option<Value> {
    call_at(&socket_for(dir, game).ok()?, req)
}

// ---------------------------------------------------------------- the `act` and `close` clients

/// How one `act` went when it tried the daemon.
pub enum Act {
    /// The daemon answered: the call's result.
    Answered(Result<(), Fail>),
    /// No daemon answers for the run: replay it.
    NoDaemon,
    /// The daemon answered `head` and then went silent on the step. `prior` is the head the step was sent with: the
    /// step may have landed, so the one-shot path looks it up before it runs anything (`answer_saved`).
    Lost { prior: u64 },
}

/// What the client does with one line: the daemon op it takes.
pub(super) enum Route {
    Read,
    Close,
    Step,
}

/// A client-side guess at the op a line takes (the daemon checks it again and refuses a line sent to the wrong op).
pub(super) fn route(line: &str) -> Route {
    let mut segs = line.split(';').map(str::trim).filter(|s| !s.is_empty());
    let (first, rest) = (segs.next(), segs.next());
    match (
        first
            .and_then(|s| s.split_whitespace().next())
            .map(str::to_lowercase)
            .as_deref(),
        rest,
    ) {
        (Some("look" | "hash" | "layout" | "help"), None) => Route::Read,
        (Some("quit"), None) => Route::Close,
        _ => Route::Step,
    }
}

pub(super) fn segments(line: &str) -> usize {
    line.split(';').filter(|s| !s.trim().is_empty()).count()
}

/// How often a memoryless client re-reads the head and sends its step again after `head_moved` or `stale_sequence`
/// (another client stepped between its `head` and its `step`).
pub(super) const HEAD_RETRIES: usize = 8;

/// `act` through the run's daemon: the `head` op and then the `step` op for an action, the `look` op for a read, the
/// `close` op for `quit`. The client is memoryless (it reads the head it sends), so it gives no retry guarantee of
/// its own: the connector does that.
pub fn act(dir: &Path, game: Option<&Path>, line: &str, view: ViewOpts, st: &mut Stats) -> Act {
    let Ok(sock) = socket_for(dir, game) else {
        return Act::NoDaemon;
    };
    let of = segments(line);
    match route(line) {
        Route::Read => {
            let Some(v) = call_at(
                &sock,
                &Request::Look {
                    read: line.to_owned(),
                    view,
                },
            ) else {
                return Act::NoDaemon;
            };
            Act::Answered(settle_view(&v, of, st))
        }
        Route::Close => {
            let Some(v) = call_at(
                &sock,
                &Request::Close {
                    reason: "quit".into(),
                },
            ) else {
                return Act::NoDaemon;
            };
            Act::Answered(settle_close(&v, of, st))
        }
        Route::Step => {
            let mut view = Some(view);
            for _ in 0..HEAD_RETRIES {
                let Some(h) = call_at(&sock, &Request::Head) else {
                    return Act::NoDaemon;
                };
                let Some(prior) = h["head"].as_u64() else {
                    return Act::NoDaemon;
                };
                let req = Request::Step {
                    prior_seq: prior,
                    action: line.to_owned(),
                    view: view.take().unwrap_or_default(),
                };
                let Some(v) = call_at(&sock, &req) else {
                    return Act::Lost { prior };
                };
                match v["ok"].as_str().or(v["err"].as_str()) {
                    Some("head_moved" | "stale_sequence") => {
                        // Another client stepped first; the action did not run. Send it again at the new head.
                        let Request::Step { view: back, .. } = req else {
                            unreachable!("built above")
                        };
                        view = Some(back);
                    }
                    _ => return Act::Answered(settle_step(&v, of, st)),
                }
            }
            Act::Answered(Err(Fail::new(
                "run_changed",
                "another session keeps stepping this run; look before acting",
                1,
            )))
        }
    }
}

pub(super) fn print_text(text: &str) {
    print!("{}", crate::lexicon::redact_only(text));
    let _ = std::io::stdout().flush();
}

/// A receipt as the one-shot path prints it: its text, then the word `closed` when it closed the run. The word is
/// rendered here from the flag, so a resend prints exactly what the first reply did.
pub(super) fn print_receipt(r: &Receipt) {
    let mut text = r.text.clone();
    if r.closed {
        text.push_str("closed\n");
    }
    print_text(&text);
}

/// The `Fail` of an `err` reply, with the stats it carried.
pub(super) fn fail_of(v: &Value, st: &mut Stats) -> Fail {
    if let Some(s) = v
        .get("stats")
        .and_then(|s| serde_json::from_value::<Stats>(s.clone()).ok())
    {
        *st = s;
    }
    let message = v["message"]
        .as_str()
        .or(v["text"].as_str())
        .unwrap_or("the daemon refused the call")
        .to_owned();
    match v["err"].as_str() {
        Some("usage") => {
            let code = crate::outcome::known_code(v["code"].as_str().unwrap_or("usage"));
            let exit = if crate::outcome::role() && code == "usage" {
                2
            } else {
                v["exit"].as_i64().unwrap_or(1) as i32
            };
            Fail::new(code, message, exit)
        }
        Some("run_closed") => {
            st.closed = true;
            let code = if v["end_reason"] == "adapter_failed" && v["during_call"] == true {
                "adapter_failed"
            } else {
                "run_closed"
            };
            Fail::new(code, message, 1)
        }
        _ => Fail::new("failed", message, 1),
    }
}

pub(super) fn settle_step(v: &Value, of: usize, st: &mut Stats) -> Result<(), Fail> {
    if v["ok"] == "receipt" {
        let Ok(r) = serde_json::from_value::<Receipt>(v.clone()) else {
            return Err(Fail::new(
                "failed",
                "the daemon sent an unreadable receipt",
                1,
            ));
        };
        *st = Stats {
            ran: of,
            of,
            tick_before: r.tick_before,
            tick_after: r.tick_after,
            closed: r.closed,
            failed_cmd: 0,
        };
        print_receipt(&r);
        return Ok(());
    }
    Err(fail_of(v, st))
}

pub(super) fn settle_view(v: &Value, of: usize, st: &mut Stats) -> Result<(), Fail> {
    if v["ok"] == "view" {
        let tick = v["tick"].as_u64().unwrap_or(0);
        *st = Stats {
            ran: of,
            of,
            tick_before: tick,
            tick_after: tick,
            closed: false,
            failed_cmd: 0,
        };
        print_text(v["text"].as_str().unwrap_or_default());
        return Ok(());
    }
    Err(fail_of(v, st))
}

pub(super) fn settle_close(v: &Value, of: usize, st: &mut Stats) -> Result<(), Fail> {
    if v["closed"] == true && v["already"] == true {
        // The daemon holds a run that was closed before: the one-shot path says `run_closed` here too.
        st.closed = true;
        return Err(Fail::new(
            "run_closed",
            v["message"].as_str().unwrap_or("the run is already closed"),
            1,
        ));
    }
    if v["closed"] == true && v["already"] == false {
        let tick = v["tick"].as_u64().unwrap_or(0);
        *st = Stats {
            ran: of,
            of,
            tick_before: tick,
            tick_after: tick,
            closed: true,
            failed_cmd: 0,
        };
        print_text("closed\n");
        return Ok(());
    }
    Err(fail_of(v, st))
}

/// After a lost reply: is the step the daemon was sent already in the store? Looked up on a plain connection, before
/// the one-shot path runs anything. `Some` is the answer (the saved receipt, or `run_changed`); `None`: it is free.
pub fn answer_saved(
    dir: &Path,
    game: Option<&Path>,
    prior: u64,
    line: &str,
    st: &mut Stats,
) -> Option<Result<(), Fail>> {
    let (workspace, _) = crate::workspace::locate(dir, game).ok()?;
    let (conn, row) = crate::run_store::open_stored(dir, &workspace).ok()?;
    saved_in(&conn, &row.id, prior, line, st)
}

/// `answer_saved` on a connection the caller has. The one-shot path calls it again once it holds the run's lock, so
/// its safety does not rest on "a lost reply means the daemon is dead".
pub fn saved_in(
    conn: &rusqlite::Connection,
    id: &str,
    prior: u64,
    line: &str,
    st: &mut Stats,
) -> Option<Result<(), Fail>> {
    match crate::store::commit::lookup(conn, id, prior, line).ok()? {
        Lookup::Saved(r) => Some(settle_step(&receipt_json(&r), segments(line), st)),
        Lookup::HeadMoved { .. } => Some(Err(Fail::new(
            "run_changed",
            "another session stepped this run; look before acting",
            1,
        ))),
        Lookup::Free => None,
    }
}

/// `playtrace close RUN` through the run's daemon, when one serves it: `None` when none answers.
pub fn close(dir: &Path, game: Option<&Path>, reason: EndReason) -> Option<Result<()>> {
    let v = call(
        dir,
        game,
        &Request::Close {
            reason: reason.as_str().into(),
        },
    )?;
    Some(if v["closed"] == true && v["already"] == false {
        Ok(())
    } else if v["closed"] == true {
        Err(crate::outcome::coded(
            "run_closed",
            format!("run {} is already closed", dir.display()),
        ))
    } else {
        Err(anyhow::anyhow!(
            "{}",
            v["message"]
                .as_str()
                .or(v["text"].as_str())
                .unwrap_or("the daemon could not close the run")
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::runs::NewRun;
    use crate::store::testkit::{new_run, open_tmp, step};

    /// The one-shot fallback looks the step up again once it holds the lock: a connection that already holds the step
    /// answers with the saved receipt, a free sequence answers `None`, and a different action there is `run_changed`.
    #[test]
    fn saved_in_answers_from_a_connection_that_holds_the_step() {
        let (_d, mut c) = open_tmp();
        let id = new_run(&mut c, NewRun::default());
        step(&mut c, &id, 0, 0, 5, vec![]);
        let mut st = Stats::default();
        let r = saved_in(&c, &id, 0, "tap right", &mut st);
        assert!(matches!(r, Some(Ok(()))), "the saved receipt is the answer");
        assert_eq!((st.ran, st.tick_before, st.tick_after), (1, 0, 5));
        assert!(
            saved_in(&c, &id, 1, "tap right", &mut Stats::default()).is_none(),
            "the next sequence is free"
        );
        let other = saved_in(&c, &id, 0, "wait 9", &mut Stats::default());
        assert_eq!(
            other.and_then(Result::err).map(|f| f.code.to_string()),
            Some("run_changed".to_string())
        );
    }
}
