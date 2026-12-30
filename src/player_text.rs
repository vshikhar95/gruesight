//! Every sentence this program puts in front of a player outside the tool definitions, the server instructions, `help` and the
//! prompts (those four are written into `surface.json` as they are served). One place, because an experiment pins the
//! surface by its hash: a player-visible string that is not in the surface can change without the pin noticing.
//!
//! `player_text!` defines each string as a constant AND lists it in `ALL`, which `surface.json` records (field `player_text`).
//! A string is added by adding a line to the macro call below; a string defined anywhere else is caught by
//! `no_player_text_is_defined_elsewhere`, and `tests/mcp.rs::surface_covers_all_player_text` checks every error and tip a
//! real session returns against the recorded list.
//!
//! `{name}` in a text is a slot filled by `fill`; the surface keeps the template.
//!
//! Draft player text: the wording of everything below that design D13 or section 7.1 does not give is a draft (marked
//! `// draft` per group); a rule forces the meaning of some of them, not the words.

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::path::Path;

/// A template: one entry of the table. Only this module can make one (the field is private), so a bare literal is not a `Tpl`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Tpl(&'static str);

impl Tpl {
    /// The template itself, `{slots}` unfilled (what `surface.json` records).
    pub const fn as_str(self) -> &'static str {
        self.0
    }

    /// A template with no slots, as player text.
    pub fn text(self) -> PlayerText {
        PlayerText(self.0.to_owned())
    }
}

impl std::fmt::Display for Tpl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

/// Text a player may read, built only here: from a table entry (`fill`, `Tpl::text`, `three_lines`), or wrapped by one of the two
/// named doors below for words this table does not own. The constructors of a tool result, a daemon `usage` reply and a protocol
/// error take this type, so a bare `String` or `format!` cannot become one by accident (a compile error, not a source scan).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlayerText(String);

impl PlayerText {
    /// The game's or the adapter's own words (a receipt, a view, a perception): DATA read from the game, not harness wording, so not in the table.
    /// CALL SITES (the test `every_door_has_its_known_call_sites` lists the exact argument at each; a new site fails it until it is reviewed): `connector.rs` `look` (the daemon's
    /// `text` field) and `connector.rs` step (the receipt's `text`). Harness text is built with `fill` from a table entry, never passed here.
    pub fn game(s: &str) -> PlayerText {
        PlayerText(s.to_owned())
    }

    /// The output of this program's own CLI run as a child by the built-in tool loop: three-line errors built from table entries, or the game's words.
    /// CALL SITES: `player.rs` `Tools::run` (the `error[` tail of a child's output) and `Tools::simple` (stdout, and the `error[` tail of stderr).
    pub fn cli_output(s: &str) -> PlayerText {
        PlayerText(s.to_owned())
    }

    /// The text of a daemon `usage` reply: the daemon built it from table entries. CALL SITE: `connector.rs` (the `text` of a `usage` reply, as a function value).
    pub fn from_daemon(s: &str) -> PlayerText {
        PlayerText(s.to_owned())
    }

    /// A test's stand-in for text from the game.
    #[cfg(test)]
    pub fn for_test(s: &str) -> PlayerText {
        PlayerText(s.to_owned())
    }

    /// The `help` text as the connector serves it: harness-written, defined beside the command grammar (`command.rs`), recorded in `surface.json` as served.
    /// CALL SITE: `connector.rs` `help`.
    pub fn served_help(s: &str) -> PlayerText {
        PlayerText(s.to_owned())
    }

    /// The message of an error whose text was itself built from table entries (`bail!(fill(..))`, or a `with_context` from the table: `CMD_FAILED_CTX`, `opening`, `with_path`) or
    /// comes from the game's files. CALL SITES: `outcome.rs` (an `act` error before it is a `Fail`) and `command.rs` `parse_line` (a usage error of one segment of a line, twice).
    pub fn from_error(e: &anyhow::Error) -> PlayerText {
        PlayerText(format!("{e:#}"))
    }

    /// A failed call's message as `Fail` carries it (an error chain already rendered by `from_error`'s rules). CALL SITE: `outcome.rs` `finish`.
    pub fn from_error_text(s: &str) -> PlayerText {
        PlayerText(s.to_owned())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_string(self) -> String {
        self.0
    }

    /// `self`, a newline, then `next`.
    pub fn then(mut self, next: &PlayerText) -> PlayerText {
        self.0.push('\n');
        self.0.push_str(&next.0);
        self
    }

    /// `self`, a space, then `next`.
    pub fn then_space(mut self, next: &PlayerText) -> PlayerText {
        self.0.push(' ');
        self.0.push_str(&next.0);
        self
    }

    /// `self` followed by `line` and a newline.
    pub fn with_line(mut self, line: &PlayerText) -> PlayerText {
        self.0.push_str(&line.0);
        self.0.push('\n');
        self
    }

    /// `self` with the run's paths and words scrubbed as `lexicon::scrub` does.
    pub fn scrubbed(self) -> PlayerText {
        PlayerText(crate::lexicon::scrub(&self.0))
    }

    /// `self` with `lexicon::redact_only` applied (paths only).
    pub fn redacted(self) -> PlayerText {
        PlayerText(crate::lexicon::redact_only(&self.0))
    }
}

impl std::ops::Deref for PlayerText {
    type Target = str;
    fn deref(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for PlayerText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl AsRef<str> for PlayerText {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for Tpl {
    fn as_ref(&self) -> &str {
        self.0
    }
}

impl From<Tpl> for PlayerText {
    fn from(t: Tpl) -> PlayerText {
        t.text()
    }
}

impl From<Tpl> for String {
    fn from(t: Tpl) -> String {
        t.0.to_owned()
    }
}

impl From<PlayerText> for String {
    fn from(t: PlayerText) -> String {
        t.0
    }
}

macro_rules! player_text {
    ($($(#[$m:meta])* $name:ident = $text:expr;)*) => {
        $($(#[$m])* pub const $name: Tpl = Tpl($text);)*
        /// Every string above as `(constant name, text)`, in definition order.
        pub const ALL: &[(&str, &str)] = &[$((stringify!($name), $name.0)),*];
    };
}

player_text! {
    // ---- tools: the wording around the three-line errors (draft)
    STEP_ACTION_PROP = "one input, or several separated by ';', e.g. `hold <button> 10`";
    STEP_HINT = r#"step takes only {"action": "<game action>"}, e.g. {"action": "hold <button> 30"}. The run is fixed for this session."#;
    PICTURE_BELOW = "The game's screen at this tick is the picture that follows.";
    NO_ARGS_HINT = "look and help take no arguments. The run is fixed for this session.";
    NOTE_HINT = r#"save_note takes only {"text": "..."}. The run is fixed for this session."#;
    REPLACE_NOTE_HINT = r#"replace_note takes only {"id": "<8-hex note id>", "text": "..."}. Call list_notes to see the ids."#;
    NOTES_HINT = "list_notes takes no arguments";
    // draft player text: serde's own wording is never shown (it changes with a dependency version); these are ours
    BAD_ARGS_UNKNOWN_FIELD = "bad arguments for {tool}: unknown field `{field}`";
    BAD_ARGS_MISSING_FIELD = "bad arguments for {tool}: missing field `{field}`";
    BAD_ARGS_WRONG_TYPE = "bad arguments for {tool}: `{path}` has the wrong type";
    BAD_ARGS_GENERIC = "bad arguments for {tool}: they do not match what the tool takes";
    NOTE_BAD_ID = "bad arguments for {tool}: `id` must be an 8-character note id like 0a1b2c3d";
    UNKNOWN_TOOL = "unknown tool `{name}`; the tools are: {names}";
    UNKNOWN_TOOL_FIX = "call one of those tools";
    BAD_JSON = "the arguments for `{tool}` are not valid JSON";
    BAD_JSON_FIX = r#"send one JSON object, e.g. {"action": "hold <button> 10"}"#;
    CHECK_ARGS_FIX = "check the arguments and try again";
    TELL_OPERATOR_FIX = "tell the operator";
    /// `playtrace play` asks the model to use its tool when it answers in words only.
    NUDGE = "Use the step tool for every action.";
    /// The player stopped before the run was over (`remind`); `{why}` is empty or ": " and what is left.
    CONTINUE = "The run continues{why}. Keep playing.";
    REMIND_GOAL = "the goal is not reached yet";
    REMIND_STEPS = "{left} steps left";
    REMIND_TICKS = "{left} ticks left";
    /// The answer to a call the player's session ended before, when that session is continued after the run.
    SESSION_OVER = "nothing ran: the session is over";

    // ---- the connector's errors and notices
    /// Design section 7.1, accepted in section 11: the owner's draft wording.
    UNSEEN_RESULT = "your previous step did run, and its result is below. Nothing new ran. Read it, then send your next action.";
    STEP_BUSY = "another call is still running. Nothing ran. Wait for its result, then send your next call.";
    RUN_CLOSED = "this run is over, so nothing ran.";
    RUN_FAILED = "the game stopped working and this run is over, so nothing ran. Tell the operator.";
    RUN_CHANGED = "another session has stepped this run, so the game may have moved on. Nothing ran. Call `look` to see where it is now.";
    DAEMON_UNREACHABLE = "the game server did not answer. Nothing was lost: send the same step again.";
    LAST_RESULT_BELOW = "The last result is below.";
    EMPTY_ACTION = "empty action";
    EMPTY_COMMAND = "empty command";
    EMPTY_ACTION_FIX = "send one input, or several separated by ';'";
    TOO_LONG = "action is longer than 2000 characters";
    TOO_LONG_FIX = "send fewer inputs per step";
    UNREADABLE_RECEIPT = "the game server sent an unreadable receipt";
    HEAD_REFUSED = "the game server refused the head request";
    CALL_REFUSED = "the call was refused";
    CALL_FAILED = "the call failed";
    // draft player text: was `tool call failed: {e}`; the operator gets the cause on stderr
    TOOL_CALL_FAILED = "the tool call failed; tell the operator";

    // ---- what the daemon says to a front end (the connector prints these `usage` texts to the player)
    // draft player text: a read word sent as a step; one entry per case, since only `look` and `help` have a tool (the old wording named a `close` an MCP player does not have)
    D_LOOK_AS_STEP = "`look` is a read, not a step; call the `look` tool to see the game";
    D_HELP_AS_STEP = "`help` is a read, not a step; call the `help` tool for the inputs";
    D_READ_NOT_AVAILABLE = "`{action}` is a read, not a step, and it is not available to you";
    // draft player text: `quit` sent as a step; a player in an experiment cannot end the run (design section 11). The "nothing ran" line follows from the error's own shape.
    D_QUIT_AS_STEP = "`quit` is not an input";
    /// The operator's wording for a step-shaped line sent to the `look` op (a CLI or a script; a connector never does this).
    OP_NOT_A_READ = "`{read}` is not a read; send an action as a `step`, and `quit` as a `close`";
    OP_CLOSE_REASON = "`close` ends a run for quit, closed_by_harness, turn_cap or player_stuck, not {reason}";
    OP_BAD_REQUEST = "error: bad request: {why}";
    D_NO_STEP = "the call committed no step";
    // draft player text: harness-authored sentences that were literals or `format!`s outside this table; a detail from outside is a `{detail}` slot with paths removed
    D_NOT_A_STEP = "the call did not run as a step";
    VIEW_FAILED = "the game's view could not be built";
    ENVELOPE_FAILED = "the tool could not report its result; tell the operator";
    SPAWN_FAILED = "the tool could not start; tell the operator";
    NOTE_SOURCE_BAD = "a note source is 1 to 64 letters, digits, `-` or `_`";
    G_FLAG_NAME = "{flag}";
    // draft player text: the contexts that were `format!`s around an error, now table entries. The `_OP` ones are the operator's wording and name the path;
    // the others are what a player reads and have NO path slot (a player's text is never a scrubbed copy of a path: `with_path` picks by role)
    CMD_FAILED_CTX = "command {n} of {of} (`{seg}`) failed; reached tick {tick}";
    CTX_NOTEBOOK_OP = "--notebook {path}";
    CTX_NOTEBOOK = "the notebook path";
    OUTSIDE_OP = "{what}: {path} resolves outside {allowed}";
    OUTSIDE = "{what}: that path is not allowed (it resolves outside the folders a run may use)";
    OPENING_OP = "opening {path}";
    OPENING = "opening a file";
    NOTEBOOK_HEADER_BAD_OP = "run header: memory.notebook {path} must be a path inside the runs dir, or an absolute path inside the workspace; `..` is never allowed";
    NOTEBOOK_HEADER_BAD = "run header: memory.notebook must be a path inside the runs dir, or an absolute path inside the workspace; `..` is never allowed";
    D_READ_INCOMPLETE = "a read did not complete";

    // ---- the NOTES block and the notes tools
    // draft player text: the header and the status tags (a tag is shown only when the run's `claims_told` is true)
    NOTES_HEADER = "NOTES (yours, may be wrong) {shown} of {total}:";
    NOTES_BLOCK_LINE = "- {id} {tag} {fact}";
    NOTES_BLOCK_LINE_UNTAGGED = "- {id} {fact}";
    TAG_CHECKED = "[checked: ok]";
    TAG_CONTRADICTED = "[contradicted: saw {saw}]";
    TAG_UNCHECKED = "[unchecked]";
    TAG_OLD_BUILD = "[old build]";
    NOTES_COUNT = "{shown} of {total} notes";
    NOTES_LIST_LINE = "{id} {tag} {fact} by {by}{mark}";
    NOTES_LIST_LINE_UNTAGGED = "{id} {fact} by {by}{mark}";
    RETRACTED_MARK = " (retracted)";
    // draft player text: `notes --check` under a player role when the run does not tell its claims are checked
    NOTES_CHECK_NOT_TOLD = "`--check` is not available here; list the notes without it";
    NOTE_ECHO = "{verb} {id} {tag} {fact}";
    NOTE_ECHO_UNTAGGED = "{verb} {id} {fact}";
    NOTED = "noted";
    ALREADY_NOTED = "already noted";
    /// The word a step's result ends with when that step ended the run (rendered from the receipt's flag, never stored).
    CLOSED_WORD = "closed";
    /// `budget_shown = every_step`: the line after each result; `start`: the sentence after the server instructions.
    STEPS_LEFT = "Steps left: {left}.";
    TICKS_LEFT = "Ticks left: {left}.";
    INSTRUCTIONS_BUDGET = " You have {budget} steps; the run ends after the last one.";
    INSTRUCTIONS_TICKS = " You have {budget} ticks of game time; the run ends after the last one.";
    /// A run with a goal: the same sentences for every player (the server instructions, the system prompt, `new` and `help`).
    GOAL = "Goal: {goal}";
    GOAL_EVENT = "make the game report `{event}`.";
    GOAL_RULE = " The game itself decides when it is reached, and the run ends there. Keep playing until the run ends.";
    LOSE_RULE = " The run is lost if the game reports `{event}`.";
    /// What ended the run, before the word `closed`.
    END_GOAL = "Goal reached.";
    END_LOST = "The run is lost.";

    // ---- the line shapes of a three-line error
    ERROR_LINE = "error[{code}]: {msg}";
    FIX_LINE = "fix: {fix}";
    NOTHING_RAN = "nothing ran; tick {tick}";
    NOTHING_RAN_BARE = "nothing ran";
    NOTHING_WRITTEN = "nothing written";
    RAN_OF = "ran {ran} of {of}; tick {tick}";
    COMMAND_FAILED = "command {n} of {of} failed";
    RAN_RUN_CLOSED = "ran {ran} of {of}; run closed at tick {tick}";

    // ---- one fix line per error code
    FIX_USAGE = "run `help` for the commands and the buttons";
    FIX_UNKNOWN_COMMAND = "run `help` for the commands";
    FIX_UNKNOWN_BUTTON = "use one of the buttons listed, e.g. `hold right 10`";
    FIX_UNKNOWN_KIND = "use one of the event kinds listed";
    FIX_BATCH = "fix the command named, then send the whole line again";
    FIX_RUN_BUSY = "wait a moment and send the command again";
    FIX_RUN_CLOSED = "this run is over; nothing more can be played";
    FIX_ADAPTER_FAILED = "the game crashed and this run is over; tell the operator";
    FIX_DAEMON_UNAVAILABLE = "tell the operator; the game server is not running";
    FIX_NOTE_EMPTY = "say what you learned in one or two sentences";
    FIX_NOTE_BAD_TEXT = "write one line of plain text about the game, with no email address";
    FIX_NOTE_TOO_LONG = "shorten the note to its one key fact";
    FIX_NOTES_OFF = "play on without notes; a run takes notes only when it is started with them (`--preset learn-free`)";
    FIX_NO_SUCH_NOTE = "list the notes to see the ids that exist";
    FIX_OTHER = "send `look` to see the current state before retrying";

    // ---- what a step prints besides the game's own words
    /// The last line of a call a death cut short; `{n}` inputs were dropped.
    DIED = "You died. {n} later input(s) in this step were not run.";
    /// The last line of a call whose dying input itself was cut short and which has no later input to drop.
    DIED_CUT = "You died. The rest of this input was not run.";
    /// The last line of a call that its own `stop-if` ended.
    STOPPED_IF = "Stopped by {kind} at tick {tick}, as you asked. Whatever was left of this step was not run.";
    /// After many one-or-two-tick waits in a row; `{hz}` ticks are one second, `{ten}` ten seconds.
    IDLE_TIP = "tip: {streak} tiny waits in a row. The game is frozen between commands; `wait N` advances N ticks at once ({hz} = 1 s), e.g. `wait {ten}`.";

    // ---- the grammar's usage errors
    G_MISSING_TICKS = "missing tick count";
    G_BAD_TICKS = "tick count must be a whole number >= 1, got {got}";
    G_UNKNOWN_BUTTON = "unknown button {button}; buttons: {buttons}";
    G_TAKES_NO_ARGS = "{verb} takes no arguments";
    G_USAGE_HOLD = "usage: hold <button>... <ticks>";
    G_STEP_GONE = "`{verb}` is gone: use `hold <button>... <ticks>` (`wait <ticks>` for no buttons)";
    G_USAGE_WAIT = "usage: wait <ticks>";
    G_USAGE_WAIT_UNTIL = "usage: wait-until <event-kind>[key=value] [--max <ticks>]";
    G_USAGE_STOP_IF = "usage: stop-if <event-kind>[key=value]; <input>; ...";
    G_STOP_IF_FIRST = "`stop-if` goes at the start of a call, before the inputs it may stop, e.g. `stop-if <event-kind>; hold <button> 10`; nothing ran";
    G_USAGE_TAP = "usage: tap <button> [--until <event-kind>[key=value]] [--max <taps>] [--press <ticks>] [--release <ticks>] [--wait-max <ticks>] [--mash]";
    G_USAGE_LOOK = "usage: look [json]";
    G_NO_LAYOUT = "adapter lacks the layout capability";
    G_UNKNOWN_COMMAND = "unknown command {verb}; try `help`";
    // draft player text: reviewed with the surface in Phase 2
    G_TOO_LONG_ACTION = "at most {cap} ticks ({secs} s) in one action, all its inputs together; this one can run up to {asked}. Split it into more steps";
    G_BAD_CONDITION = "a condition looks like kind[key=value]";
    G_UNKNOWN_KIND = "unknown event kind {kind}; game kinds: {game}; standard kinds: {standard}";
    G_NO_COMMAND = "no command; try `help`";
    G_NOT_AN_INPUT = "command {n} of {of} (`{seg}`): `{verb}` is not an input, so it cannot be part of an action with other inputs; send it on its own; nothing ran";
    G_IN_BATCH = "command {n} of {of} (`{seg}`): {why}; nothing ran";

    // ---- the note commands
    NOTE_TOO_LONG = "note too long: {len} characters; the limit is {limit}";
    NOTE_STORAGE_LONG = "note too long: {len} bytes of JSON besides its text, the limit is {limit}; shorten the text";
    NOTE_CONTROL_CHAR = "a note is one line of plain text: no newline, tab or other control character";
    NOTE_EMAIL = "a note may not contain an email address; say what you learned about the game";
    NOTE_EMPTY = "an empty note: say what you learned";
    NO_SUCH_NOTE = "{id}: no such note in {where}";
    NOTES_NOT_ON = "notes are off in this run";
    NOTE_WRITE_OFF = "this run fixes memory.write=off: notes are refused";
    NOTE_AFTER_CLOSE = "this run fixes memory.write={mode}: notes are accepted only after the run is closed (`quit`)";
    // draft player text: `--source` is the harness's stamp (the environment's PLAYTRACE_NOTE_SOURCE is honoured, the flag is not)
    NOTE_SOURCE_BY_HARNESS = "the source of a note is set by the harness; leave out --source";
}

/// A sentence about a path: the operator's (`operator`, with `{path}`), or, under any player role, the entry that has no path slot (`player`; `slots` fill its other
/// slots). Not a scrubbed copy: a player's text is never built from a path, so nothing about a path with spaces, a relative path or `key=/x` can leak through a scrub.
pub fn with_path(
    player: Tpl,
    operator: Tpl,
    slots: &[(&str, &str)],
    path: &std::path::Path,
) -> String {
    if crate::settings::role().is_some() {
        return fill(player, slots).into_string();
    }
    let p = path.display().to_string();
    let mut all = slots.to_vec();
    all.push(("path", &p));
    fill(operator, &all).into_string()
}

/// The context `opening <path>` of a file that could not be opened: with the path for the operator, without it for a player.
pub fn opening(path: &std::path::Path) -> String {
    with_path(OPENING, OPENING_OP, &[], path)
}

/// `t` with each `{name}` slot filled from `slots`.
pub fn fill(t: Tpl, slots: &[(&str, &str)]) -> PlayerText {
    let mut s = t.0.to_owned();
    for (k, v) in slots {
        s = s.replace(&format!("{{{k}}}"), v);
    }
    PlayerText(s)
}

/// The refusal for a name that is not one of the session's tools (a three-line tool result and the protocol error say the same).
pub fn unknown_tool(name: &str, names: &[&str]) -> PlayerText {
    fill(
        UNKNOWN_TOOL,
        &[("name", name), ("names", &names.join(", "))],
    )
}

/// The fix line of an error code.
pub fn fix_of(code: &str) -> Tpl {
    match code {
        "usage" => FIX_USAGE,
        "unknown_command" => FIX_UNKNOWN_COMMAND,
        "unknown_button" => FIX_UNKNOWN_BUTTON,
        "unknown_kind" => FIX_UNKNOWN_KIND,
        "batch" => FIX_BATCH,
        "run_busy" => FIX_RUN_BUSY,
        "run_closed" => FIX_RUN_CLOSED,
        "adapter_failed" => FIX_ADAPTER_FAILED,
        "daemon_unavailable" => FIX_DAEMON_UNAVAILABLE,
        "note_empty" => FIX_NOTE_EMPTY,
        "note_bad_text" => FIX_NOTE_BAD_TEXT,
        "note_too_long" => FIX_NOTE_TOO_LONG,
        "notes_off" => FIX_NOTES_OFF,
        "no_such_note" => FIX_NO_SUCH_NOTE,
        _ => FIX_OTHER,
    }
}

/// `error[code]: msg`, then `ran_line`, then `fix: ...`.
pub fn three_lines(code: &str, msg: &PlayerText, ran_line: &PlayerText, fix: Tpl) -> PlayerText {
    fill(ERROR_LINE, &[("code", code), ("msg", msg.as_str())])
        .then(ran_line)
        .then(&fill(FIX_LINE, &[("fix", fix.0)]))
}

/// The settings of a run a player can feel (the run row's `budget_shown`, `claims_told`, `note_limit` and the budget).
#[derive(Debug, Clone, PartialEq)]
pub struct Knobs {
    pub ends: crate::store::runs::Ends,
    /// The tick the run's own play started at (a fork's cut).
    pub from_tick: u64,
    pub step_budget: Option<u64>,
    pub fork_seq: u64,
    pub note_limit: u64,
    /// `hidden`, `start` or `every_step`.
    pub budget_shown: String,
    pub claims_told: bool,
}

/// The settings of the run in `dir` a player can feel, from its row (one read; no run file is parsed). A directory
/// with no `run.id` (a legacy run) has no row and takes the defaults.
pub fn read_knobs(dir: &Path, game: Option<&Path>) -> Result<Knobs> {
    if crate::store::runs::read_run_id(dir)?.is_none() {
        return Ok(Knobs::default());
    }
    let (workspace, id) = crate::workspace::locate(dir, game)?;
    ensure!(
        workspace.join(crate::store::DB_FILE).exists(),
        "no workspace database at {}: run {id} is not in that workspace",
        workspace.join(crate::store::DB_FILE).display()
    );
    let r = crate::store::runs::read_run(&crate::store::open(&workspace)?, &id)?
        .with_context(|| format!("no such run {id}"))?;
    Ok(Knobs::of(r))
}

/// `read_knobs` for a caller that may meet a run its resolved database does not hold (a legacy directory, no database at
/// the resolved workspace: the defaults, as `recap` reads such a run). A database that exists but cannot be opened or read,
/// or that holds no row for a run with a `run.id`, is an error: a stored run's own limit must never silently become the default.
pub fn read_knobs_or_default(dir: &Path, game: Option<&Path>) -> Result<Knobs> {
    if crate::store::runs::read_run_id(dir)?.is_none() {
        return Ok(Knobs::default());
    }
    let (workspace, id) = crate::workspace::locate(dir, game)?;
    if !workspace.join(crate::store::DB_FILE).exists() {
        return Ok(Knobs::default());
    }
    match crate::store::runs::read_run(&crate::store::open(&workspace)?, &id)? {
        Some(r) => Ok(Knobs::of(r)),
        None => bail!(
            "run {id} is in no row of {}: a stored run's settings are not guessed",
            workspace.join(crate::store::DB_FILE).display()
        ),
    }
}

impl Default for Knobs {
    fn default() -> Knobs {
        Knobs {
            ends: Default::default(),
            from_tick: 0,
            step_budget: None,
            fork_seq: 0,
            note_limit: 500,
            budget_shown: "hidden".into(),
            claims_told: false,
        }
    }
}

impl Knobs {
    /// Steps still to play after the receipt with sequence `seq`; `None` when the run has no budget.
    pub fn left_after(&self, seq: u64) -> Option<u64> {
        self.step_budget
            .map(|b| b.saturating_sub(seq.saturating_sub(self.fork_seq)))
    }

    pub(crate) fn of(r: crate::store::runs::RunRow) -> Knobs {
        Knobs {
            from_tick: r.parent_tick.unwrap_or(0),
            ends: r.ends,
            step_budget: r.step_budget,
            fork_seq: r.fork_seq,
            note_limit: r.note_limit,
            budget_shown: r.budget_shown,
            claims_told: r.claims_told,
        }
    }

    /// Ticks still to play when the run is at `tick`; `None` when the run has no tick budget.
    pub fn ticks_left(&self, tick: u64) -> Option<u64> {
        self.ends
            .tick_budget
            .map(|b| b.saturating_sub(tick.saturating_sub(self.from_tick)))
    }

    /// The line `every_step` adds to a result that left the run open at `tick`; nothing for any other setting.
    pub fn left_line(&self, seq: u64, tick: u64) -> Option<PlayerText> {
        if self.budget_shown != "every_step" {
            return None;
        }
        let steps = self
            .left_after(seq)
            .map(|n| fill(STEPS_LEFT, &[("left", &n.to_string())]));
        let ticks = self
            .ticks_left(tick)
            .map(|n| fill(TICKS_LEFT, &[("left", &n.to_string())]));
        match (steps, ticks) {
            (Some(s), Some(t)) => Some(s.then_space(&t)),
            (s, t) => s.or(t),
        }
    }

    /// The run's goal and how it is lost, in one line: what every player of the run reads. `None` for a run without either.
    pub fn goal_line(&self) -> Option<PlayerText> {
        let lose = self
            .ends
            .lose
            .as_ref()
            .map(|e| fill(LOSE_RULE, &[("event", e)]));
        let Some(event) = &self.ends.goal else {
            return lose.map(|l| PlayerText(l.0.trim_start().to_owned()));
        };
        let words = self
            .ends
            .goal_text
            .clone()
            .unwrap_or_else(|| fill(GOAL_EVENT, &[("event", event)]).into_string());
        let mut t = fill(GOAL, &[("goal", words.trim())]);
        if !t.0.ends_with(['.', '!', '?']) {
            t.0.push('.');
        }
        t.0.push_str(GOAL_RULE.as_str());
        t.0.push_str(lose.as_ref().map_or("", |l| l.as_str()));
        Some(t)
    }

    /// What the run's settings add to the server instructions (MCP) and the system prompt (`play`): the goal, always, and under `start` the budgets.
    /// Empty for a run with neither. `playing`: false for the reflect role, which comes after the run and has no goal to reach.
    pub fn instructions(&self, playing: bool) -> String {
        let mut s = self
            .goal_line()
            .filter(|_| playing)
            .map(|g| format!(" {g}"))
            .unwrap_or_default();
        if self.budget_shown == "start" {
            for (t, b) in [
                (INSTRUCTIONS_BUDGET, self.step_budget),
                (INSTRUCTIONS_TICKS, self.ends.tick_budget),
            ] {
                if let Some(b) = b {
                    s.push_str(fill(t, &[("budget", &b.to_string())]).as_str());
                }
            }
        }
        s
    }

    /// The end reason the player-facing envelope carries (`_meta`, which a client may show the model). Under `hidden` none:
    /// the player must not learn that a budget closed the run (the closing result says `closed`). The turn cap is never shown.
    /// The harness reads the reason from the store, not from here. The goal and the loss are the player's own doing: always told.
    pub fn envelope_end_reason(&self, r: Option<crate::store::runs::EndReason>) -> Value {
        match r {
            Some(r) if ending_line(r).is_some() => json!(r.as_str()),
            Some(r)
                if self.budget_shown != "hidden" && r != crate::store::runs::EndReason::TurnCap =>
            {
                json!(r.as_str())
            }
            _ => Value::Null,
        }
    }

    /// The setting values, as `surface.json` records them.
    pub fn json(&self) -> Value {
        json!({"budget_shown": self.budget_shown, "claims_told": self.claims_told, "note_limit": self.note_limit, "step_budget": self.step_budget})
    }
}

/// The line before the word `closed` when the game ended the run; a limit has none (whether the player knows of it is the run's `budget_shown`).
pub fn ending_line(r: crate::store::runs::EndReason) -> Option<PlayerText> {
    match r {
        crate::store::runs::EndReason::GoalReached => Some(END_GOAL.text()),
        crate::store::runs::EndReason::Lost => Some(END_LOST.text()),
        _ => None,
    }
}

/// `{constant name: text}` for `surface.json`.
pub fn table() -> Value {
    Value::Object(
        ALL.iter()
            .map(|(k, v)| ((*k).to_owned(), json!(v)))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_lists_every_text_once() {
        let names: std::collections::BTreeSet<_> = ALL.iter().map(|(k, _)| *k).collect();
        assert_eq!(names.len(), ALL.len(), "a constant is listed twice");
        assert!(ALL.iter().all(|(_, t)| !t.trim().is_empty()));
        assert_eq!(table().as_object().unwrap().len(), ALL.len());
    }

    /// One goal line for every player: the experiment's words when it gives them, else the event; then the rules that go with it.
    #[test]
    fn the_goal_line_names_the_goal_and_how_the_run_ends() {
        use crate::store::runs::Ends;
        let line = |goal: Option<&str>, text: Option<&str>, lose: Option<&str>| {
            Knobs {
                ends: Ends {
                    goal: goal.map(Into::into),
                    goal_text: text.map(Into::into),
                    lose: lose.map(Into::into),
                    tick_budget: None,
                },
                ..Knobs::default()
            }
            .goal_line()
            .map(PlayerText::into_string)
        };
        const RULE: &str = "The game itself decides when it is reached, and the run ends there. Keep playing until the run ends.";
        assert_eq!(line(None, None, None), None);
        assert_eq!(
            line(Some("coin"), None, None).unwrap(),
            format!("Goal: make the game report `coin`. {RULE}")
        );
        assert_eq!(
            line(Some("coin"), Some("Pick up a coin"), Some("fall")).unwrap(),
            format!("Goal: Pick up a coin. {RULE} The run is lost if the game reports `fall`.")
        );
        assert_eq!(
            line(None, None, Some("fall")).unwrap(),
            "The run is lost if the game reports `fall`."
        );
    }

    #[test]
    fn ticks_left_count_from_the_forks_cut() {
        let mut k = Knobs {
            step_budget: Some(10),
            from_tick: 100,
            budget_shown: "every_step".into(),
            ..Knobs::default()
        };
        k.ends.tick_budget = Some(60);
        assert_eq!(
            k.left_line(3, 130).as_deref(),
            Some("Steps left: 7. Ticks left: 30.")
        );
        k.step_budget = None;
        assert_eq!(k.left_line(3, 160).as_deref(), Some("Ticks left: 0."));
        k.budget_shown = "start".into();
        assert_eq!(
            k.instructions(true),
            " You have 60 ticks of game time; the run ends after the last one."
        );
    }

    #[test]
    fn budget_lines_follow_the_setting() {
        let mut k = Knobs {
            step_budget: Some(10),
            fork_seq: 2,
            ..Knobs::default()
        };
        assert_eq!(
            (k.left_line(5, 0), k.instructions(true).as_str()),
            (None, ""),
            "hidden shows nothing"
        );
        k.budget_shown = "every_step".into();
        assert_eq!(k.left_line(5, 0).as_deref(), Some("Steps left: 7."));
        assert_eq!(k.left_line(12, 0).as_deref(), Some("Steps left: 0."));
        assert_eq!(k.instructions(true), "");
        k.budget_shown = "start".into();
        assert_eq!(
            (k.left_line(5, 0), k.instructions(true).as_str()),
            (None, " You have 10 steps; the run ends after the last one.")
        );
        k.step_budget = None;
        assert_eq!(
            (k.left_line(5, 0), k.instructions(true).as_str()),
            (None, ""),
            "no budget, nothing to show"
        );
    }

    /// The player-facing envelope carries an end reason only when the run shows its budget, and never the turn cap.
    #[test]
    fn the_envelope_end_reason_follows_budget_shown() {
        use crate::store::runs::EndReason::*;
        for (mode, shown) in [("hidden", false), ("start", true), ("every_step", true)] {
            let k = Knobs {
                budget_shown: mode.into(),
                ..Knobs::default()
            };
            assert_eq!(k.envelope_end_reason(None), Value::Null, "{mode}");
            for r in [StepBudget, Quit, ClosedByHarness, AdapterFailed] {
                assert_eq!(
                    k.envelope_end_reason(Some(r)),
                    if shown {
                        json!(r.as_str())
                    } else {
                        Value::Null
                    },
                    "{mode} {r:?}"
                );
            }
            assert_eq!(
                k.envelope_end_reason(Some(TurnCap)),
                Value::Null,
                "{mode}: the turn cap is never shown"
            );
        }
    }

    /// A text with no slot is not changed by `fill`, and a slot is replaced everywhere it appears; `Tpl` and `PlayerText` print as their text.
    #[test]
    fn fill_replaces_slots_and_types_print_as_text() {
        assert_eq!(
            fill(STEPS_LEFT, &[("left", "3")]).as_str(),
            "Steps left: 3."
        );
        assert_eq!(CLOSED_WORD.text().to_string(), "closed");
        assert_eq!(format!("{CLOSED_WORD}"), "closed");
    }

    /// The operator's sentence names the path; the player's entry has no path slot at all (a path with spaces, a relative path and `key=/x` cannot leak: nothing is scrubbed).
    #[test]
    fn the_command_context_is_the_tables_words() {
        assert_eq!(
            fill(
                CMD_FAILED_CTX,
                &[
                    ("n", "2"),
                    ("of", "3"),
                    ("seg", "hold right 4"),
                    ("tick", "17")
                ]
            )
            .as_str(),
            "command 2 of 3 (`hold right 4`) failed; reached tick 17"
        );
    }

    #[test]
    fn a_players_path_sentence_has_no_path_slot() {
        for (p, o) in [
            (OPENING, OPENING_OP),
            (OUTSIDE, OUTSIDE_OP),
            (CTX_NOTEBOOK, CTX_NOTEBOOK_OP),
            (NOTEBOOK_HEADER_BAD, NOTEBOOK_HEADER_BAD_OP),
        ] {
            assert!(
                !p.as_str().contains("{path}")
                    && !p.as_str().contains("{allowed}")
                    && o.as_str().contains("{path}"),
                "{p}"
            );
        }
        let hard = std::path::Path::new("some dir/with spaces/../k=/x file.jsonl");
        let op = with_path(
            OUTSIDE,
            OUTSIDE_OP,
            &[("what", "--notebook"), ("allowed", "/runs and /ws")],
            hard,
        );
        if crate::settings::role().is_none() {
            assert!(
                op.contains("some dir/with spaces/../k=/x file.jsonl")
                    && op.contains("resolves outside /runs and /ws"),
                "{op}"
            );
        }
        assert_eq!(
            fill(OUTSIDE, &[("what", "--notebook")]).as_str(),
            "--notebook: that path is not allowed (it resolves outside the folders a run may use)"
        );
        assert_eq!(
            opening(std::path::Path::new("x")),
            if crate::settings::role().is_some() {
                "opening a file"
            } else {
                "opening x"
            }
        );
    }

    /// The text of a call `src` makes of `door` (`PlayerText::<door>`), one per site, whitespace-normalized: the whole argument list up to its matching `)`, whatever the line breaks;
    /// `<fn>` when the door is passed as a function value (no `(` follows).
    fn door_args(src: &str, door: &str) -> Vec<String> {
        let needle = format!("PlayerText::{door}");
        let mut out = vec![];
        let mut at = 0;
        while let Some(i) = src[at..].find(&needle) {
            let end = at + i + needle.len();
            at = end;
            if !src[end..].starts_with('(') {
                if src[end..].starts_with(|c: char| c.is_alphanumeric() || c == '_') {
                    continue; // a longer name (`from_error` inside `from_error_text`)
                }
                out.push("<fn>".to_owned());
                continue;
            }
            let (mut depth, mut j) = (0usize, end);
            for (k, c) in src[end..].char_indices() {
                match c {
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        if depth == 0 {
                            j = end + k;
                            break;
                        }
                    }
                    _ => {}
                }
            }
            let normalized = src[end + 1..j]
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .replace("( ", "(")
                .replace(", )", ")")
                .replace(" )", ")");
            out.push(normalized.trim_end_matches(',').to_owned());
        }
        out
    }

    /// The doors take what they take (data, a child's output, a daemon reply, an error chain), so the lock is on the call sites: every call of every door in the non-test code is listed here
    /// with its exact argument, per file. A new call site, a prebuilt string passed through (`game(&s)`), a `format!` or a literal fails this test until the site is reviewed and listed; the
    /// doc comment of the door names the sites in words. (Whitespace-normalized, so a call split across lines is seen too.)
    #[test]
    fn every_door_has_its_known_call_sites() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let known: &[(&str, &str, &[&str])] = &[
            (
                "game",
                "connector.rs",
                &["v[\"text\"].as_str().unwrap_or_default()", "&r.text"],
            ),
            (
                "cli_output",
                "player.rs",
                &[
                    "out.text[out.text.find(ERROR_MARK).unwrap_or(0)..].trim_end()",
                    "&String::from_utf8_lossy(&o.stdout)",
                    "e[i..].trim_end()",
                ],
            ),
            ("from_daemon", "connector.rs", &["<fn>"]),
            (
                "served_help",
                "connector.rs",
                &["&crate::command::help_for_tools(v[\"text\"].as_str().unwrap_or_default())"],
            ),
            ("from_error", "outcome.rs", &["e"]),
            ("from_error", "command.rs", &["&e", "&e"]),
            ("from_error_text", "outcome.rs", &["&f.msg"]),
        ];
        let mut files = vec![root.clone()];
        let mut found: std::collections::BTreeMap<(String, String), Vec<String>> =
            Default::default();
        while let Some(d) = files.pop() {
            for e in std::fs::read_dir(&d).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    files.push(p);
                } else if p.extension().is_some_and(|x| x == "rs") && !p.ends_with("player_text.rs")
                {
                    let src = std::fs::read_to_string(&p).unwrap();
                    let src = src.split("#[cfg(test)]\nmod tests").next().unwrap(); // not a bare `#[cfg(test)]`: connector.rs has one on a field, long before its tests
                    assert!(
                        !src.contains("PlayerText as")
                            && !src.contains("player_text::PlayerText::{"),
                        "{}: PlayerText is called by its name, so this test can see every door call",
                        p.display()
                    );
                    for door in [
                        "game",
                        "cli_output",
                        "from_daemon",
                        "served_help",
                        "from_error_text",
                        "from_error",
                    ] {
                        let args = door_args(src, door);
                        if !args.is_empty() {
                            found.insert(
                                (
                                    door.to_owned(),
                                    p.file_name().unwrap().to_string_lossy().into_owned(),
                                ),
                                args,
                            );
                        }
                    }
                }
            }
        }
        let want: std::collections::BTreeMap<(String, String), Vec<String>> = known
            .iter()
            .map(|(d, f, a)| {
                (
                    (d.to_string(), f.to_string()),
                    a.iter().map(|s| s.to_string()).collect(),
                )
            })
            .collect();
        assert_eq!(
            found, want,
            "a door of PlayerText has a call site that is not listed (or a listed one is gone): review it, then list it here and in the door's doc comment"
        );
        for args in found.values() {
            for a in args {
                assert!(
                    !a.starts_with("format!")
                        && !a.starts_with("&format!")
                        && !a.starts_with('"')
                        && !a.starts_with("&\""),
                    "harness text belongs in the table: {a}"
                );
            }
        }
    }

    /// Player text is defined in this file and nowhere else: no `const NAME: &str` in the files that build player-visible
    /// messages, and no `error[` literal outside this file. (Tool descriptions and the prompts are served text: the surface
    /// records them as served.)
    #[test]
    fn no_player_text_is_defined_elsewhere() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        for f in [
            "connector.rs",
            "outcome.rs",
            "player.rs",
            "mcp.rs",
            "play.rs",
            "notebook.rs",
        ] {
            let src = std::fs::read_to_string(root.join(f)).unwrap();
            let src = src.split("#[cfg(test)]").next().unwrap();
            for (i, l) in src.lines().enumerate() {
                let t = l.trim_start();
                let is_text_const = (t.starts_with("const ") || t.starts_with("pub const "))
                    && t.contains(": &str =");
                let allowed = t.contains("_DESC:")
                    || t.contains("INSTRUCTIONS:")
                    || t.contains("TEMPLATE_ID:")
                    || t.contains("TRACE:")
                    || t.contains("ERROR_MARK:")
                    || t.contains(" FILE:");
                assert!(
                    !is_text_const || allowed,
                    "{f}:{}: player text belongs in player_text.rs: {l}",
                    i + 1
                );
                assert!(
                    (!t.contains("\"error[") || t.contains("ERROR_MARK:"))
                        && !t.contains("format!(\"error["),
                    "{f}:{}: build errors with player_text::three_lines: {l}",
                    i + 1
                );
            }
        }
    }
}
