//! The player tools (`step`, `look`, `help`, and with a notebook `save_note`, `replace_note`, `list_notes`) bound to one run: the one implementation behind
//! `gruesight mcp` (and the built-in tool loop). `step`, `look` and `help` go through the run's daemon (`connector.rs`);
//! The note tools spawn this binary. The run, game and notebook are pinned here and never taken from the caller.

use crate::connector::{Connector, Req};
use crate::player_text::{self as text, Knobs, PlayerText, Tpl};
use crate::store::commit::normalise_action;
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

/// Where a binary's three-line error starts in its stderr (the format is `player_text::ERROR_LINE`).
const ERROR_MARK: &str = "error[";

static ENV_SEQ: AtomicU64 = AtomicU64::new(0);

/// The binding flags (the relay sets them through the environment). Each also reads GRUESIGHT_<NAME> (flags win), so a static
/// MCP profile can take everything from its environment; env values are never shown in `--help`.
#[derive(clap::Args)]
pub struct BindArgs {
    /// Who is playing; passed to the binary as GRUESIGHT_ROLE. `reflect` has only the note tools and needs --notebook.
    #[arg(long, env = "GRUESIGHT_ROLE", hide_env_values = true, default_value = "player", value_parser = ["player", "reflect"])]
    pub role: String,
    /// `free`: the writing note tools are offered (with --notebook); `off`: notes can only be read.
    #[arg(long, env = "GRUESIGHT_MEMORY_WRITE", hide_env_values = true, default_value = "free", value_parser = ["off", "free"])]
    pub memory_write: String,
    /// The run directory every tool call acts on.
    #[arg(long, env = "GRUESIGHT_RUN", hide_env_values = true)]
    pub run: PathBuf,
    /// Game directory (default: nearest ancestor of the run with gruesight.toml).
    #[arg(long, env = "GRUESIGHT_GAME", hide_env_values = true)]
    pub game: Option<PathBuf>,
    /// Notebook file: enables the note tools (needs --game).
    #[arg(
        long,
        env = "GRUESIGHT_NOTEBOOK",
        hide_env_values = true,
        requires = "game"
    )]
    pub notebook: Option<PathBuf>,
    /// Which notes a call shows (--notes=<mode>) when a notebook is set.
    #[arg(long, env = "GRUESIGHT_NOTES_MODE", hide_env_values = true, default_value = "both", value_parser = ["both", "planner"])]
    pub notes_mode: String,
    /// EXPERIENCE lines use only this fork's own flights.
    #[arg(long, env = "GRUESIGHT_EXPERIENCE_SINCE_FORK", hide_env_values = true, value_parser = clap::builder::BoolishValueParser::new())]
    pub experience_since_fork: bool,
    /// Strict output for every step and look.
    #[arg(long, env = "GRUESIGHT_STRICT", hide_env_values = true, value_parser = clap::builder::BoolishValueParser::new())]
    pub strict: bool,
    /// Fact channels for every step and look (see `new --facts`).
    #[arg(long, env = "GRUESIGHT_FACTS", hide_env_values = true)]
    pub facts: Option<String>,
    /// The source id the harness stamps on this session's notes (a note method's id). Read ONCE here, at start-up, as part of what the harness pinned.
    #[arg(
        long,
        env = "GRUESIGHT_NOTE_SOURCE",
        hide_env_values = true,
        hide = true
    )]
    pub note_source: Option<String>,
}

impl BindArgs {
    /// The binding flags that shape what a player is shown or offered, for the session record. A run with the
    /// new header fields fixes most of these itself; an older run takes them from here alone.
    pub fn record_json(&self) -> Value {
        json!({
            "role": self.role, "memory_write": self.memory_write, "notes_mode": self.notes_mode,
            "experience_since_fork": self.experience_since_fork, "strict": self.strict, "facts": self.facts,
        })
    }
}

pub struct Pinned {
    bin: PathBuf,
    run: PathBuf,
    game: Option<PathBuf>,
    notebook: Option<PathBuf>,
    role: String,
    memory_write: String,
    /// The run's header settings when it has the new fields: they fix notes, notebook, window and write mode,
    /// so no per-call flag is passed and the flags above are only checked against them at launch.
    fresh: Option<crate::settings::RunSettings>,
    /// The run row's settings a player can feel: how the budget is shown, whether claims are said to be checked, the note limit.
    knobs: Knobs,
    /// `step`, `look` and `help`; `None` for the reflect role, which has none of them.
    conn: Option<Connector>,
    /// Private directory for the binary's envelope files; removed when the session ends.
    env_dir: tempfile::TempDir,
    transport: &'static str,
    /// The pinned note source (`BindArgs::note_source`), handed to the note path with every note written: the CLI under a player role never reads it from the environment.
    note_source: Option<String>,
    note_lock: Mutex<()>,
    /// The player session (`record::open`), 0 until set; the reflect role has one and no connector.
    session: AtomicU64,
}

pub struct ToolDef {
    pub name: &'static str,
    pub description: String,
    pub schema: Value,
}

/// The tool list as a player is given it, in one canonical spelling.
pub fn tools_text(tools: &[ToolDef]) -> String {
    let mut v: Vec<&ToolDef> = tools.iter().collect();
    v.sort_by_key(|t| t.name);
    v.iter()
        .map(|t| json!({"name": t.name, "description": t.description, "inputSchema": t.schema}))
        .collect::<Value>()
        .to_string()
}

pub struct ToolOut {
    /// Model-visible text: the CLI's stdout on success, a three-line error otherwise. Built only from `player_text`.
    pub text: PlayerText,
    pub is_error: bool,
    /// Machine-only: `{tool, ok, ran, of, tick_before, tick_after, closed, error}`.
    pub envelope: Value,
}

/// Arguments of `step`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StepArgs {
    action: String,
}

/// Arguments of `look` and `help`: none.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NoArgs {}

/// Arguments of `save_note`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewNoteArgs {
    text: String,
}

/// Arguments of `replace_note`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReplaceNoteArgs {
    id: String,
    text: String,
}

/// A note to write: what the two writing tools are turned into.
struct NoteArgs {
    text: String,
    replaces: Option<String>,
}

// Pinned per experiment by surface.json. Buttons use `<button>` here; real names are in `help`.
const STEP_DESC: &str = "Send one action to the game and get what you see next. The game is frozen between steps. `action` is one input, or several separated by ';' (up to 2000 characters), for example `hold <button> 10` or `hold <button> 10; hold <button> <button> 5`. All inputs are checked before any runs, and you see the game after the last one. Call `help` once for the inputs and this game's buttons. Returns plain text: the tick, the events, and what you see now. Send one step at a time and wait for its result. If a call fails, its text says whether anything ran.";
const LOOK_DESC: &str =
    "See the game as it is now. Changes nothing, so it is always safe to repeat.";
const HELP_DESC: &str = "List the inputs and this game's buttons. Changes nothing.";
// Retry rule in the server's own words (the connector enforces it: a resent step is looked up, never applied twice).
// `budget_shown = start` adds a sentence (`player_text::INSTRUCTIONS_BUDGET`), so the instructions differ per arm.
const INSTRUCTIONS: &str = "You play one game run with `step`. The run is fixed for this session. If a result does not arrive, send the same step again: it will not run twice.";
// The note tools each do one thing and take only required arguments: a client or provider that makes every argument required
// (strict mode) then has nothing to invent.
const NOTE_DESC: &str = "Keep one fact for later runs of this game: what you learned, where, and what to do, in {limit} characters or fewer. Notes are hypotheses; later players see them below the observation, and they never override it.";
const REPLACE_NOTE_DESC: &str = "Replace an earlier note with a corrected one, in {limit} characters or fewer. `id` is the 8-character id shown with that note.";
const NOTES_DESC: &str =
    "List the notes you may read for this game, newest first, each with its id.";

fn step_schema() -> Value {
    json!({"type": "object", "properties": {"action": {"type": "string", "description": text::STEP_ACTION_PROP.as_str()}}, "required": ["action"], "additionalProperties": false})
}

fn no_args_schema() -> Value {
    json!({"type": "object", "properties": {}, "additionalProperties": false})
}

/// The schema of a tool whose arguments are all required strings.
fn strings_schema(names: &[&str]) -> Value {
    let props: serde_json::Map<String, Value> = names
        .iter()
        .map(|n| {
            (
                n.to_string(),
                if *n == "id" {
                    json!({"type": "string", "pattern": "^[0-9a-f]{8}$"})
                } else {
                    json!({"type": "string"})
                },
            )
        })
        .collect();
    json!({"type": "object", "properties": props, "required": names, "additionalProperties": false})
}

/// Refuse a stale `PLAYTRACE_ROLE` when `GRUESIGHT_ROLE` is unset so a pre-rename launcher
/// (e.g. `PLAYTRACE_ROLE=reflect`) never silently falls back to the default `player` role.
pub fn reject_stale_role_env() -> Result<()> {
    if std::env::var_os("GRUESIGHT_ROLE").is_none_or(|v| v.is_empty())
        && std::env::var_os("PLAYTRACE_ROLE").is_some_and(|v| !v.is_empty())
    {
        bail!("PLAYTRACE_ROLE is set, but gruesight uses GRUESIGHT_ROLE; update the launcher");
    }
    Ok(())
}

impl Pinned {
    pub fn new(bin: PathBuf, a: BindArgs) -> Result<Pinned> {
        let run = a
            .run
            .canonicalize()
            .with_context(|| format!("run {}", a.run.display()))?;
        if !run.join(crate::run::TRACE).is_file() {
            bail!(
                "{}: not a run directory (no {})",
                run.display(),
                crate::run::TRACE
            );
        }
        let mut game = a
            .game
            .as_ref()
            .map(|g| {
                g.canonicalize()
                    .with_context(|| format!("game {}", g.display()))
            })
            .transpose()?;
        let mut notebook = a
            .notebook
            .as_ref()
            .map(|n| {
                let parent = n
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or(std::path::Path::new("."));
                let name = n
                    .file_name()
                    .with_context(|| format!("notebook {}: no file name", n.display()))?;
                Ok::<_, anyhow::Error>(
                    parent
                        .canonicalize()
                        .with_context(|| format!("notebook dir {}", parent.display()))?
                        .join(name),
                )
            })
            .transpose()?;
        // A run with the new header fields is read through `RunSettings::of`: the run fixes notes, notebook and
        // write mode, and the launch flags may only agree with it (the same refusal `act` gives).
        let fresh = crate::settings::header_of(&run)
            .map(|h| crate::settings::RunSettings::of(&h))
            .filter(|s| s.fresh);
        if let Some(s) = &fresh {
            let g = crate::config::Game::for_run_live(&run, game.as_deref())?;
            let flags = crate::settings::CallFlags {
                strict: a.strict,
                facts: a.facts.as_deref(),
                notes: false,
                notebook: notebook.as_deref(),
                since_fork: a.experience_since_fork,
            };
            s.call(&g.runs_dir(), &flags)?;
            game = Some(g.dir.canonicalize().unwrap_or_else(|_| g.dir.clone()));
            notebook = s
                .notebook_path(&g.runs_dir())?
                .or_else(|| Some(crate::notebook::path_for(&g, None)));
        } else if a.role == "reflect" && notebook.is_none() {
            bail!("role reflect needs a notebook (--notebook or GRUESIGHT_NOTEBOOK)");
        }
        // What the player may read of a result: paths redacted and the run's lexicon applied (`lexicon::install_run`), under the
        // role. The role and transport are also pinned in this process's environment, as `gruesight act` once saw them.
        if let Some(h) = crate::settings::header_of(&run) {
            let g = crate::config::Game::for_run_live(&run, game.as_deref()).ok();
            crate::lexicon::install_run(g.as_ref().map(|g| g.dir.as_path()), &run, None, &h)?;
        }
        let knobs = crate::player_text::read_knobs(&run, game.as_deref())?;
        let conn = if a.role == "reflect" {
            None
        } else {
            // What `gruesight act` builds per call: a run with the new fields fixes strict, facts, notes and window in its header,
            // so only a v1 run takes them from the launch flags.
            let v1 = fresh.is_none();
            let flags = crate::settings::CallFlags {
                strict: v1 && a.strict,
                facts: a.facts.as_deref().filter(|_| v1),
                notes: v1 && notebook.is_some(),
                notebook: notebook.as_deref().filter(|_| v1),
                since_fork: v1 && a.experience_since_fork,
            };
            let plan = crate::settings::plan_call(&run, game.as_deref(), &flags)?;
            let notes = if plan.notes {
                let g = crate::config::Game::for_run_live(&run, game.as_deref())?;
                let c = crate::daemon::NotesCfg {
                    path: crate::notebook::path_for(&g, plan.notebook.as_deref()),
                    runs_dir: g.runs_dir(),
                    tags: knobs.claims_told,
                };
                crate::lexicon::add_path(&c.path, "<notebook>");
                Some(c)
            } else {
                None
            };
            let view = crate::daemon::ViewOpts {
                session: None,
                strict: flags.strict,
                facts: flags.facts.map(str::to_owned),
                notes,
                exp_since_fork: plan.since_fork,
                invocation: Some(crate::run::Invocation::from_env()),
            };
            Some(Connector::new(
                bin.clone(),
                run.clone(),
                game.clone(),
                a.role.clone(),
                "mcp",
                view,
                knobs.clone(),
            )?)
        };
        Ok(Pinned {
            bin,
            env_dir: tempfile::Builder::new()
                .prefix("pt-envelope-")
                .tempdir()
                .context("creating the envelope directory")?,
            run,
            game,
            notebook,
            role: a.role,
            memory_write: a.memory_write,
            transport: "mcp",
            note_source: a
                .note_source
                .filter(|s| !s.is_empty())
                .map(|s| crate::notebook::valid_source(&s).map(str::to_owned))
                .transpose()?,
            fresh,
            knobs,
            conn,
            note_lock: Mutex::new(()),
            session: AtomicU64::new(0),
        })
        .and_then(|p| {
            if p.reflect() && !p.can_write() {
                bail!("role reflect needs memory.write on: this run does not allow notes");
            }
            Ok(p)
        })
    }

    /// The GRUESIGHT_TRANSPORT the binary sees (`mcp` by default; `api` for `gruesight play`).
    pub fn with_transport(mut self, t: &'static str) -> Self {
        self.transport = t;
        if let Some(c) = self.conn.as_mut() {
            c.set_transport(t);
        }
        self
    }

    fn can_write(&self) -> bool {
        use crate::protocol::MemWrite;
        match &self.fresh {
            // the run's write mode; a reflect mode is the reflect role's (the core refuses a note on an open run)
            Some(s) => match s.write {
                MemWrite::Off => false,
                MemWrite::Free => true,
                MemWrite::ReflectSelf | MemWrite::ReflectWriter => self.reflect(),
            },
            None => self.notebook.is_some() && (self.reflect() || self.memory_write == "free"),
        }
    }

    /// The `list_notes` tool: the run reads notes, or its role writes them.
    fn can_read(&self) -> bool {
        match &self.fresh {
            Some(s) => s.read || self.can_write(),
            None => self.notebook.is_some(),
        }
    }

    /// The reflect role has only the note tools.
    fn reflect(&self) -> bool {
        self.role == "reflect"
    }

    /// The server instructions: the retry rule, the run's goal, and the budget when the run says it at the start.
    pub fn instructions(&self) -> String {
        format!("{INSTRUCTIONS}{}", self.knobs.instructions(!self.reflect()))
    }

    pub fn knobs(&self) -> &Knobs {
        &self.knobs
    }

    pub fn tools(&self) -> Vec<ToolDef> {
        let mut v = vec![];
        if !self.reflect() {
            v.push(ToolDef {
                name: "step",
                description: STEP_DESC.into(),
                schema: step_schema(),
            });
            v.push(ToolDef {
                name: "look",
                description: LOOK_DESC.into(),
                schema: no_args_schema(),
            });
            v.push(ToolDef {
                name: "help",
                description: HELP_DESC.into(),
                schema: no_args_schema(),
            });
        }
        let limit = |d: &str| d.replace("{limit}", &self.knobs.note_limit.to_string());
        if self.can_write() {
            v.push(ToolDef {
                name: "save_note",
                description: limit(NOTE_DESC),
                schema: strings_schema(&["text"]),
            });
            v.push(ToolDef {
                name: "replace_note",
                description: limit(REPLACE_NOTE_DESC),
                schema: strings_schema(&["id", "text"]),
            });
        }
        if self.can_read() {
            v.push(ToolDef {
                name: "list_notes",
                description: NOTES_DESC.into(),
                schema: no_args_schema(),
            });
        }
        v
    }

    /// The player session this binding's calls belong to.
    pub fn set_session(&self, n: Option<u64>) {
        if let Some(n) = n {
            self.session.store(n, Ordering::Relaxed);
            if let Some(c) = &self.conn {
                c.set_session(n);
            }
        }
    }

    pub fn session(&self) -> Option<u64> {
        Some(self.session.load(Ordering::Relaxed)).filter(|n| *n > 0)
    }

    /// The game directory the binding resolved, when it was given one or the run fixes one.
    pub fn game(&self) -> Option<&std::path::Path> {
        self.game.as_deref()
    }

    /// A call this binding refused before it reached the run.
    pub fn record_refused(&self, text: &str, reason: &str) {
        crate::record::refused(
            &self.run,
            self.game.as_deref(),
            self.session(),
            text,
            reason,
        );
    }

    /// The run's tick: the sum of `frames` over inputs.jsonl.
    pub fn tick(&self) -> Result<u64> {
        let inputs: Vec<crate::protocol::InputRecord> =
            crate::run::read_jsonl(&self.run.join(crate::run::INPUTS))?;
        Ok(inputs.iter().map(|i| u64::from(i.frames)).sum())
    }

    pub fn call(&self, name: &str, args: &Value) -> ToolOut {
        self.call_with(name, args, &Req::local())
    }

    /// A cancellation notification named request `id` (MCP `notifications/cancelled`): the pending result may be unseen.
    pub fn on_cancelled(&self, id: &str) {
        if let Some(c) = &self.conn {
            c.on_cancelled(id);
        }
    }

    /// `call` for a request the client can cancel: `req` says which request this is and whether it was cancelled.
    pub fn call_with(&self, name: &str, args: &Value, req: &Req) -> ToolOut {
        let args = if args.is_null() {
            json!({})
        } else {
            args.clone()
        };
        match name {
            "step" if self.conn.is_some() => {
                match parse::<StepArgs>(&args, "step", &["action"], &["action"], text::STEP_HINT) {
                    Ok(a) => {
                        // the connector refuses these itself, so the run never hears of them
                        let empty = normalise_action(&a.action).is_empty();
                        if empty {
                            self.record_refused(&a.action, "empty action");
                        } else if a.action.chars().count() > 2000 {
                            self.record_refused(&a.action, "action too long");
                        }
                        self.conn().step(&a.action, req)
                    }
                    Err((m, f)) => {
                        self.record_refused(&args.to_string(), m.as_str());
                        self.fail("step", "usage", &m, f)
                    }
                }
            }
            "look" | "help" if self.conn.is_some() => {
                match parse::<NoArgs>(&args, name, &[], &[], text::NO_ARGS_HINT) {
                    Ok(NoArgs {}) if name == "look" => self.conn().look(req),
                    Ok(NoArgs {}) => self.conn().help(req),
                    Err((m, f)) => {
                        self.record_refused(&format!("{name} {args}"), m.as_str());
                        self.fail(if name == "look" { "look" } else { "help" }, "usage", &m, f)
                    }
                }
            }
            "save_note" if self.can_write() => {
                self.kept(name, &args, self.note_tool("save_note", &args))
            }
            "replace_note" if self.can_write() => {
                self.kept(name, &args, self.note_tool("replace_note", &args))
            }
            "list_notes" if self.can_read() => {
                let _g = self.note_lock.lock().unwrap_or_else(|e| e.into_inner());
                self.kept(name, &args, self.notes(&args))
            }
            _ => {
                let names: Vec<_> = self.tools().iter().map(|t| t.name).collect();
                self.record_refused(&format!("{name} {args}"), "unknown tool");
                self.fail(
                    name,
                    "usage",
                    &text::unknown_tool(name, &names),
                    text::UNKNOWN_TOOL_FIX,
                )
            }
        }
    }

    /// A note tool's result, recorded when it refused the call.
    fn kept(&self, tool: &str, args: &Value, out: ToolOut) -> ToolOut {
        if out.is_error {
            self.record_refused(&format!("{tool} {args}"), out.text.as_str());
        }
        out
    }

    /// A three-line error: `error[code]: msg`, what ran, `fix: ...`.
    fn fail(&self, tool: &str, code: &str, msg: &PlayerText, fix: Tpl) -> ToolOut {
        let t = self.tick();
        let ts = t.as_ref().map_or("?".into(), |t| t.to_string());
        ToolOut {
            text: text::three_lines(
                code,
                msg,
                &text::fill(text::NOTHING_RAN, &[("tick", &ts)]),
                fix,
            ),
            is_error: true,
            envelope: envelope(
                tool,
                false,
                0,
                0,
                t.as_ref().ok().copied(),
                t.ok(),
                false,
                Some(code),
            ),
        }
    }

    fn conn(&self) -> &Connector {
        self.conn.as_ref().expect("checked in call_with")
    }

    /// The two tools that write notes: check the arguments, then write through the shell command of the same name.
    fn note_tool(&self, tool: &'static str, args: &Value) -> ToolOut {
        let (hint, a) = match tool {
            "replace_note" => (
                text::REPLACE_NOTE_HINT,
                parse::<ReplaceNoteArgs>(
                    args,
                    tool,
                    &["id", "text"],
                    &["id", "text"],
                    text::REPLACE_NOTE_HINT,
                )
                .map(|a| NoteArgs {
                    text: a.text,
                    replaces: Some(a.id),
                }),
            ),
            _ => (
                text::NOTE_HINT,
                parse::<NewNoteArgs>(args, tool, &["text"], &["text"], text::NOTE_HINT).map(|a| {
                    NoteArgs {
                        text: a.text,
                        replaces: None,
                    }
                }),
            ),
        };
        let _g = self.note_lock.lock().unwrap_or_else(|e| e.into_inner());
        match a {
            Ok(a) => self.write_note(tool, &a, hint),
            Err((m, f)) => self.fail(tool, "usage", &m, f),
        }
    }

    fn write_note(&self, tool: &'static str, a: &NoteArgs, hint: Tpl) -> ToolOut {
        if let Some(r) = &a.replaces
            && !(r.len() == 8
                && r.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
        {
            return self.fail(
                tool,
                "usage",
                &text::fill(text::NOTE_BAD_ID, &[("tool", tool)]),
                hint,
            );
        }
        let mut c = Command::new(&self.bin);
        c.arg(if a.replaces.is_some() {
            "replace-note"
        } else {
            "save-note"
        })
        .arg("--run")
        .arg(&self.run);
        if let Some(g) = &self.game {
            c.arg("--game").arg(g);
        }
        if self.fresh.is_none() {
            c.arg("--notebook")
                .arg(self.notebook.as_ref().expect("checked in call"));
        }
        if let Some(s) = &self.note_source {
            c.arg("--mcp-source").arg(s);
        }
        let env_path = self.env_path();
        c.arg("--envelope").arg(&env_path);
        c.arg("--").args(&a.replaces).arg(&a.text);
        let out = self.simple(tool, c);
        let env = match self.take_env(&env_path) {
            Ok(e) => e,
            Err(m) => return self.fail(tool, "failed", &m, text::TELL_OPERATOR_FIX),
        };
        match env {
            // the binary's own error (code in the envelope, three lines under the role): pass both through
            Some(e) if out.is_error && out.text.contains(ERROR_MARK) => ToolOut {
                text: PlayerText::cli_output(
                    out.text[out.text.find(ERROR_MARK).unwrap_or(0)..].trim_end(),
                ),
                is_error: true,
                envelope: e,
            },
            _ => out,
        }
    }

    fn notes(&self, args: &Value) -> ToolOut {
        if let Err((m, f)) = parse::<NoArgs>(args, "list_notes", &[], &[], text::NOTES_HINT) {
            return self.fail("list_notes", "usage", &m, f);
        }
        let mut c = Command::new(&self.bin);
        c.arg("list-notes")
            .arg("--game")
            .arg(self.game.as_ref().expect("notebook requires game"));
        if self.fresh.is_none() {
            c.arg("--notebook")
                .arg(self.notebook.as_ref().expect("checked in call"));
        }
        c.arg("--run").arg(&self.run);
        self.simple("list_notes", c)
    }

    /// stdout on success, a three-line error otherwise.
    fn simple(&self, tool: &str, c: Command) -> ToolOut {
        match self.spawn(c) {
            Ok(o) if o.status.success() => {
                let t = self.tick().ok();
                ToolOut {
                    text: PlayerText::cli_output(&String::from_utf8_lossy(&o.stdout)),
                    is_error: false,
                    envelope: envelope(tool, true, 0, 0, t, t, false, None),
                }
            }
            Ok(o) => {
                let e = String::from_utf8_lossy(&o.stderr);
                if let Some(i) = e.find(ERROR_MARK) {
                    return ToolOut {
                        text: PlayerText::cli_output(e[i..].trim_end()),
                        is_error: true,
                        envelope: envelope(tool, false, 0, 0, None, None, false, Some("failed")),
                    };
                }
                eprintln!("gruesight: the call failed: {}", e.trim()); // the operator's detail (it may name a path); the player reads the table's sentence only
                self.fail(
                    tool,
                    "failed",
                    &text::CALL_FAILED.text(),
                    text::CHECK_ARGS_FIX,
                )
            }
            Err(e) => {
                eprintln!("gruesight: {e}"); // the operator's detail (it names the binary); the player is told only that the tool could not start
                self.fail(
                    tool,
                    "spawn",
                    &text::SPAWN_FAILED.text(),
                    text::TELL_OPERATOR_FIX,
                )
            }
        }
    }

    /// A fresh envelope file name inside this session's private (0700, random) directory.
    fn env_path(&self) -> PathBuf {
        self.env_dir
            .path()
            .join(format!("{}.json", ENV_SEQ.fetch_add(1, Ordering::Relaxed)))
    }

    /// Read and delete an envelope file: `None` if the binary wrote none; any other failure to remove it is an error.
    fn take_env(&self, path: &std::path::Path) -> Result<Option<Value>, PlayerText> {
        let v = std::fs::read_to_string(path)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok());
        match std::fs::remove_file(path) {
            Ok(()) => Ok(v),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(v),
            Err(e) => {
                eprintln!("gruesight: could not remove the envelope file: {e}");
                Err(text::ENVELOPE_FAILED.text())
            }
        }
    }

    fn pin_env(&self, c: &mut Command) {
        c.env("GRUESIGHT_ROLE", &self.role)
            .env("GRUESIGHT_TRANSPORT", self.transport);
        // set or cleared explicitly: an inherited GRUESIGHT_MEMORY_WRITE must not decide for the session
        if self.fresh.is_some() || self.can_write() || self.memory_write == "free" {
            c.env_remove("GRUESIGHT_MEMORY_WRITE"); // a run with the new fields says it in its header
        } else {
            c.env("GRUESIGHT_MEMORY_WRITE", "off");
        }
    }

    fn spawn(&self, mut c: Command) -> Result<std::process::Output, String> {
        self.pin_env(&mut c);
        c.stdin(std::process::Stdio::null())
            .output()
            .map_err(|e| format!("could not run {}: {e}", self.bin.display()))
    }
}

/// The role and transport this process runs under, for everything it prints (`lexicon`, `outcome`) and for the daemon it
/// may start. Called ONCE, from `main`'s dispatch of `mcp` and `play`, before this process has started any thread, runtime or
/// HTTP client; nothing writes the process environment after that (`Pinned` only reads its own fields).
pub(crate) fn pin_process_env(role: &str, transport: &str) {
    // SAFETY: called once at start-up from the main thread, before any thread exists (see the call sites in `main.rs`).
    unsafe {
        std::env::set_var("GRUESIGHT_ROLE", role);
        std::env::set_var("GRUESIGHT_TRANSPORT", transport);
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn envelope(
    tool: &str,
    ok: bool,
    ran: u64,
    of: u64,
    before: Option<u64>,
    after: Option<u64>,
    closed: bool,
    code: Option<&str>,
) -> Value {
    json!({"tool": tool, "ok": ok, "ran": ran, "of": of, "tick_before": before, "tick_after": after, "closed": closed, "error": code.map(|c| json!({"code": c}))})
}

/// Deserialize `args` for `tool`. The Err is (message, fix), both from the table: serde's own wording changes with a dependency
/// version and is never shown to the player (the operator gets it on stderr). `fields` are the names the tool takes and
/// `required` the ones it must get; an unknown or missing name and a wrong type each have an entry, anything else a generic one.
fn parse<T: for<'de> Deserialize<'de>>(
    args: &Value,
    tool: &str,
    fields: &[&str],
    required: &[&str],
    hint: Tpl,
) -> Result<T, (PlayerText, Tpl)> {
    let say = |t: Tpl, slots: &[(&str, &str)]| {
        let mut all = vec![("tool", tool)];
        all.extend_from_slice(slots);
        (text::fill(t, &all), hint)
    };
    if let Some(obj) = args.as_object() {
        if let Some(f) = obj.keys().find(|k| !fields.contains(&k.as_str())) {
            return Err(say(text::BAD_ARGS_UNKNOWN_FIELD, &[("field", f)]));
        }
        if let Some(f) = required.iter().find(|f| !obj.contains_key(**f)) {
            return Err(say(text::BAD_ARGS_MISSING_FIELD, &[("field", f)]));
        }
    }
    serde_path_to_error::deserialize(args).map_err(|e| {
        eprintln!("gruesight: bad arguments for {tool}: {e}");
        let path = e.path().to_string();
        if path == "." {
            say(text::BAD_ARGS_GENERIC, &[])
        } else {
            say(text::BAD_ARGS_WRONG_TYPE, &[("path", &path)])
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pinned(notebook: bool) -> Pinned {
        Pinned {
            bin: "/nonexistent/gruesight".into(),
            run: "/nonexistent/run".into(),
            game: notebook.then(|| "/nonexistent/game".into()),
            notebook: notebook.then(|| "/nonexistent/nb.jsonl".into()),
            role: "player".into(),
            memory_write: "free".into(),
            conn: Some(Connector::dummy()),
            env_dir: tempfile::tempdir().unwrap(),
            transport: "mcp",
            note_source: None,
            fresh: None,
            knobs: Knobs::default(),
            note_lock: Mutex::new(()),
            session: AtomicU64::new(0),
        }
    }

    fn bad(p: &Pinned, tool: &str, args: Value, want: &str) {
        let o = p.call(tool, &args);
        assert!(
            o.is_error && o.text.contains(want),
            "{tool} {args}: {}",
            o.text
        );
        assert!(o.text.starts_with("error["), "{}", o.text);
        assert_eq!(o.text.lines().count(), 3, "{}", o.text);
    }

    #[test]
    fn argument_validation() {
        let p = pinned(true);
        bad(
            &p,
            "step",
            json!({"action": "look", "run": "/x"}),
            "unknown field `run`",
        );
        bad(&p, "step", json!({"action": 5}), "action");
        bad(&p, "step", json!({}), "missing field `action`");
        bad(&p, "step", json!({"action": "  "}), "empty action");
        bad(&p, "step", json!({"action": "x".repeat(2001)}), "2000");
        bad(
            &p,
            "look",
            json!({"action": "look"}),
            "unknown field `action`",
        );
        bad(&p, "help", json!({"x": 1}), "unknown field `x`");
        bad(
            &p,
            "save_note",
            json!({"text": "x", "claim": "tap_rise=1"}),
            "unknown field `claim`",
        );
        bad(
            &p,
            "replace_note",
            json!({"text": "x"}),
            "missing field `id`",
        );
        bad(
            &p,
            "replace_note",
            json!({"id": "0a1b2c3d"}),
            "missing field `text`",
        );
        bad(&p, "save_note", json!({"text": 1}), "text");
        bad(
            &p,
            "replace_note",
            json!({"id": "nothex", "text": "x"}),
            "`id` must be an 8-character",
        );
        bad(
            &p,
            "replace_note",
            json!({"id": "None", "text": "x"}),
            "`id` must be an 8-character",
        );
        let mut r = pinned(true);
        r.role = "reflect".into();
        r.conn = None; // as `Pinned::new` leaves it for this role
        bad(
            &r,
            "step",
            json!({"action": "x"}),
            "the tools are: save_note, replace_note, list_notes",
        );
        bad(
            &r,
            "save_note",
            json!({"text": "x", "replaces": "0a1b2c3d"}),
            "unknown field `replaces`",
        );
        bad(&r, "note", json!({"text": "x"}), "unknown tool");
        bad(&p, "list_notes", json!({"a": 1}), "unknown field");
        bad(
            &p,
            "nope",
            json!({}),
            "the tools are: step, look, help, save_note, replace_note, list_notes",
        );
    }

    /// What a player can get wrong in arguments has a table entry each; serde's own wording (which changes with a dependency
    /// version) never reaches the player.
    #[test]
    fn bad_arguments_are_in_our_words_not_serdes() {
        let p = pinned(true);
        let first =
            |tool: &str, args: Value| p.call(tool, &args).text.lines().next().unwrap().to_string();
        assert_eq!(
            first("step", json!({"action": "x", "run": 1})),
            "error[usage]: bad arguments for step: unknown field `run`"
        );
        assert_eq!(
            first("step", json!({})),
            "error[usage]: bad arguments for step: missing field `action`"
        );
        assert_eq!(
            first("step", json!({"action": 5})),
            "error[usage]: bad arguments for step: `action` has the wrong type"
        );
        assert_eq!(
            first("step", json!("not an object")),
            "error[usage]: bad arguments for step: they do not match what the tool takes"
        );
        assert_eq!(
            first("look", json!(["x"])),
            "error[usage]: bad arguments for look: they do not match what the tool takes"
        );
        for args in [
            json!({"action": 5}),
            json!({"action": "x", "z": 1}),
            json!({}),
            json!("s"),
            json!({"action": ["a"]}),
        ] {
            let t = p.call("step", &args).text;
            assert!(
                !t.contains("expected")
                    && !t.contains("invalid type")
                    && !t.contains("invalid value"),
                "serde's words in {t}"
            );
        }
    }

    #[test]
    fn notebook_and_memory_write_gate_tools() {
        let names = |p: &Pinned| p.tools().iter().map(|t| t.name).collect::<Vec<_>>();
        assert_eq!(names(&pinned(false)), ["step", "look", "help"]);
        assert_eq!(
            names(&pinned(true)),
            [
                "step",
                "look",
                "help",
                "save_note",
                "replace_note",
                "list_notes"
            ]
        );
        let mut ro = pinned(true);
        ro.memory_write = "off".into();
        assert_eq!(names(&ro), ["step", "look", "help", "list_notes"]);
        bad(&ro, "save_note", json!({"text": "x"}), "unknown tool");
        for t in pinned(true).tools() {
            assert_eq!(t.schema["type"], "object");
            assert_eq!(t.schema["additionalProperties"], false, "{}", t.name);
            // no optional argument in a player's tool: strict mode would make it required, and some models then invent a value for it
            let required: Vec<&str> = t.schema["required"]
                .as_array()
                .map(|r| r.iter().map(|x| x.as_str().unwrap()).collect())
                .unwrap_or_default();
            assert!(
                t.schema["properties"]
                    .as_object()
                    .unwrap()
                    .keys()
                    .all(|k| required.contains(&k.as_str())),
                "{}: an optional argument",
                t.name
            );
        }
        bad(
            &pinned(false),
            "save_note",
            json!({"text": "x"}),
            "unknown tool",
        );
    }
}
