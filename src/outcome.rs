//! What one agent-facing `act`/`save-note` reports: typed error codes, the three-line error text used under
//! `PLAYTRACE_ROLE`, and the machine-only envelope file (`act --envelope <file>`). Connectors read the
//! envelope and never parse text for codes (docs: PROTOCOL.md "MCP").

use crate::player_text::PlayerText;
use serde_json::json;
use std::path::Path;

/// An error with a stable code, carried in the `anyhow` chain (find it with `code_of`).
#[derive(Debug)]
pub struct Coded {
    pub code: &'static str,
    pub msg: String,
}

impl std::fmt::Display for Coded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.msg)
    }
}

impl std::error::Error for Coded {}

pub fn coded(code: &'static str, msg: impl Into<String>) -> anyhow::Error {
    anyhow::Error::new(Coded {
        code,
        msg: msg.into(),
    })
}

/// The code of the first `Coded` in the chain.
pub fn code_of(e: &anyhow::Error) -> Option<&'static str> {
    e.downcast_ref::<Coded>().map(|c| c.code)
}

/// `PLAYTRACE_ROLE` is set and non-empty: an agent is driving, so output is path-free and errors have three lines.
pub fn role() -> bool {
    crate::settings::role().is_some()
}

/// The agent calls tools (`mcp`, `api`) instead of a shell.
pub fn tool_transport() -> bool {
    matches!(
        std::env::var("PLAYTRACE_TRANSPORT").as_deref(),
        Ok("mcp" | "api")
    )
}

/// What one call ran. `of` is the number of commands in the line.
#[derive(Default, Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Stats {
    pub ran: usize,
    pub of: usize,
    pub tick_before: u64,
    pub tick_after: u64,
    pub closed: bool,
    /// The 1-based command a failed call stopped at (0: unknown, then `ran + 1`). `ran` itself is 0 for a call
    /// that did not commit: none of its commands counts as run.
    pub failed_cmd: usize,
}

/// The run's tick, read from inputs.jsonl (no replay); 0 when unreadable.
pub fn inputs_tick(dir: &Path) -> u64 {
    crate::run::read_jsonl::<crate::protocol::InputRecord>(&dir.join(crate::run::INPUTS))
        .map_or(0, |v| v.iter().map(|i| u64::from(i.frames)).sum())
}

impl Stats {
    /// Before anything ran: ticks from inputs.jsonl, `of` from the line's `;` segments.
    pub fn start(dir: &Path, line: &str) -> Stats {
        let t = inputs_tick(dir);
        Stats {
            ran: 0,
            of: line.split(';').filter(|s| !s.trim().is_empty()).count(),
            tick_before: t,
            tick_after: t,
            closed: false,
            failed_cmd: 0,
        }
    }
}

impl Stats {
    /// A call about to run at `tick` (the daemon's own count).
    pub fn start_at(tick: u64) -> Stats {
        Stats {
            tick_before: tick,
            tick_after: tick,
            ..Stats::default()
        }
    }
}

/// A failed call: the stable code, the full message (may hold paths) and the exit code.
#[derive(Debug)]
pub struct Fail {
    pub code: String,
    pub msg: String,
    pub exit: i32,
}

impl Fail {
    pub fn new(code: &str, msg: impl Into<String>, exit: i32) -> Fail {
        Fail {
            code: code.into(),
            msg: msg.into(),
            exit,
        }
    }

    pub fn of(e: &anyhow::Error) -> Fail {
        Fail::new(code_of(e).unwrap_or("failed"), format!("{e:#}"), 1)
    }
}

/// Codes of the note tools: nothing is written.
fn is_note_code(code: &str) -> bool {
    matches!(
        code,
        "note_empty" | "note_bad_text" | "note_too_long" | "no_such_note" | "notes_off"
    )
}

/// The three-line error an agent reads: `error[code]: message` / what ran / `fix: ...`. The words are in `player_text`.
pub fn three_lines(code: &str, msg: &PlayerText, st: &Stats) -> PlayerText {
    use crate::player_text as t;
    let (n, of, ran, tick) = (
        (if st.failed_cmd > 0 {
            st.failed_cmd
        } else {
            st.ran + 1
        })
        .to_string(),
        st.of.to_string(),
        st.ran.to_string(),
        st.tick_after.to_string(),
    );
    let (head, ran_line) = if code == "adapter_failed" {
        (
            t::fill(t::COMMAND_FAILED, &[("n", &n), ("of", &of)]),
            t::fill(
                t::RAN_RUN_CLOSED,
                &[("ran", &ran), ("of", &of), ("tick", &tick)],
            ),
        )
    } else if is_note_code(code) {
        (msg.clone(), t::NOTHING_WRITTEN.text())
    } else if st.ran == 0 {
        (msg.clone(), t::fill(t::NOTHING_RAN, &[("tick", &tick)]))
    } else {
        (
            msg.clone(),
            t::fill(t::RAN_OF, &[("ran", &ran), ("of", &of), ("tick", &tick)]),
        )
    };
    t::three_lines(code, &head, &ran_line, t::fix_of(code))
}

/// stderr text of a top-level error that has no call stats (`main`).
pub fn main_error(e: &anyhow::Error) -> String {
    if role() {
        let code = code_of(e).unwrap_or("failed");
        let t = three_lines(code, &PlayerText::from_error(e), &Stats::default());
        if !is_note_code(code) {
            return t.replacen(
                crate::player_text::fill(crate::player_text::NOTHING_RAN, &[("tick", "0")])
                    .as_str(),
                crate::player_text::NOTHING_RAN_BARE.as_str(),
                1,
            );
        }
        t.into_string()
    } else {
        format!("error: {e:#}")
    }
}

/// `{tool, ok, ran, of, tick_before, tick_after, closed, error}` to `path` (best effort).
pub fn write_envelope(path: &Path, tool: &str, st: &Stats, code: Option<&str>) {
    let v = json!({"tool": tool, "ok": code.is_none(), "ran": st.ran, "of": st.of, "tick_before": st.tick_before, "tick_after": st.tick_after, "closed": st.closed, "error": code.map(|c| json!({"code": c}))});
    let _ = std::fs::write(path, v.to_string());
}

/// Settle one `act`: write the envelope, then print the error (if any) and exit with its code.
pub fn finish(
    res: Result<(), Fail>,
    dir: &Path,
    st: &Stats,
    envelope: Option<&Path>,
) -> anyhow::Result<()> {
    if let Some(p) = envelope {
        write_envelope(p, "act", st, res.as_ref().err().map(|f| f.code.as_str()));
    }
    let Err(f) = res else { return Ok(()) };
    if f.code == "run_closed" && st.ran == 0 {
        crate::lexicon::stop_log(); // a step refused because the run is closed: nothing is appended to the closed run's view.log
    }
    if role() {
        if f.code == "adapter_failed" {
            let d = dir.join("cycle");
            let _ = std::fs::create_dir_all(&d)
                .and_then(|()| std::fs::write(d.join("adapter-error.txt"), format!("{}\n", f.msg)));
        }
        crate::lexicon::warn(
            three_lines(&f.code, &PlayerText::from_error_text(&f.msg), st).as_str(),
        );
    } else {
        crate::lexicon::warn(&format!("error: {}", f.msg));
    }
    std::process::exit(f.exit)
}

/// The codes the daemon may send back (anything else becomes `failed`).
pub fn known_code(s: &str) -> &'static str {
    [
        "usage",
        "unknown_command",
        "unknown_button",
        "unknown_kind",
        "batch",
        "run_closed",
        "adapter_failed",
        "run_busy",
    ]
    .into_iter()
    .find(|c| *c == s)
    .unwrap_or("failed")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_survives_context() {
        let e = coded("unknown_kind", "no such kind").context("--until");
        assert_eq!(code_of(&e), Some("unknown_kind"));
        assert_eq!(format!("{e:#}"), "--until: no such kind");
        assert_eq!(code_of(&anyhow::anyhow!("plain")), None);
    }

    #[test]
    fn three_line_shapes() {
        let st = Stats {
            ran: 0,
            of: 1,
            tick_before: 5,
            tick_after: 5,
            closed: false,
            failed_cmd: 0,
        };
        assert_eq!(
            three_lines("usage", &PlayerText::for_test("bad"), &st).as_str(),
            "error[usage]: bad\nnothing ran; tick 5\nfix: run `help` for the commands and the buttons"
        );
        let st = Stats {
            ran: 2,
            of: 3,
            tick_before: 5,
            tick_after: 9,
            closed: true,
            failed_cmd: 0,
        };
        assert_eq!(
            three_lines("adapter_failed", &PlayerText::for_test("x/y/z"), &st).as_str(),
            "error[adapter_failed]: command 3 of 3 failed\nran 2 of 3; run closed at tick 9\nfix: the game crashed and this run is over; tell the operator"
        );
        assert!(
            three_lines("failed", &PlayerText::for_test("m"), &st)
                .contains("\nran 2 of 3; tick 9\n")
        );
        assert!(
            three_lines("note_empty", &PlayerText::for_test("m"), &st)
                .contains("\nnothing written\n")
        );
    }
}
