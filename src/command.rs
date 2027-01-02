//! The player's command language: the step line a player types or sends (`hold`, `wait`, `tap`, `look`, ...), its parser,
//! its executor, the `help` text and the shapes the callers share (`Show`, `Until`, `Flow`, `LineClass`, `tap_loop`).
//! May depend on the engine (`run`, `run_store`), the view and text layers (`facts`, `lexicon`, `notebook`,
//! `player_text`), `outcome` and `settings`; the daemon, the connector, the MCP server, `play` and `autoplay` reach it
//! from above, and `main.rs` only dispatches to it.

use crate::protocol::{Capability, Hello, StandardKind};
use crate::run::Run;
pub(crate) use crate::until::Until;
use crate::{
    experience, facts, lexicon, notebook, outcome, player_text, protocol, provenance, settings,
};
use anyhow::{Context, Result, bail};
use std::io::Write;
use std::path::Path;

/// Agents assume games run in real time; they don't here.
pub(crate) const TIME_NOTE: &str = "The game is frozen between commands. Time advances only through inputs: `press <button> [times]`, \
`hold <button>... <ticks>`, `wait <ticks>` and `wait-until <event-kind>` (a tick is one game frame, computed instantly; `help` says how many \
ticks make a second and what this game takes). Big inputs are a normal frameskip: `hold right 600` or `wait 600` advances 600 ticks at once. \
A turn-based game moves only on `press`.";

/// After this many consecutive buttonless steps of 1–2 frames, `act` shows the batching tip.
const IDLE_TIP_AFTER: usize = 10;

/// `help` text. `{hz}` is filled with the run's ticks per second (`help_text`).
const HELP: &str = "\
The game is frozen between commands; only inputs advance time, instantly. Big inputs are a normal frameskip.
This game runs at {hz} ticks per second; every duration below is in ticks.
press <button> [times]       press 1 tick and release 1 tick, once or that many times; it releases first if the button is still held
      [--until <kind>[key=value]] [--max <presses>] [--press <ticks>] [--release <ticks>] [--wait-max <ticks>] [--mash]
                             with --until, repeat until an event of that kind (max 50 presses), waiting at most --wait-max ticks
                             (default {wait_max}, 10 s) for each page
hold <button>... <ticks>     hold the buttons for that many ticks
wait <ticks>                 do nothing for that many ticks
wait-until <kind>[key=value] [--max <ticks>]
                             do nothing until an event of that game or standard kind, optionally with data[key] equal to value (--max defaults to {wait_until_max} ticks, 60 s)
stop-if <kind>[key=value]    at the start of a `;` list: the whole call stops at the first such event, and the inputs after it are not run
look [json]                  perceive (text, or the full perception as JSON)
hash                         state hash at the current tick
layout                       screen layout as JSON (capability `layout`)
quit                         close the run
help                         this text
One action may run at most {max} ticks (600 s) in all, its inputs together (press, hold, wait, wait-until --max; a paced press counts every wait before each page). Split longer waits into more steps.
Separate inputs with `;` to run them in one call (stops at the first error; only the last prints the perception): hold right 10; wait 5
This game's event kinds: {kinds}
look, help, hash, layout and quit are not inputs: send each on its own, never inside a `;` list.";

/// `help` text of a turn-based game: no ticks to hold or wait for. Its last lines match `HELP`'s, which `help_for_tools` relies on.
const HELP_TURNS: &str = "\
The game is turn-based: it is frozen until you press a button, and each press is one input.
press <button> [times]       press a button, once or that many times
press <button> --until <kind>[key=value] [--max <presses>]
                             press until an event of that kind (max 50 presses)
stop-if <kind>[key=value]    at the start of a `;` list: the whole call stops at the first such event, and the inputs after it are not run
look [json]                  perceive (text, or the full perception as JSON)
hash                         state hash at the current tick
layout                       screen layout as JSON (capability `layout`)
quit                         close the run
help                         this text
One action may run at most {max} presses in all. Split more into more steps.
Separate inputs with `;` to run them in one call (stops at the first error; only the last prints the perception): press right 3; press yes
This game's event kinds: {kinds}
look, help, hash, layout and quit are not inputs: send each on its own, never inside a `;` list.";

/// `HELP` with this run's ticks per second, per-input cap and event kinds filled in (not the flight kinds: they are shown only as EXPERIENCE lines).
fn help_text(tick_rate: u32, kinds: &[protocol::EventKindDecl], turn_based: bool) -> String {
    let kinds: Vec<&str> = kinds
        .iter()
        .map(|k| k.kind.as_str())
        .filter(|k| !facts::is_experience_kind(k))
        .collect();
    let hz = u64::from(tick_rate);
    let help = if turn_based { HELP_TURNS } else { HELP };
    help.replace("{hz}", &hz.to_string())
        .replace(
            "{kinds}",
            &if kinds.is_empty() {
                "none".to_owned()
            } else {
                kinds.join(", ")
            },
        )
        .replace("{max}", &(hz * MAX_COMMAND_SECS).to_string())
        .replace("{wait_max}", &(hz * 10).to_string())
        .replace("{wait_until_max}", &(hz * 60).to_string())
}

// Tool-transport `help` replacements (no `hash`, `layout`, or `quit` tool).
const HELP_TOOLS_LOOK: &str =
    "look                         perceive: the `look` tool shows the game as it is now";
const HELP_TOOLS_LAST: &str =
    "look and help are tools of their own, not inputs: never put them inside a `;` list.";

/// `help` as a player on a tool transport (MCP, the tool loop) reads it: the shell variant without the commands that have no tool.
pub(crate) fn help_for_tools(full: &str) -> String {
    full.lines()
        .filter(|l| !(l.starts_with("hash ") || l.starts_with("layout ") || l.starts_with("quit ")))
        .map(|l| {
            if l.starts_with("look [json]") {
                HELP_TOOLS_LOOK
            } else if l.starts_with("look, help, hash, layout and quit are not inputs") {
                HELP_TOOLS_LAST
            } else {
                l
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Both `help` variants of a run, as `surface.json` records them next to the one the session was served.
pub(crate) fn help_variants(run: &Path) -> serde_json::Value {
    let full = settings::header_of(run).map_or_else(
        || help_text(60, &[], false),
        |h| help_text(h.tick_rate, &h.event_kinds, h.turn_based),
    );
    serde_json::json!({"shell": full, "tools": help_for_tools(&full)})
}

/// What one `act`/`session` call shows the agent: the view (strict, told, experience) and, with `--notes`, the notebook.
pub(crate) struct Show {
    pub view: facts::View,
    pub notes: Option<notebook::Reader>,
    /// `act --experience-since-fork`.
    pub exp_since_fork: bool,
    /// The run's lexicon (spec 3): applied at every formatting point below.
    pub lex: Option<lexicon::Lexicon>,
}

impl Show {
    fn map(&self, s: impl AsRef<str>) -> String {
        let s = s.as_ref();
        self.lex
            .as_ref()
            .map_or_else(|| s.to_string(), |l| l.apply(s))
    }

    fn map_value(&self, v: &serde_json::Value) -> serde_json::Value {
        self.lex
            .as_ref()
            .map_or_else(|| v.clone(), |l| l.apply_value(v))
    }
}

impl Command {
    /// `hold`, `wait`, `wait-until` and `press` are inputs; `look`, `hash`, `layout`, `help` and `quit` are not.
    fn is_input(&self) -> bool {
        matches!(
            self,
            Command::Input { .. } | Command::WaitUntil { .. } | Command::Press { .. }
        )
    }

    /// The most game frames this command can run.
    fn frames(&self) -> u64 {
        match self {
            Command::Input { frames, .. } => u64::from(*frames),
            Command::WaitUntil { max, .. } => u64::from(*max),
            // The worst case, read from `tap_loop`. A paced tap (`--until`, not `--mash`) waits up to `wait` ticks before
            // every page, then releases, presses and releases; any other tap is `max` presses and releases.
            Command::Press {
                until: Some(_),
                mash: false,
                max,
                press,
                release,
                wait,
                ..
            } => u64::from(*max) * (u64::from(*wait) + 2 * u64::from(*release) + u64::from(*press)),
            // One more release first, if the input before still held the button.
            Command::Press {
                max,
                press,
                release,
                ..
            } => u64::from(*max) * (u64::from(*press) + u64::from(*release)) + u64::from(*release),
            _ => 0,
        }
    }
}

impl Until {
    pub(crate) fn parse(s: &str, hello: &Hello) -> Result<Until> {
        let u = Until::split(s)?;
        known_kind(hello, &u.kind)?;
        Ok(Until {
            mapped: std_mapped(hello, &u.kind),
            ..u
        })
    }
}

pub(crate) enum Command {
    /// `hold` (some buttons) or `wait` (none) for `frames` ticks: one input row.
    Input {
        buttons: Vec<String>,
        frames: u32,
    },
    /// Step without buttons until an event of this game or standard kind (and data condition), at most `max` frames.
    WaitUntil {
        until: Until,
        max: u32,
    },
    /// Press `button` for `press` frames, release for `release`, repeat until `until` fires or `max` presses.
    /// Unless `mash`, it first waits (no buttons, at most `wait` frames) for the next dialogue page,
    /// so each press lands on a fully shown page.
    Press {
        button: String,
        until: Option<Until>,
        max: u32,
        press: u32,
        release: u32,
        mash: bool,
        wait: u32,
    },
    /// `stop-if`: not an input of its own; the inputs after it in the call stop at the first such event.
    StopIf(Until),
    Look {
        json: bool,
    },
    Hash,
    Layout,
    Quit,
    Help,
}

/// Parse one agent command. Errors are the agent's (bad syntax, unknown button), never fatal.
fn parse(line: &str, hello: &Hello) -> Result<Option<Command>> {
    let words: Vec<&str> = line.split_whitespace().collect();
    let Some((&verb, rest)) = words.split_first() else {
        return Ok(None);
    };
    let frames = |s: Option<&&str>| -> Result<u32> {
        let s = s.context(player_text::G_MISSING_TICKS)?;
        match s.parse::<u32>() {
            Ok(n) if n >= 1 => Ok(n),
            _ => bail!(
                "{}",
                player_text::fill(player_text::G_BAD_TICKS, &[("got", &format!("{s:?}"))])
            ),
        }
    };
    let buttons = |names: &[&str]| -> Result<Vec<String>> {
        let mut out: Vec<String> = vec![];
        for &b in names {
            if !hello.buttons.iter().any(|h| h == b) {
                return Err(outcome::coded(
                    "unknown_button",
                    player_text::fill(
                        player_text::G_UNKNOWN_BUTTON,
                        &[
                            ("button", &format!("{b:?}")),
                            ("buttons", &hello.buttons.join(" ")),
                        ],
                    ),
                ));
            }
            if !out.iter().any(|o| o == b) {
                out.push(b.to_string());
            }
        }
        Ok(out)
    };
    let no_args = |cmd: Command| {
        if rest.is_empty() {
            Ok(cmd)
        } else {
            bail!(
                "{}",
                player_text::fill(player_text::G_TAKES_NO_ARGS, &[("verb", verb)])
            )
        }
    };
    let cmd = match verb {
        "hold" => match rest.split_last() {
            Some((ticks, names)) if !names.is_empty() => {
                let (buttons, frames) = (buttons(names)?, frames(Some(ticks))?);
                // A turn-based game presses once per held tick, so a longer hold would be several presses in disguise.
                if hello.turn_based && buttons.len() > 1 {
                    bail!(player_text::G_ONE_BUTTON);
                }
                if hello.turn_based && frames > 1 {
                    bail!(
                        "{}",
                        player_text::fill(
                            player_text::G_HOLD_TURNS,
                            &[("button", &buttons.join(" ")), ("n", &frames.to_string())]
                        )
                    );
                }
                Command::Input { buttons, frames }
            }
            _ => bail!(player_text::G_USAGE_HOLD),
        },
        "step" => bail!(
            "{}",
            player_text::fill(player_text::G_STEP_GONE, &[("verb", verb)])
        ),
        "wait" if rest.len() == 1 => Command::Input {
            buttons: vec![],
            frames: frames(rest.first())?,
        },
        "wait" => bail!(player_text::G_USAGE_WAIT),
        "wait-until" => {
            let (kind, max) = match rest {
                [k] => (k, hello.tick_rate.saturating_mul(60).max(1)),
                [k, "--max", t] => (
                    k,
                    frames(Some(t)).context(player_text::fill(
                        player_text::G_FLAG_NAME,
                        &[("flag", "--max")],
                    ))?,
                ),
                _ => bail!(player_text::G_USAGE_WAIT_UNTIL),
            };
            Command::WaitUntil {
                until: Until::parse(kind, hello)?,
                max,
            }
        }
        "stop-if" => match rest {
            [k] => Command::StopIf(Until::parse(k, hello)?),
            _ => bail!(player_text::G_USAGE_STOP_IF),
        },
        // `tap` is the old name of `press`.
        "press" | "tap" => {
            const USAGE: player_text::Tpl = player_text::G_USAGE_PRESS;
            let (Some(&button), mut flags) = (rest.first(), rest.get(1..).unwrap_or(&[])) else {
                bail!(USAGE)
            };
            let button = buttons(&[button])?.remove(0);
            let mut times = None;
            if let Some((n, tail)) = flags.split_first()
                && !n.starts_with("--")
            {
                times = Some(n.parse::<u32>().ok().filter(|n| *n >= 1).context(USAGE)?);
                flags = tail;
            }
            let (mut until, mut max, mut press, mut release, mut mash, mut wait) =
                (None, None, None, None, false, None);
            let number = |flag: &str, val: &&str| {
                frames(Some(val)).context(player_text::fill(
                    player_text::G_FLAG_NAME,
                    &[("flag", flag)],
                ))
            };
            while let [flag, tail @ ..] = flags {
                if *flag == "--mash" {
                    mash = true;
                    flags = tail;
                    continue;
                }
                let [val, tail @ ..] = tail else { bail!(USAGE) };
                match *flag {
                    "--wait-max" => wait = Some(number(flag, val)?),
                    "--until" => until = Some(Until::parse(val, hello)?),
                    "--max" => max = Some(number(flag, val)?),
                    "--press" => press = Some(number(flag, val)?),
                    "--release" => release = Some(number(flag, val)?),
                    _ => bail!(USAGE),
                }
                flags = tail;
            }
            if times.is_some() && max.is_some() {
                bail!(USAGE);
            }
            if hello.turn_based {
                if mash || press.is_some() || release.is_some() || wait.is_some() {
                    bail!(player_text::G_PRESS_NO_TIMING);
                }
                // Without --until it is exactly what `hold <button> <times>` records.
                if until.is_none() {
                    Command::Input {
                        buttons: vec![button],
                        frames: times.or(max).unwrap_or(1),
                    }
                } else {
                    Command::Press {
                        button,
                        until,
                        max: times.or(max).unwrap_or(50),
                        press: 1,
                        release: 0,
                        mash: true,
                        wait: 0,
                    }
                }
            } else {
                let default = if until.is_some() { 50 } else { 1 };
                Command::Press {
                    button,
                    until,
                    max: times.or(max).unwrap_or(default),
                    press: press.unwrap_or(1),
                    release: release.unwrap_or(1),
                    mash,
                    wait: wait.unwrap_or_else(|| hello.tick_rate.saturating_mul(10).max(1)),
                }
            }
        }
        "look" => match rest {
            [] => Command::Look { json: false },
            ["json"] => Command::Look { json: true },
            _ => bail!(player_text::G_USAGE_LOOK),
        },
        "hash" => no_args(Command::Hash)?,
        "layout" if !hello.capabilities.contains(&Capability::Layout) => {
            bail!(player_text::G_NO_LAYOUT)
        }
        "layout" => no_args(Command::Layout)?,
        "quit" => no_args(Command::Quit)?,
        "help" => Command::Help,
        _ => {
            return Err(outcome::coded(
                "unknown_command",
                player_text::fill(
                    player_text::G_UNKNOWN_COMMAND,
                    &[("verb", &format!("{verb:?}"))],
                ),
            ));
        }
    };
    let cap = u64::from(hello.tick_rate) * MAX_COMMAND_SECS;
    if cmd.frames() > cap {
        bail!("{}", over_cap(cap, cmd.frames()));
    }
    Ok(Some(cmd))
}

/// No ACTION (all its inputs together) may run longer than this much game time (a typo like `wait 1e30` would hang for hours).
pub(crate) const MAX_COMMAND_SECS: u64 = 600;

/// The usage error for an action over the cap; one text for a single input and for a sum.
fn over_cap(cap: u64, asked: u64) -> player_text::PlayerText {
    player_text::fill(
        player_text::G_TOO_LONG_ACTION,
        &[
            ("cap", &cap.to_string()),
            ("secs", &MAX_COMMAND_SECS.to_string()),
            ("asked", &asked.to_string()),
        ],
    )
}

/// A tap loop: press, release, repeat. See `Command::Press`.
pub(crate) struct TapSpec<'a> {
    pub button: &'a str,
    pub until: Option<&'a Until>,
    pub max: u32,
    pub press: u32,
    pub release: u32,
    /// Wait (no buttons, at most `wait` frames) for each page before pressing.
    pub paced: bool,
    pub wait: u32,
}

pub(crate) struct TapOut {
    pub events: Vec<protocol::Event>,
    pub taps: u32,
    /// The event that stopped it: the `--until` event or any `choice`.
    pub hit: Option<protocol::Event>,
}

/// The tap rule shared by `tap` and `autoplay --auto-advance`. A tap never auto-picks: any `choice`
/// (standard or mapped from a game kind) also stops it. Paced: wait with no buttons until the next page is
/// fully shown, then one press and one release, like a person reading, because pressing mid-typing would
/// fast-forward the text.
pub(crate) fn tap_loop(run: &mut Run, spec: &TapSpec) -> Result<TapOut> {
    let choices = std_mapped(&run.hello, "choice");
    let matches = |e: &protocol::Event| {
        e.kind == "choice" || choices.contains(&e.kind) || spec.until.is_some_and(|u| u.matches(e))
    };
    let dialogue = std_mapped(&run.hello, "dialogue_line");
    let is_page = |e: &protocol::Event| e.kind == "dialogue_line" || dialogue.contains(&e.kind);
    let (mut events, mut taps, mut hit, mut shown) = (vec![], 0, None, false);
    let button = spec.button.to_string();
    // A button still held from the input before would make the first tick more of that hold, not a press.
    let mut held_before = !spec.paced && spec.release > 0 && run.holds(spec.button)?;
    'taps: while taps < spec.max {
        if std::mem::take(&mut held_before) {
            let got = run.step(&[], spec.release, None)?;
            hit = got.iter().find(|e| matches(e)).cloned();
            events.extend(got);
            if hit.is_some() || run.halted() {
                break 'taps;
            }
        }
        if spec.paced && !shown {
            let got = run.step_until(
                &[],
                spec.wait,
                Some(("dialogue_line", &|e: &protocol::Event| {
                    matches(e) || is_page(e)
                })),
                None,
            )?;
            hit = got.iter().find(|e| matches(e)).cloned();
            events.extend(got);
            if hit.is_some() || run.halted() {
                break 'taps;
            }
        }
        if spec.paced {
            // Some games ignore a press on the tick a page finishes (their own "release, then
            // press" rule): hold nothing for `release` frames first, so the press is fresh.
            let got = run.step(&[], spec.release, None)?;
            hit = got.iter().find(|e| matches(e)).cloned();
            events.extend(got);
            if hit.is_some() || run.halted() {
                break 'taps;
            }
        }
        taps += 1;
        shown = false;
        for (held, frames) in [(Some(&button), spec.press), (None, spec.release)] {
            if frames == 0 {
                continue;
            }
            let buttons: Vec<String> = held.cloned().into_iter().collect();
            let got = run.step(&buttons, frames, None)?;
            hit = got.iter().find(|e| matches(e)).cloned();
            shown |= got.iter().any(&is_page);
            events.extend(got);
            if hit.is_some() || run.halted() {
                break 'taps;
            }
        }
    }
    Ok(TapOut { events, taps, hit })
}

/// The perception as the agent reads it: told and strict filtering, the EXPERIENCE lines and, with
/// `--notes`, the NOTES block.
fn observe(run: &mut Run, show: &Show) -> Result<String> {
    let mut p = run.perceive()?;
    if crate::settings::play_settings(&run.dir)?.picture {
        (p.text, p.lines) = (crate::player_text::PICTURE_BELOW.as_str().into(), None); // `gruesight play` adds the picture
    }
    let exp = experience::lines_since(
        &run.dir,
        &run.header,
        show.view.facts,
        run.tick,
        show.exp_since_fork,
    )?;
    let mut text = provenance::view_text(&p, &show.view, &exp);
    if let Some(r) = &show.notes
        && let Some(block) = r.block(&r.visible_lines())
    {
        text = format!("{text}\n{block}");
    }
    Ok(show.map(&text))
}

/// The note lines of `help`, shown only when the run shows notes. The shell commands and the tools have the same three names; an agent under
/// `GRUESIGHT_ROLE` reads no run directory (the session's run is filled in for it).
fn notes_help(h: &protocol::Header) -> String {
    const TAIL: &str =
        "Notes are hypotheses, shown below the observation; they never override what you see.";
    let st = settings::RunSettings::of(h);
    // on a reflect run nobody writes during play: the notes come after it. A run without memory settings takes notes only through a connector that names its notebook
    let write = if st.fresh {
        st.write == protocol::MemWrite::Free
    } else {
        outcome::tool_transport() && std::env::var("GRUESIGHT_MEMORY_WRITE").as_deref() != Ok("off")
    };
    let run = if outcome::role() {
        ""
    } else {
        " --run <run-dir>"
    };
    match (outcome::tool_transport(), write) {
        (true, true) => format!(
            "To keep a fact for later runs, use the `save_note` tool (any time during play); `replace_note` corrects a note and `list_notes` lists them. {TAIL}"
        ),
        (true, false) => {
            format!("The `list_notes` tool lists the notes kept for this game. {TAIL}")
        }
        (false, true) => format!(
            "To keep a fact for later runs: `gruesight save-note{run} \"<what you learned>\"` (any time during play); `gruesight replace-note{run} <id> \"<text>\"` corrects a note and `gruesight list-notes{run}` lists them. {TAIL}"
        ),
        (false, false) => {
            format!("`gruesight list-notes{run}` lists the notes kept for this game. {TAIL}")
        }
    }
}

/// Run one command and print its output followed by a blank line. Errors are fatal (adapter failed).
/// `show.view`: print only what the agent may see (strict, told, experience).
/// `last`: this is the final command of its line, so it prints the perception and the blank line
/// that ends the response. Earlier commands of a batch print only their ticks and events.
///
/// `later`: how many inputs of the call come after this command. If a death cuts this command short they are not
/// run, and the output ends with `DIED`.
pub(crate) fn exec(
    run: &mut Run,
    cmd: Command,
    out: &mut impl Write,
    show: &Show,
    mut last: bool,
    later: usize,
) -> Result<()> {
    let strict = show.view.strict;
    let data = |e: &protocol::Event| {
        if strict {
            provenance::strict_data(&e.data, &e.sources)
        } else {
            e.data.clone()
        }
    };
    // The flight events feed the EXPERIENCE lines; they are not printed (with the channel off they would
    // leak its facts, and with it on they would repeat the line).
    let event_line = |e: &protocol::Event| {
        let span = e
            .span
            .as_ref()
            .map(|s| format!(" [{}]", show.map(s)))
            .unwrap_or_default();
        format!(
            "event {} {}{span} {}",
            e.tick,
            e.kind,
            show.map_value(&data(e))
        )
    };
    let shown = |e: &&protocol::Event| !facts::is_experience_kind(&e.kind);
    match cmd {
        Command::Input { buttons, frames } => {
            // Many tiny buttonless steps in a row usually mean the agent thinks the game runs in real time.
            let idle = buttons.is_empty() && frames <= 2;
            let streak = if idle {
                run.trailing_idle_steps()? + 1
            } else {
                0
            };
            let tip = streak > IDLE_TIP_AFTER
                && (streak - IDLE_TIP_AFTER - 1).is_multiple_of(IDLE_TIP_AFTER);
            let events = run.step(&buttons, frames, tip.then_some("batch_steps"))?;
            last |= run.halted();
            writeln!(out, "tick {}", run.tick)?;
            for e in events.iter().filter(shown) {
                writeln!(out, "{}", event_line(e))?;
            }
            if last {
                writeln!(out, "{}", observe(run, show)?)?;
            }
            if tip {
                let hz = run.header.tick_rate;
                writeln!(
                    out,
                    "{}",
                    show.map(player_text::fill(
                        player_text::IDLE_TIP,
                        &[
                            ("streak", &streak.to_string()),
                            ("hz", &hz.to_string()),
                            ("ten", &(hz * 10).to_string())
                        ]
                    ))
                )?;
            }
        }
        Command::WaitUntil { until, max } => {
            let events =
                run.step_until(&[], max, Some((&until.raw, &|e| until.matches(e))), None)?;
            last |= run.halted();
            writeln!(out, "tick {}", run.tick)?;
            for e in events.iter().filter(shown) {
                writeln!(out, "{}", event_line(e))?;
            }
            if last {
                writeln!(out, "{}", observe(run, show)?)?;
            }
            match events.iter().find(|e| until.matches(e)) {
                Some(e) => writeln!(
                    out,
                    "{}",
                    show.map(format!("stopped by {} at tick {}", e.kind, e.tick))
                )?,
                None => writeln!(
                    out,
                    "{}",
                    show.map(format!(
                        "no {} within {max} ticks (stopped at tick {})",
                        until.raw, run.tick
                    ))
                )?,
            }
        }
        Command::Press {
            button,
            until,
            max,
            press,
            release,
            mash,
            wait,
        } => {
            let choices = std_mapped(&run.hello, "choice");
            let dialogue = std_mapped(&run.hello, "dialogue_line");
            // Paced (default, with --until): wait with no buttons until the next page is fully shown, then
            // one press and one release. --mash (press every other frame, no waiting) is opt-in.
            let spec = TapSpec {
                button: &button,
                until: until.as_ref(),
                max,
                press,
                release,
                paced: until.is_some() && !mash,
                wait,
            };
            let TapOut { events, taps, hit } = tap_loop(run, &spec)?;
            run.cut |= run.halted(); // the loop ends at a death or the run's end, before its press, release or taps are done
            last |= run.halted();
            writeln!(out, "tick {}", run.tick)?;
            for e in events.iter().filter(shown) {
                // Every page that fired, in order, as `say ...`; other events as usual.
                let said = (e.kind == "dialogue_line" || dialogue.contains(&e.kind))
                    .then(|| {
                        protocol::StandardEvent::parse(
                            protocol::StandardKind::DialogueLine,
                            &data(e),
                        )
                        .ok()
                    })
                    .flatten();
                if let Some(protocol::StandardEvent::DialogueLine {
                    speaker,
                    line,
                    page,
                    pages,
                }) = said
                {
                    let pg = match (page, pages) {
                        (Some(p), Some(n)) => format!(" (page {p}/{n})"),
                        (Some(p), None) => format!(" (page {p})"),
                        _ => String::new(),
                    };
                    writeln!(
                        out,
                        "{}",
                        show.map(format!(
                            "say {} {}:{pg} {line}",
                            e.tick,
                            speaker.as_deref().unwrap_or("-")
                        ))
                    )?;
                    continue;
                }
                writeln!(out, "{}", event_line(e))?;
            }
            if last {
                writeln!(out, "{}", observe(run, show)?)?;
            }
            match (&until, hit) {
                (_, Some(e)) if e.kind == "choice" || choices.contains(&e.kind) => writeln!(
                    out,
                    "{}",
                    show.map(format!(
                        "stopped at a choice ({}) at tick {} after {taps} presses; pick it yourself",
                        e.kind, e.tick
                    ))
                )?,
                (Some(_), Some(e)) => writeln!(
                    out,
                    "{}",
                    show.map(format!(
                        "stopped by {} at tick {} after {taps} presses",
                        e.kind, e.tick
                    ))
                )?,
                (Some(u), None) => writeln!(
                    out,
                    "{}",
                    show.map(format!(
                        "no {} within {taps} presses (stopped at tick {})",
                        u.raw, run.tick
                    ))
                )?,
                // stopped during the release that comes first
                (None, _) if taps == 0 => writeln!(
                    out,
                    "{}",
                    show.map(format!("{button} was not pressed (stopped at tick {})", run.tick))
                )?,
                (None, _) if taps > 1 => {
                    writeln!(out, "{}", show.map(format!("pressed {button} {taps} times")))?
                }
                (None, _) => writeln!(out, "{}", show.map(format!("pressed {button}")))?,
            }
        }
        // A look is an observation, never a step: it is recorded in its own short transaction, then shown.
        Command::Look { json: false } => {
            let text = observe(run, show)?;
            run.record_look(&text)?;
            writeln!(out, "{text}")?
        }
        Command::Look { json: true } => {
            let p = run.perceive()?;
            let exp = experience::lines_since(
                &run.dir,
                &run.header,
                show.view.facts,
                run.tick,
                show.exp_since_fork,
            )?;
            let text = serde_json::to_string(&show.map_value(&serde_json::to_value(
                provenance::with_experience(provenance::seen(&p, &show.view), &exp),
            )?))?;
            run.record_look(&text)?;
            writeln!(out, "{text}")?
        }
        // Reads write nothing: the hash is shown, not recorded.
        Command::Hash => {
            let h = run.current_hash()?;
            writeln!(out, "hash {} {}", h.tick, h.hash)?;
        }
        Command::Layout => writeln!(
            out,
            "{}",
            serde_json::to_string(&show.map_value(&serde_json::to_value(run.layout()?)?))?
        )?,
        Command::Help => {
            writeln!(
                out,
                "{}",
                show.map(help_text(
                    run.header.tick_rate,
                    &run.header.event_kinds,
                    run.header.turn_based
                ))
            )?;
            // a run that did not start in this process (a fork, a resume) never printed the `new` hints: show them here
            for l in facts::preamble(&run.header, &run.hello, &show.view) {
                writeln!(out, "{}", show.map(&l))?;
            }
            if let Some(g) = run.goal_line() {
                writeln!(out, "{}", show.map(g))?;
            }
            if show.notes.is_some() {
                writeln!(out, "{}", show.map(notes_help(&run.header)))?;
            }
        }
        Command::Quit | Command::StopIf(_) => unreachable!("handled by the caller"),
    }
    if let Some((kind, tick)) = run.stopped.clone().filter(|_| !run.died && !run.over) {
        let t = tick.to_string();
        writeln!(
            out,
            "{}",
            show.map(player_text::fill(
                player_text::STOPPED_IF,
                &[("kind", &kind), ("tick", &t)]
            ))
        )?;
    }
    if run.died && later > 0 {
        writeln!(out, "{}", show.map(died_line(later)))?;
    } else if run.died && run.cut {
        writeln!(out, "{}", show.map(player_text::DIED_CUT))?;
    }
    if last {
        writeln!(out)?;
    }
    out.flush()?;
    Ok(())
}

fn died_line(later: usize) -> player_text::PlayerText {
    player_text::fill(player_text::DIED, &[("n", &later.to_string())])
}

/// Game kinds whose `standard` mapping is the standard kind `kind` (they also match `wait-until`/`tap --until`).
fn std_mapped(hello: &Hello, kind: &str) -> Vec<String> {
    hello
        .event_kinds
        .iter()
        .filter(|d| {
            d.standard.is_some_and(|s| {
                serde_json::to_value(s)
                    .ok()
                    .and_then(|v| v.as_str().map(|v| v == kind))
                    .unwrap_or(false)
            })
        })
        .map(|d| d.kind.clone())
        .collect()
}

fn known_kind(hello: &Hello, kind: &str) -> Result<()> {
    if hello.event_kinds.iter().any(|d| d.kind == kind) || StandardKind::ALL_NAMES.contains(&kind) {
        return Ok(());
    }
    let game: Vec<&str> = hello.event_kinds.iter().map(|d| d.kind.as_str()).collect();
    Err(outcome::coded(
        "unknown_kind",
        player_text::fill(
            player_text::G_UNKNOWN_KIND,
            &[
                ("kind", &format!("{kind:?}")),
                ("game", &game.join(" ")),
                ("standard", &StandardKind::ALL_NAMES.join(" ")),
            ],
        ),
    ))
}

/// What one input line did.
pub(crate) enum Flow {
    /// Nothing to run (blank line).
    Empty,
    /// Every command ran.
    Done,
    /// Every command ran, then the line asked to close the run (the caller closes it).
    Quit,
    /// A command did not parse; nothing ran. The message and its error code.
    Usage(player_text::PlayerText, &'static str),
}

/// Run one agent line: `cmd; cmd; ...`. All commands are parsed first, so a typo runs nothing.
///
/// A line of inputs (`hold`, `wait`, `wait-until`, `tap`) is ONE step: the inputs run in order, and then the
/// whole call is committed to the run store in one transaction (`Run::commit_call`); only after that is anything
/// written to `out`. A death in an input ends the call there: the inputs after it are not run (the step stores
/// how many). A read (`look`, `hash`, `layout`, `help`) is not a step: it writes nothing to the run.
/// Output: a single command prints as before; a batch prints `> <command>` then that command's tick and events,
/// and only the last command that ran adds the perception.
pub(crate) fn run_line(
    run: &mut Run,
    line: &str,
    out: &mut impl Write,
    show: &Show,
) -> Result<Flow> {
    run_line_st(run, line, out, show, &mut outcome::Stats::default())
}

/// `run_line`, also reporting into `st` how many commands ran, of how many, and the ticks (also on an `Err`).
/// On an `Err` nothing was committed or shown: the records the call appended are dropped and the run directory
/// is rebuilt from the database (`Run::rollback`).
pub(crate) fn run_line_st(
    run: &mut Run,
    line: &str,
    out: &mut impl Write,
    show: &Show,
    st: &mut outcome::Stats,
) -> Result<Flow> {
    let mut buf: Vec<u8> = vec![];
    let res = run_line_buffered(run, line, &mut buf, show, st);
    match res {
        Ok(flow) => {
            // The call is committed (or was a read): now it may be shown, and logged as shown.
            let mut out = lexicon::tee(out); // under a lexicon: also into view.log
            out.write_all(&buf)?;
            out.flush()?;
            Ok(flow)
        }
        Err(e) => {
            run.rollback();
            st.failed_cmd = st.ran + 1; // which command stopped it
            st.ran = 0; // the call did not commit, so none of its commands counts as run
            Err(e)
        }
    }
}

/// A line's commands, parsed. The `Err` side is what the call answers without running anything: `Flow::Empty` or
/// `Flow::Usage` (a typo, or a read in a batch).
struct Parsed<'a> {
    segs: Vec<&'a str>,
    cmds: Vec<Command>,
}

fn parse_line<'a>(line: &'a str, hello: &Hello) -> std::result::Result<Parsed<'a>, Flow> {
    let segs: Vec<&str> = line
        .split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let n = segs.len();
    let mut cmds = vec![];
    for (i, seg) in segs.iter().enumerate() {
        match parse(seg, hello) {
            Ok(Some(c @ Command::StopIf(_)))
                if cmds.iter().all(|c| matches!(c, Command::StopIf(_))) && i + 1 < n =>
            {
                cmds.push(c)
            }
            Ok(Some(Command::StopIf(_))) => {
                return Err(Flow::Usage(player_text::G_STOP_IF_FIRST.text(), "usage"));
            }
            Ok(Some(c)) if n > 1 && !c.is_input() => {
                let verb = seg.split_whitespace().next().unwrap_or_default();
                return Err(Flow::Usage(
                    player_text::fill(
                        player_text::G_NOT_AN_INPUT,
                        &[
                            ("n", &(i + 1).to_string()),
                            ("of", &n.to_string()),
                            ("seg", seg),
                            ("verb", verb),
                        ],
                    ),
                    "batch",
                ));
            }
            Ok(Some(c)) => cmds.push(c),
            Ok(None) => unreachable!("empty segments are filtered"),
            Err(e) if n == 1 => {
                return Err(Flow::Usage(
                    player_text::PlayerText::from_error(&e),
                    outcome::code_of(&e).unwrap_or("usage"),
                ));
            }
            Err(e) => {
                return Err(Flow::Usage(
                    player_text::fill(
                        player_text::G_IN_BATCH,
                        &[
                            ("n", &(i + 1).to_string()),
                            ("of", &n.to_string()),
                            ("seg", seg),
                            ("why", player_text::PlayerText::from_error(&e).as_str()),
                        ],
                    ),
                    "batch",
                ));
            }
        }
    }
    if cmds.is_empty() {
        return Err(Flow::Empty);
    }
    // The cap holds for the whole call, so the step deadline (one per call) has a longest legitimate step.
    let (cap, total) = (
        u64::from(hello.tick_rate) * MAX_COMMAND_SECS,
        cmds.iter().map(Command::frames).sum::<u64>(),
    );
    if total > cap {
        return Err(Flow::Usage(over_cap(cap, total), "usage"));
    }
    Ok(Parsed { segs, cmds })
}

/// What a line is, for a front end that must route it (the daemon's `step`, `look` and `close` ops): nothing runs.
pub(crate) enum LineClass {
    /// One or more inputs: a step.
    Step,
    /// One read (`look`, `hash`, `layout`, `help`): not a step.
    Read,
    /// A lone `quit`: it closes the run, it is not a step.
    Quit,
}

pub(crate) fn line_class(line: &str, hello: &Hello) -> std::result::Result<LineClass, Flow> {
    let Parsed { cmds, .. } = parse_line(line, hello)?;
    Ok(match cmds.as_slice() {
        [Command::Quit] => LineClass::Quit,
        c if c.iter().any(Command::is_input) => LineClass::Step,
        _ => LineClass::Read,
    })
}

fn run_line_buffered(
    run: &mut Run,
    line: &str,
    out: &mut Vec<u8>,
    show: &Show,
    st: &mut outcome::Stats,
) -> Result<Flow> {
    let n = line
        .split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .count();
    *st = outcome::Stats {
        ran: 0,
        of: n,
        tick_before: run.tick,
        tick_after: run.tick,
        closed: false,
        failed_cmd: 0,
    };
    let Parsed { segs, mut cmds } = match parse_line(line, &run.hello) {
        Ok(p) => p,
        Err(flow) => return Ok(flow),
    };
    // A batch never holds `quit` (refused at parse); a standalone `quit` is the one command that reaches this.
    let quit = matches!(cmds.last(), Some(Command::Quit));
    if quit {
        cmds.pop();
    }
    let k = cmds.len();
    let step = cmds.iter().any(Command::is_input); // all inputs, or one read: a batch holds nothing else
    run.clear_halt();
    run.stop_if.clear();
    for (i, cmd) in cmds.into_iter().enumerate() {
        if n > 1 {
            writeln!(out, "> {}", show.map(segs[i]))?;
        }
        st.ran = i;
        if let Command::StopIf(u) = cmd {
            run.stop_if.push(u);
            continue;
        }
        let later = k - i - 1;
        exec(run, cmd, out, show, i + 1 == k, later).with_context(|| {
            player_text::fill(
                player_text::CMD_FAILED_CTX,
                &[
                    ("n", &(i + 1).to_string()),
                    ("of", &n.to_string()),
                    ("seg", segs[i]),
                    ("tick", &run.tick.to_string()),
                ],
            )
            .into_string()
        })?;
        st.ran = i + 1;
        st.tick_after = run.tick;
        if run.halted() {
            run.set_dropped(later);
            break;
        }
    }
    if step {
        let receipt = run.commit_call(line, &String::from_utf8_lossy(out))?;
        st.tick_after = run.tick;
        if receipt.closed {
            // The step that ended the run (its goal, its loss or its limit): the store closed the run in the same commit. The word is the one
            // `quit` has always printed; it follows the commit, so the stored observation is the text without it.
            st.closed = true;
            if let Some(l) = receipt.end_reason.and_then(player_text::ending_line) {
                writeln!(out, "{}", show.map(l))?;
            }
            writeln!(out, "closed")?;
        }
    }
    run.stop_if.clear();
    if !run.halted() {
        st.ran = n;
    }
    Ok(if quit { Flow::Quit } else { Flow::Done })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every `hold`/`wait` example in the sdlpop told-controls-2 text parses against the game's real buttons,
    /// so the told text cannot drift from the grammar.
    #[test]
    fn told_controls_2_examples_parse() {
        let hello: Hello = serde_json::from_value(serde_json::json!({
            "protocol": "gruesight/1", "game": "sdlpop", "game_version": "1", "tick_rate": 12, "screen": {"w": 320, "h": 200},
            "buttons": ["left", "right", "up", "down", "shift"], "starts": ["1"]
        }))
        .unwrap();
        let text = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/told/controls-2.txt"
        ))
        .unwrap();
        let examples: Vec<&str> = text
            .split('`')
            .skip(1)
            .step_by(2)
            .filter(|s| (s.starts_with("hold ") || s.starts_with("wait ")) && !s.contains('<'))
            .collect();
        assert!(examples.len() >= 4, "{examples:?}");
        for e in examples {
            let p = parse_line(e, &hello).unwrap_or_else(|_| panic!("does not parse: {e}"));
            assert!(p.cmds.iter().all(Command::is_input), "{e}");
        }
        // the semantics the text states: buttons together in one input, `;` inputs one after the other
        let p = parse_line("hold up right 5", &hello).ok().unwrap();
        assert!(
            matches!(&p.cmds[..], [Command::Input { buttons, frames: 5 }] if buttons == &["up", "right"])
        );
        let p = parse_line("hold left 10; hold up 5", &hello).ok().unwrap();
        assert_eq!(p.cmds.len(), 2);
        // `stop-if` goes before the inputs it stops, and nowhere else
        assert!(matches!(
            line_class("stop-if fail; stop-if scene; hold up 5", &hello),
            Ok(LineClass::Step)
        ));
        for bad in [
            "stop-if fail",
            "hold up 5; stop-if fail",
            "hold up 5; stop-if fail; wait 1",
            "stop-if fail; look",
            "stop-if",
            "stop-if carrier_pigeon; wait 1",
        ] {
            assert!(
                matches!(line_class(bad, &hello), Err(Flow::Usage(..))),
                "{bad}"
            );
        }
    }
}
