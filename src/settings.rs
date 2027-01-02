use crate::facts::{Facts, View};
use crate::protocol::*;
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const DEFAULT_SHOWN: usize = 5;
pub const CONFIG_COPY: &str = "config.toml";
pub const PRESETS: [&str; 6] = ["play", "read", "learn", "learn-free", "told", "assisted"];

#[derive(Debug, Clone, Default, PartialEq)]
pub struct NewFields {
    pub experience_window: Option<Window>,
    pub memory: Option<MemorySettings>,
    pub who: Option<Who>,
    pub preset: Option<String>,
    pub config: Option<ConfigRef>,
    pub overrides: Vec<SettingOverride>,
    pub lexicon: Option<LexiconRef>,
}

#[derive(Debug, Clone)]
pub struct RunSettings {
    /// True when the header carries any v2 settings field; false preserves legacy per-call flag behavior.
    pub fresh: bool,
    pub mode: Mode,
    pub strict: bool,
    pub facts: Facts,
    pub window: Window,
    pub read: bool,
    pub write: MemWrite,
    pub notebook: Option<String>,
    pub shown: usize,
    pub filter: Option<NoteFilter>,
    pub who: Option<Who>,
    pub lexicon: Option<String>,
}

impl RunSettings {
    pub fn of(h: &Header) -> RunSettings {
        let fresh = h.experience_window.is_some()
            || h.memory.is_some()
            || h.who.is_some()
            || h.preset.is_some()
            || h.config.is_some()
            || h.lexicon.is_some();
        let m = h.memory.as_ref();
        RunSettings {
            fresh,
            mode: h.mode,
            strict: h.strict,
            facts: Facts::recorded(h),
            window: h.experience_window.unwrap_or(Window::Run),
            read: m.is_some_and(|m| m.read == OnOff::On),
            write: m.map_or(MemWrite::Off, |m| m.write),
            notebook: m.and_then(|m| m.notebook.clone()),
            shown: m.map_or(DEFAULT_SHOWN, |m| m.shown),
            filter: m.and_then(|m| m.filter.clone()),
            who: h.who.clone(),
            lexicon: h.lexicon.as_ref().map(|l| l.sha256.clone()),
        }
    }

    /// The notebook file the run fixes, resolved against the runs dir.
    /// The stored notebook, validated when read back: a header naming a `..` fails loudly, so does an absolute path unless `GRUESIGHT_WORKSPACE` names a
    /// workspace (not `/` or the home folder), and the canonical result must stay under the runs dir or in an experiment's notebook folder of that workspace.
    pub fn notebook_path(&self, runs_dir: &Path) -> Result<Option<PathBuf>> {
        let Some(p) = self.notebook.as_deref().map(Path::new) else {
            return Ok(None);
        };
        let ws = notebook_workspace();
        // An absolute path is only ever written for a notebook under the workspace (an experiment's notebooks).
        if (p.is_absolute() && ws.is_none())
            || p.components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            bail!(
                "{}",
                crate::player_text::with_path(
                    crate::player_text::NOTEBOOK_HEADER_BAD,
                    crate::player_text::NOTEBOOK_HEADER_BAD_OP,
                    &[],
                    p
                )
            );
        }
        confine_notebook(
            &runs_dir.join(p),
            runs_dir,
            ws.as_deref(),
            "run header memory.notebook",
        )
        .map(Some)
    }

    /// The view of one call: strict if the run or the call says so; the run's facts unless `--facts` names
    /// others. On a run with the new fields the flag may only tighten (1.3).
    pub fn view(&self, strict_flag: bool, facts_flag: Option<&str>) -> Result<View> {
        let strict = strict_flag || self.strict;
        let facts = match facts_flag.map(Facts::parse).transpose()? {
            None => self.facts,
            Some(f) if !self.fresh => Facts {
                told_lines: self.facts.told_lines,
                ..f
            },
            Some(f) => {
                if (f.told && !self.facts.told) || (f.experience && !self.facts.experience) {
                    bail!(
                        "run fixes {}; fork to change it",
                        describe_facts(&self.facts)
                    );
                }
                Facts {
                    told_lines: self.facts.told_lines,
                    ..f
                }
            }
        };
        Ok(View { strict, facts })
    }

    /// What one `act` call shows besides the view: whether NOTES is on, which notebook, the EXPERIENCE window.
    /// A v1 run takes all of it from the flags; a run with the new fields fixes it, and a flag may only tighten.
    pub fn call(&self, runs_dir: &Path, c: &CallFlags) -> Result<CallPlan> {
        if !self.fresh {
            return Ok(CallPlan {
                notes: c.notes,
                notebook: c.notebook.map(Path::to_path_buf),
                since_fork: c.since_fork,
            });
        }
        self.view(c.strict, c.facts)?;
        if c.notes && !self.read {
            bail!("run fixes memory.read=off; fork to change it");
        }
        let notebook = self.notebook_path(runs_dir)?;
        if let Some(p) = c.notebook {
            let same = notebook.as_deref().is_some_and(|n| same_path(n, p));
            if !same {
                let fixed = self.notebook.as_deref().unwrap_or("default");
                bail!("run fixes memory.notebook={fixed}; fork to change it");
            }
        }
        Ok(CallPlan {
            notes: self.read,
            notebook,
            since_fork: c.since_fork || self.window == Window::Fork,
        })
    }
}

pub struct CallFlags<'a> {
    pub strict: bool,
    pub facts: Option<&'a str>,
    pub notes: bool,
    pub notebook: Option<&'a Path>,
    pub since_fork: bool,
}

#[derive(Debug)]
pub struct CallPlan {
    pub notes: bool,
    pub notebook: Option<PathBuf>,
    pub since_fork: bool,
}

fn same_path(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| {
        std::fs::canonicalize(p)
            .or_else(|_| std::path::absolute(p))
            .unwrap_or_else(|_| p.to_path_buf())
    };
    norm(a) == norm(b)
}

fn describe_facts(f: &Facts) -> String {
    format!("facts={}", names_or_none(&f.names()))
}

fn names_or_none(n: &[String]) -> String {
    if n.is_empty() {
        "none".into()
    } else {
        n.join(",")
    }
}

pub fn header_of(dir: &Path) -> Option<Header> {
    use std::io::BufRead;
    let mut line = String::new();
    std::io::BufReader::new(std::fs::File::open(dir.join(crate::run::TRACE)).ok()?)
        .read_line(&mut line)
        .ok()?;
    match serde_json::from_str(&line).ok()? {
        TraceRecord::Header(h) => Some(h),
        TraceRecord::Event(_) => None,
    }
}

pub fn plan_call(dir: &Path, game: Option<&Path>, c: &CallFlags) -> Result<CallPlan> {
    match header_of(dir)
        .map(|h| RunSettings::of(&h))
        .filter(|s| s.fresh)
    {
        None => RunSettings::call(&RunSettings::of_legacy(), Path::new(""), c),
        Some(s) => s.call(&crate::config::Game::for_run_live(dir, game)?.runs_dir(), c),
    }
}

impl RunSettings {
    fn of_legacy() -> RunSettings {
        RunSettings {
            fresh: false,
            mode: Mode::Blind,
            strict: false,
            facts: Facts::LEGACY,
            window: Window::Run,
            read: false,
            write: MemWrite::Off,
            notebook: None,
            shown: DEFAULT_SHOWN,
            filter: None,
            who: None,
            lexicon: None,
        }
    }
}

pub fn notebook_for(
    h: Option<&Header>,
    runs_dir: &Path,
    flag: Option<&Path>,
) -> Result<Option<PathBuf>> {
    match (flag, h.map(RunSettings::of)) {
        (Some(f), _) => Ok(Some(f.to_path_buf())),
        (None, Some(s)) => s.notebook_path(runs_dir),
        (None, None) => Ok(None),
    }
}

/// `GRUESIGHT_ROLE` (`player`, `reflect`): set by the harness at launch, never by the agent. Any non-empty
/// value is a role, so a typo fails closed. Under a role the binary prints no paths and refuses frames.
/// A legacy `PLAYTRACE_ROLE` also fails closed so a stale launcher cannot accidentally drop role isolation.
pub fn role() -> Option<String> {
    std::env::var("GRUESIGHT_ROLE")
        .ok()
        .filter(|v| !v.is_empty())
        .or_else(|| {
            std::env::var("PLAYTRACE_ROLE")
                .ok()
                .filter(|v| !v.is_empty())
                .map(|_| "legacy_playtrace_role".into())
        })
}

#[derive(Debug)]
pub struct NotInRole(pub String);

impl std::fmt::Display for NotInRole {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "not_in_role: {}", self.0)
    }
}

impl std::error::Error for NotInRole {}

/// `act`'s own flags, which game commands never use: after the command words they are an error (1.7).
const ACT_FLAGS: [&str; 8] = [
    "--game",
    "--strict",
    "--facts",
    "--notes",
    "--notebook",
    "--experience-since-fork",
    "--config",
    "--preset",
];

/// Reject a token after the command's first word that names one of `act`'s own flags (also `--flag=value`).
/// Game options such as `tap --until` stay accepted.
pub fn reject_trailing_flags(words: &[String]) -> Result<()> {
    if words.iter().skip(1).any(|t| {
        ACT_FLAGS
            .iter()
            .any(|f| t == f || t.strip_prefix(f).is_some_and(|r| r.starts_with('=')))
    }) {
        bail!("run flags go before the command: gruesight act [flags] <run> <command>");
    }
    Ok(())
}

/// `path` canonicalized (for a file that does not exist yet: its nearest existing ancestor, plus the rest,
/// which may not contain `..`).
fn canon(path: &Path) -> Result<PathBuf> {
    let abs = std::path::absolute(path)?;
    let mut rest = vec![];
    let mut at = abs.as_path();
    loop {
        match std::fs::canonicalize(at) {
            Ok(c) => {
                return Ok(rest
                    .iter()
                    .rev()
                    .fold(c, |acc, n: &&std::ffi::OsStr| acc.join(n)));
            }
            Err(_) => {
                let (Some(parent), Some(name)) = (at.parent(), at.file_name()) else {
                    bail!("{}: cannot be resolved", path.display())
                };
                rest.push(name);
                at = parent;
            }
        }
    }
}

/// The one resolver for path fields of the run config and the settings flags: the canonical path must stay
/// under one of `roots` (the runs dir, or the config file's directory), else the run fails. Absolute paths,
/// `..` and symlinks that leave the roots are refused.
pub fn confine(path: &Path, roots: &[&Path], what: &str) -> Result<PathBuf> {
    let c = canon(path)?;
    let roots: Vec<PathBuf> = roots.iter().map(|r| canon(r)).collect::<Result<_>>()?;
    if roots.iter().any(|r| c.starts_with(r)) {
        return Ok(c);
    }
    let allowed: Vec<String> = roots.iter().map(|r| r.display().to_string()).collect();
    bail!(
        "{}",
        crate::player_text::with_path(
            crate::player_text::OUTSIDE,
            crate::player_text::OUTSIDE_OP,
            &[("what", what), ("allowed", &allowed.join(" and "))],
            path
        )
    )
}

/// The workspace a notebook may live in, when `GRUESIGHT_WORKSPACE` names one that makes confinement mean something: `/` and the home folder do not, and
/// a notebook outside the runs dir is then refused.
fn notebook_workspace() -> Option<PathBuf> {
    std::env::var_os("GRUESIGHT_WORKSPACE")
        .filter(|w| !w.is_empty())
        .and_then(|w| crate::store::confinement_root(Path::new(&w)))
}

/// `confine` for a notebook: under the runs dir, or, in a workspace, a `.jsonl` file in an experiment's notebook folder
/// (`experiments/<game>/<name>/notebooks/`). The rest of the workspace is refused: the database and every other file of an experiment live there.
fn confine_notebook(
    path: &Path,
    runs_dir: &Path,
    workspace: Option<&Path>,
    what: &str,
) -> Result<PathBuf> {
    let c = canon(path)?;
    if let Some(ws) = workspace
        && let Ok(rel) = c.strip_prefix(canon(ws)?)
    {
        let parts: Vec<&str> = rel.iter().map(|p| p.to_str().unwrap_or("")).collect();
        if matches!(parts[..], ["experiments", _, _, "notebooks", f] if f.ends_with(".jsonl")) {
            return Ok(c);
        }
    }
    confine(path, &[runs_dir], what)
}

/// A `--notebook` flag as an absolute, canonical path, resolved against this process's cwd at parse time: the
/// daemon runs elsewhere, so a relative path would silently name another file. (A run with the new fields still
/// checks it against its header's notebook; a legacy run only gets the absolute path.)
pub fn absolute_notebook(p: &Path) -> Result<PathBuf> {
    canon(p).with_context(|| {
        crate::player_text::with_path(
            crate::player_text::CTX_NOTEBOOK,
            crate::player_text::CTX_NOTEBOOK_OP,
            &[],
            p,
        )
    })
}

pub fn line(h: &Header) -> String {
    let s = RunSettings::of(h);
    let write = match s.write {
        MemWrite::Off => "off",
        MemWrite::Free => "free",
        MemWrite::ReflectSelf => "reflect-self",
        MemWrite::ReflectWriter => "reflect-writer",
    };
    format!(
        "settings: mode={} strict={} facts={} window={} memory={}/{write} notebook={} lexicon={}",
        if s.mode == Mode::Blind {
            "blind"
        } else {
            "assisted"
        },
        s.strict,
        names_or_none(&s.facts.names()),
        if s.window == Window::Fork {
            "fork"
        } else {
            "run"
        },
        if s.read { "on" } else { "off" },
        s.notebook.as_deref().unwrap_or("default"),
        s.lexicon
            .as_deref()
            .map_or("none".to_string(), |l| l[..12.min(l.len())].to_string()),
    )
}

#[derive(clap::Args, Clone, Default)]
pub struct Flags {
    /// Start from a built-in preset: play, read, learn, learn-free, told, assisted. Flags and
    /// the config file override it.
    #[arg(long, value_name = "NAME")]
    pub preset: Option<String>,
    /// Read the notebook (the NOTES block): `on` or `off`.
    #[arg(long, value_enum)]
    pub memory: Option<OnOff>,
    /// Who may write notes: off, free, reflect-self, reflect-writer.
    #[arg(long, value_enum)]
    pub memory_write: Option<MemWrite>,
    /// EXPERIENCE flights shown: the whole `run`, or only this `fork`'s own.
    #[arg(
        id = "experience_window",
        long = "experience-window",
        value_enum,
        value_name = "WINDOW"
    )]
    pub window: Option<Window>,
    /// NOTES shows at most N entries (default 5).
    #[arg(long, value_name = "N")]
    pub notes_shown: Option<usize>,
    /// Show only notes with this `source=NAME` and/or `model=ID` (comma-separated).
    #[arg(long, value_name = "KEY=VALUE,..")]
    pub notes_from: Option<String>,
    /// Label: the model playing this run.
    #[arg(long, value_name = "ID")]
    pub player_model: Option<String>,
    /// Label: the model writing notes (reflect-writer).
    #[arg(long, value_name = "ID")]
    pub writer_model: Option<String>,
    /// Run config file (TOML); flags override it, it overrides the preset. Copied into the run.
    #[arg(long, value_name = "FILE")]
    pub config: Option<PathBuf>,
    /// Disguise: a lexicon file (word map) applied to everything the player is shown. Confined
    /// under the runs dir like the notebook; copied into the run as `private/lexicon.toml`.
    #[arg(long, value_name = "FILE")]
    pub lexicon: Option<PathBuf>,
}

impl Flags {
    /// Whether any run-settings flag was given (the v1 `--notebook`, `--notes`, `--mode`, `--strict`,
    /// `--facts` alone never switch the new fields on).
    pub fn used(&self) -> bool {
        self.preset.is_some()
            || self.memory.is_some()
            || self.memory_write.is_some()
            || self.window.is_some()
            || self.notes_shown.is_some()
            || self.notes_from.is_some()
            || self.player_model.is_some()
            || self.writer_model.is_some()
            || self.config.is_some()
            || self.lexicon.is_some()
    }
}

/// The v1 flags that take part in resolution, as parsed by the subcommand.
#[derive(Default)]
pub struct Inputs<'a> {
    pub mode: Option<Mode>,
    pub strict: bool,
    pub facts: Option<&'a str>,
    pub notebook: Option<&'a Path>,
    pub notes_on: bool,
    pub told_file: bool,
}

// ---------------------------------------------------------------- presets

/// One layer of settings (a preset, a config file, the flags or a base); `None` = not set here.
#[derive(Debug, Clone, Default)]
struct Layer {
    mode: Option<Mode>,
    strict: Option<bool>,
    facts: Option<Vec<String>>,
    window: Option<Window>,
    read: Option<OnOff>,
    write: Option<MemWrite>,
    notebook: Option<String>,
    shown: Option<usize>,
    filter: Option<NoteFilter>,
    player_model: Option<String>,
    writer_model: Option<String>,
}

fn facts_names(spec: &str) -> Vec<String> {
    Facts::parse(spec).map(Facts::names).unwrap_or_default()
}

fn preset(name: &str) -> Result<Layer> {
    let (mode, facts, read, write) = match name {
        "play" => (Mode::Blind, "experience", OnOff::Off, MemWrite::Off),
        "read" => (Mode::Blind, "experience", OnOff::On, MemWrite::Off),
        "learn" => (Mode::Blind, "experience", OnOff::On, MemWrite::ReflectSelf),
        "learn-free" => (Mode::Blind, "experience", OnOff::On, MemWrite::Free),
        "told" => (Mode::Blind, "experience,told", OnOff::On, MemWrite::Off),
        "assisted" => (Mode::Assisted, "experience,told", OnOff::Off, MemWrite::Off),
        _ => bail!(
            "unknown preset {name:?}; the built-in presets are {}",
            PRESETS.join(", ")
        ),
    };
    Ok(Layer {
        mode: Some(mode),
        strict: Some(false),
        facts: Some(facts_names(facts)),
        read: Some(read),
        write: Some(write),
        ..Layer::default()
    })
}

// ---------------------------------------------------------------- the config file

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunConfig {
    pub preset: Option<String>,
    pub mode: Option<Mode>,
    pub strict: Option<bool>,
    pub facts: Option<Vec<String>>,
    pub window: Option<Window>,
    pub memory: Option<MemoryCfg>,
    pub who: Option<Who>,
    pub lexicon: Option<LexiconCfg>,
    pub limits: Option<Limits>,
    /// What the run store records on the run's row (`[store]`); absent keys take the schema's defaults.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub store: Option<StoreCfg>,
    #[serde(default)]
    pub data_policy: BTreeMap<String, DataPolicy>,
}

/// `[store]` of the run config: the settings that live on the run's row in the workspace database. Every key
/// is optional and skipped when absent, so a config without `[store]` hashes exactly as it did before.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoreCfg {
    /// The game event that reaches the run's goal, `kind` or `kind[key=value]` (default: none). The run closes `goal_reached` on that very tick.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<String>,
    /// The goal in the words every player reads (default: the event itself). Needs `goal`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal_text: Option<String>,
    /// The game event that loses the run, written like `goal` (default: none, so a run plays on after a death). The run closes `lost` on that very tick.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lose: Option<String>,
    /// Ticks the run may play; it closes `tick_budget` after the last one, in the middle of a step if need be (default: none). A fork counts from its cut.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tick_budget: Option<u64>,
    /// Played steps after which the run closes (default: none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step_budget: Option<u64>,
    /// The turn cap the run records (never shown to the player; default: none). The binary only stores it: the relay enforces it, by giving the player's CLI this many turns
    /// (`--max-turns`) and closing the run `turn_cap` when the CLI stops at them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_cap: Option<u64>,
    /// Characters a note may have, as Unicode scalar values (default 500).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note_limit: Option<u64>,
    /// When the player is told the step budget: `hidden`, `start` or `every_step` (default `hidden`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget_shown: Option<String>,
    /// Whether the player is told its claims were checked (default false).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claims_told: Option<bool>,
    /// How the player drives the run: `mcp`, `cli`, `tool_loop` or `none`. Default: from `GRUESIGHT_TRANSPORT`
    /// and `GRUESIGHT_ROLE` when the run is created (`mcp` -> mcp, `api` -> tool_loop, a role without a transport
    /// -> cli, otherwise none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<String>,
    /// Wall-clock seconds one call may keep the adapter busy before the daemon kills it and closes the run
    /// `adapter_failed` (default `DEFAULT_STEP_DEADLINE_SECS`). Read by the daemon from the run's config copy; not on the run's row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step_deadline_secs: Option<u64>,
    /// Wall-clock seconds the daemon may take to rebuild the engine by replay at its start, and that `daemon start`
    /// waits for the socket (default `DEFAULT_REBUILD_SECS`). The step deadline is not armed during the replay.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rebuild_secs: Option<u64>,
    /// `gruesight play` and the codex-cli connector: when the player stops with steps left in the step budget, send it `CONTINUE` and go on (default true).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continue_until_budget: Option<bool>,
    /// How many reminders in a row, with no step after any of them, a player gets before the run is closed `player_stuck` (default `DEFAULT_MAX_RESUMES`; at least 1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_resumes: Option<u64>,
    /// `gruesight play` only: where the player reads the run's told lines (`--told-file` or the adapter's `told:` hints):
    /// `help` (default: only as `hint:` lines in the `help` result), `system` (appended to the system prompt) or
    /// `every_turn` (appended to a copy of the last message of each request; never stored in the history or the transcript).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub told_placement: Option<String>,
    /// `gruesight play` only: the `step` tool gets an optional `why` string ("one line: why this action"), the system prompt asks
    /// for it, and the harness records it in `log.jsonl` and the transcript but never feeds it back (default false).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<bool>,
    /// `gruesight play` only: each request carries the system prompt, the first user message and only the last N rounds (an assistant
    /// message with its tool results), at least 1. Default absent: the whole history. The transcript keeps everything.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history_steps: Option<u64>,
    /// What the player sees of the game: `text` (default: the adapter's own words) or `picture` (`gruesight play` only: the game's own
    /// screen, drawn by the `[renderer] frames` command, in place of the words; ticks, events and errors stay text).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sees: Option<String>,
}

/// Default for `[store] max_resumes`.
pub const DEFAULT_MAX_RESUMES: u64 = 5;

/// Default step deadline: below the 600 s a connector or `play` waits for one `act` (the deadline
/// nests inside the connector's wait), and above any input of an adapter that steps faster than 120 ticks per
/// second (the grammar's longest ACTION, all its inputs together, is 600 s of game time). The deadline must exceed
/// the wall time the slowest adapter needs for that cap; a plan for a slow game raises `step_deadline_secs`
/// together with the connector's wait.
pub const DEFAULT_STEP_DEADLINE_SECS: u64 = 300;
/// Default rebuild budget: replaying a relay's 15,000 to 30,000-tick history steps the game as fast as playing it, so
/// it gets longer than one step; the relay waited 300 s for a daemon before.
pub const DEFAULT_REBUILD_SECS: u64 = 600;

/// Default for `[store] note_limit` (characters, as Unicode scalar values).
pub const DEFAULT_NOTE_LIMIT: u64 = 500;
/// Default for `[store] budget_shown`.
pub const DEFAULT_BUDGET_SHOWN: &str = "hidden";
/// Default for `[store] claims_told`.
pub const DEFAULT_CLAIMS_TOLD: bool = false;
/// Default for `[store] continue_until_budget`.
pub const DEFAULT_CONTINUE_UNTIL_BUDGET: bool = true;
/// Default for `[store] told_placement`.
pub const DEFAULT_TOLD_PLACEMENT: &str = "help";
/// Default for `[store] why`.
pub const DEFAULT_WHY: bool = false;
/// Default for `[store] sees`.
pub const DEFAULT_SEES: &str = "text";
/// The most characters a note may be allowed (`[store] note_limit`): one notebook line cannot grow without bound.
pub const MAX_NOTE_LIMIT: u64 = 4000;

impl StoreCfg {
    fn check(&self, what: &str) -> Result<()> {
        for (k, v) in [
            ("tick_budget", self.tick_budget),
            ("step_budget", self.step_budget),
            ("turn_cap", self.turn_cap),
            ("note_limit", self.note_limit),
            ("step_deadline_secs", self.step_deadline_secs),
            ("rebuild_secs", self.rebuild_secs),
            ("max_resumes", self.max_resumes),
            ("history_steps", self.history_steps),
        ] {
            if v == Some(0) {
                bail!("{what}: store.{k} must be at least 1");
            }
        }
        for (k, v) in [("goal", &self.goal), ("lose", &self.lose)] {
            if let Some(c) = v {
                crate::until::Until::split(c)
                    .with_context(|| format!("{what}: store.{k} = {c:?}"))?;
            }
        }
        if let Some(t) = &self.goal_text {
            // every player reads it as one line; whether the goal it goes with is here or on the run a fork continues is known when the run is made
            ensure!(
                !t.trim().is_empty()
                    && t.chars().count() <= 300
                    && !t.chars().any(char::is_control),
                "{what}: store.goal_text must be one line of 1 to 300 characters"
            );
        }
        if let Some(n) = self.note_limit
            && n > MAX_NOTE_LIMIT
        {
            bail!("{what}: store.note_limit must be at most {MAX_NOTE_LIMIT} characters, not {n}");
        }
        if let Some(b) = &self.budget_shown
            && !["hidden", "start", "every_step"].contains(&b.as_str())
        {
            bail!("{what}: store.budget_shown must be hidden, start or every_step, not {b:?}");
        }
        if let Some(t) = &self.told_placement
            && !["help", "system", "every_turn"].contains(&t.as_str())
        {
            bail!("{what}: store.told_placement must be help, system or every_turn, not {t:?}");
        }
        if let Some(t) = &self.sees
            && !["text", "picture"].contains(&t.as_str())
        {
            bail!("{what}: store.sees must be text or picture, not {t:?}");
        }
        if let Some(t) = &self.transport
            && !["mcp", "cli", "tool_loop", "none"].contains(&t.as_str())
        {
            bail!("{what}: store.transport must be mcp, cli, tool_loop or none, not {t:?}");
        }
        Ok(())
    }

    /// `other`'s keys over this one's (a fork's config over its parent's row).
    pub fn over(&self, other: &StoreCfg) -> StoreCfg {
        StoreCfg {
            goal: other.goal.clone().or_else(|| self.goal.clone()),
            // words belong to the goal they were written for
            goal_text: other.goal_text.clone().or_else(|| {
                if other.goal.is_some() {
                    None
                } else {
                    self.goal_text.clone()
                }
            }),
            lose: other.lose.clone().or_else(|| self.lose.clone()),
            tick_budget: other.tick_budget.or(self.tick_budget),
            step_budget: other.step_budget.or(self.step_budget),
            turn_cap: other.turn_cap.or(self.turn_cap),
            note_limit: other.note_limit.or(self.note_limit),
            budget_shown: other
                .budget_shown
                .clone()
                .or_else(|| self.budget_shown.clone()),
            claims_told: other.claims_told.or(self.claims_told),
            transport: other.transport.clone().or_else(|| self.transport.clone()),
            step_deadline_secs: other.step_deadline_secs.or(self.step_deadline_secs),
            rebuild_secs: other.rebuild_secs.or(self.rebuild_secs),
            continue_until_budget: other.continue_until_budget.or(self.continue_until_budget),
            max_resumes: other.max_resumes.or(self.max_resumes),
            told_placement: other
                .told_placement
                .clone()
                .or_else(|| self.told_placement.clone()),
            why: other.why.or(self.why),
            history_steps: other.history_steps.or(self.history_steps),
            sees: other.sees.clone().or_else(|| self.sees.clone()),
        }
    }
}

/// The transport a run created in this process records: how the player will drive it, as far as the
/// environment says (`GRUESIGHT_TRANSPORT`: `mcp` or `api`; `GRUESIGHT_ROLE` alone is a player at a shell).
pub fn transport_from_env() -> &'static str {
    transport_of(
        std::env::var("GRUESIGHT_TRANSPORT").ok().as_deref(),
        role().is_some(),
    )
}

fn transport_of(transport_var: Option<&str>, has_role: bool) -> &'static str {
    match transport_var {
        Some("mcp") => "mcp",
        Some("api") => "tool_loop",
        _ if has_role => "cli",
        _ => "none",
    }
}

/// `[lexicon] file = ...`, relative to the config file; confined like the notebook.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LexiconCfg {
    pub file: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryCfg {
    pub read: Option<OnOff>,
    pub write: Option<MemWrite>,
    /// Relative to the config file.
    pub notebook: Option<String>,
    pub shown: Option<usize>,
    pub filter: Option<NoteFilter>,
}

/// `[limits]`: `recap_last_turns`, how many acts a bare `recap --last-turns` prints (default 10).
/// The other two are no longer settings (`load_config` refuses them): `experience_window_flights` was never connected, and
/// `notes_shown` repeated `memory.shown`. They are still read, so that an older run's config parses and gives the hash its header records.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    pub notes_shown: Option<usize>,
    pub recap_last_turns: Option<u32>,
    pub experience_window_flights: Option<u32>,
}

/// What `[data_policy]` says of a model: may its play be exported as training data (`train`, off unless it says so; `check_train`)?
/// Until 2026-12-29 the table could also forbid showing (`view`) or keeping (`store`) a model's visible output. The two are still
/// read, so that an older run's config parses and gives the hash its header records, and nothing uses them.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DataPolicy {
    #[serde(default = "yes")]
    pub view: bool,
    #[serde(default = "yes")]
    pub store: bool,
    #[serde(default)]
    pub train: bool,
}

fn yes() -> bool {
    true
}

pub struct LoadedConfig {
    pub cfg: RunConfig,
    pub raw: Vec<u8>,
    pub sha256: String,
    pub dir: PathBuf,
    pub name: String,
}

/// Effective `[store]` values resolved for a config file.
/// Persisted as columns on `runs` in `gruesight.db`: `goal`, `goal_text`, `lose`, `tick_budget`,
/// `step_budget`, `turn_cap`, `note_limit`, `budget_shown`, `claims_told`, and `transport`.
/// Read at runtime from `<run>/config.toml`: `step_deadline_secs`, `rebuild_secs`,
/// `continue_until_budget`, `max_resumes`, `told_placement`, `why`, `history_steps`, and `sees`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EffectiveStore {
    pub goal: Option<String>,
    pub goal_text: Option<String>,
    pub lose: Option<String>,
    pub tick_budget: Option<u64>,
    pub step_budget: Option<u64>,
    pub turn_cap: Option<u64>,
    pub note_limit: u64,
    pub budget_shown: String,
    pub claims_told: bool,
    /// Configured `[store] transport`, or `None` when unset (resolved from env at run creation).
    pub transport: Option<String>,
    pub step_deadline_secs: u64,
    pub rebuild_secs: u64,
    pub continue_until_budget: bool,
    pub max_resumes: u64,
    pub told_placement: String,
    pub why: bool,
    pub history_steps: Option<u64>,
    pub sees: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CheckedConfig {
    pub config_sha256: String,
    pub store: EffectiveStore,
}

/// Validate a standalone run config file and return its normalized hash and effective `[store]` settings.
/// Checks rules that depend only on the config file (syntax, keys, preset, `facts` combinations, `[store]` values,
/// and `lexicon` + `goal` requiring `goal_text`). Fork-compatible keys (`goal_text` without `goal`) and relative
/// paths (`lexicon.file`, `memory.notebook`) are checked when a run is created.
pub fn check_config(path: &Path) -> Result<CheckedConfig> {
    let loaded = load_config(path)?;
    let cfg_layer = loaded.cfg.base_layer()?;
    let preset_layer = loaded
        .cfg
        .preset
        .as_deref()
        .map(preset)
        .transpose()?
        .unwrap_or_default();
    let _ = resolve_channels(
        &Layer::default(),
        &cfg_layer,
        &preset_layer,
        &Layer::default(),
        false,
        &mut Vec::new(),
    )?;

    let StoreCfg {
        goal,
        goal_text,
        lose,
        tick_budget,
        step_budget,
        turn_cap,
        note_limit,
        budget_shown,
        claims_told,
        transport,
        step_deadline_secs,
        rebuild_secs,
        continue_until_budget,
        max_resumes,
        told_placement,
        why,
        history_steps,
        sees,
    } = loaded.cfg.store.unwrap_or_default();

    if loaded.cfg.lexicon.is_some() && goal.is_some() && goal_text.is_none() {
        bail!(
            "a run with a lexicon needs store.goal_text: without it the player would read the goal in the game's own words"
        );
    }

    let store = EffectiveStore {
        goal,
        goal_text,
        lose,
        tick_budget,
        step_budget,
        turn_cap,
        note_limit: note_limit.unwrap_or(DEFAULT_NOTE_LIMIT),
        budget_shown: budget_shown.unwrap_or_else(|| DEFAULT_BUDGET_SHOWN.into()),
        claims_told: claims_told.unwrap_or(DEFAULT_CLAIMS_TOLD),
        transport,
        step_deadline_secs: step_deadline_secs.unwrap_or(DEFAULT_STEP_DEADLINE_SECS),
        rebuild_secs: rebuild_secs.unwrap_or(DEFAULT_REBUILD_SECS),
        continue_until_budget: continue_until_budget.unwrap_or(DEFAULT_CONTINUE_UNTIL_BUDGET),
        max_resumes: max_resumes.unwrap_or(DEFAULT_MAX_RESUMES),
        told_placement: told_placement.unwrap_or_else(|| DEFAULT_TOLD_PLACEMENT.into()),
        why: why.unwrap_or(DEFAULT_WHY),
        history_steps,
        sees: sees.unwrap_or_else(|| DEFAULT_SEES.into()),
    };
    Ok(CheckedConfig {
        config_sha256: loaded.sha256,
        store,
    })
}

/// sha256 of the config's normalized serialization: comments, whitespace and key order don't change it.
pub fn config_sha(cfg: &RunConfig) -> Result<String> {
    Ok(crate::notebook::sha_hex(&serde_json::to_vec(cfg)?))
}

pub fn parse_config(raw: &[u8], what: &str) -> Result<RunConfig> {
    let text = std::str::from_utf8(raw).with_context(|| format!("{what} is not UTF-8"))?;
    let cfg: RunConfig = toml::from_str(text).with_context(|| format!("parsing {what}"))?;
    if let Some(st) = &cfg.store {
        st.check(what)?;
    }
    let mut seen = std::collections::BTreeSet::new();
    if let Some(k) = cfg
        .data_policy
        .keys()
        .find(|k| !seen.insert(k.to_ascii_lowercase()))
    {
        bail!(
            "{what}: [data_policy] names {k} twice (keys that differ only in case are the same model)"
        );
    }
    Ok(cfg)
}

pub fn load_config(path: &Path) -> Result<LoadedConfig> {
    let raw = std::fs::read(path).with_context(|| format!("reading config {}", path.display()))?;
    let cfg = parse_config(&raw, &path.display().to_string())?;
    // A config that sets nothing is a file that was cut short or not yet written (another process replacing
    // it), and a run made from it would silently play with no goal, budget or rules.
    if std::str::from_utf8(&raw)
        .ok()
        .and_then(|t| t.parse::<toml::Table>().ok())
        .is_some_and(|t| t.is_empty())
    {
        bail!(
            "{}: the config sets nothing (an empty or half-written file); leave --config out to run without one",
            path.display()
        );
    }
    if cfg.data_policy.values().any(|p| !p.view || !p.store) {
        eprintln!(
            "note: {}: [data_policy] `view` and `store` are no longer settings: the run keeps and shows what the model writes",
            path.display()
        );
    }
    if let Some(l) = &cfg.limits {
        if l.experience_window_flights.is_some() {
            bail!(
                "{}: limits.experience_window_flights is not a setting (it never had an effect); remove it",
                path.display()
            );
        }
        if l.notes_shown.is_some() {
            bail!(
                "{}: limits.notes_shown is not a setting any more; use memory.shown",
                path.display()
            );
        }
    }
    let sha256 = config_sha(&cfg)?;
    let abs = std::path::absolute(path)?;
    Ok(LoadedConfig {
        cfg,
        raw,
        sha256,
        dir: abs.parent().map(Path::to_path_buf).unwrap_or_default(),
        name: path
            .file_name()
            .map_or("run.toml".into(), |n| n.to_string_lossy().into_owned()),
    })
}

fn parse_facts_list(f: &[String]) -> Result<Vec<String>> {
    Facts::parse(&if f.is_empty() {
        "none".to_string()
    } else {
        f.join(",")
    })
    .map(Facts::names)
    .context("config `facts`")
}

impl RunConfig {
    fn base_layer(&self) -> Result<Layer> {
        let m = self.memory.clone().unwrap_or_default();
        let facts = self.facts.as_deref().map(parse_facts_list).transpose()?;
        Ok(Layer {
            mode: self.mode,
            strict: self.strict,
            facts,
            window: self.window,
            read: m.read,
            write: m.write,
            notebook: None,
            shown: m.shown,
            filter: m.filter,
            player_model: self.who.as_ref().and_then(|w| w.player_model.clone()),
            writer_model: self.who.as_ref().and_then(|w| w.writer_model.clone()),
        })
    }
}

impl LoadedConfig {
    fn layer(&self, runs_dir: &Path) -> Result<Layer> {
        let mut layer = self.cfg.base_layer()?;
        layer.notebook = self
            .cfg
            .memory
            .as_ref()
            .and_then(|m| m.notebook.as_ref())
            .map(|p| {
                confine_notebook(
                    &self.dir.join(p),
                    runs_dir,
                    notebook_workspace().as_deref(),
                    "config memory.notebook",
                )
                .map(|p| p.to_string_lossy().into_owned())
            })
            .transpose()?;
        Ok(layer)
    }
}

fn resolve_channels(
    flag: &Layer,
    c: &Layer,
    p: &Layer,
    b: &Layer,
    told_file: bool,
    ovr: &mut Vec<SettingOverride>,
) -> Result<(Mode, bool, Facts, Window)> {
    macro_rules! pk {
        ($f:ident, $name:expr) => {
            pick($name, &flag.$f, &c.$f, &p.$f, &b.$f, ovr)
        };
    }
    let mode = pk!(mode, "mode").unwrap_or(Mode::Blind);
    let strict = pk!(strict, "strict").unwrap_or(false);
    let names = pk!(facts, "facts");
    let window = pk!(window, "window").unwrap_or(Window::Run);
    let facts = names.map_or_else(
        || Facts::default_for(mode, strict),
        |n| Facts::from_names(&n),
    );
    crate::facts::check_new(strict, &facts, told_file, Some(window))?;
    Ok((mode, strict, facts, window))
}

/// `--notes-from source=a,model=b`.
fn parse_filter(s: &str) -> Result<NoteFilter> {
    let mut f = NoteFilter::default();
    for kv in s.split(',').map(str::trim).filter(|t| !t.is_empty()) {
        match kv.split_once('=') {
            Some(("source", v)) if !v.is_empty() => f.source = Some(v.to_string()),
            Some(("model", v)) if !v.is_empty() => f.model = Some(v.to_string()),
            _ => bail!(
                "--notes-from takes source=NAME and/or model=ID (comma-separated), not {kv:?}"
            ),
        }
    }
    if f == NoteFilter::default() {
        bail!("--notes-from takes source=NAME and/or model=ID");
    }
    Ok(f)
}

// ---------------------------------------------------------------- resolution

pub struct Resolved {
    pub mode: Mode,
    pub strict: bool,
    pub facts: Facts,
    pub fields: NewFields,
    /// The config file's bytes, to be written into the run as `config.toml`.
    pub config_copy: Option<Vec<u8>>,
    /// The loaded lexicon (checked against `hello` once the adapter is up) and its bytes, for `lexicon.toml`.
    pub lexicon: Option<crate::lexicon::Loaded>,
    /// The config's `[store]` settings (all absent without a config).
    pub store: StoreCfg,
}

fn show<T: Serialize>(v: &T) -> String {
    serde_json::to_string(v)
        .map(|s| s.trim_matches('"').to_string())
        .unwrap_or_default()
}

/// flag > config > preset > base, recording a flag that departs from the config as an override.
fn pick<T: Clone + PartialEq + Serialize>(
    field: &str,
    f: &Option<T>,
    c: &Option<T>,
    p: &Option<T>,
    b: &Option<T>,
    ovr: &mut Vec<SettingOverride>,
) -> Option<T> {
    if let (Some(fv), Some(cv)) = (f, c)
        && fv != cv
    {
        ovr.push(SettingOverride {
            field: field.into(),
            config: show(cv),
            flag: show(fv),
        });
    }
    f.clone()
        .or_else(|| c.clone())
        .or_else(|| p.clone())
        .or_else(|| b.clone())
}

/// Resolve the settings of a new run (`base` = defaults) or of a fork (`base` = the parent's). `None` when no
/// run-settings flag, preset or config was used: the run is then written exactly as in v1.
fn resolve(
    flags: &Flags,
    inp: &Inputs,
    runs_dir: &Path,
    base: Layer,
    force: bool,
) -> Result<Option<(Resolved, Vec<SettingOverride>)>> {
    if !flags.used() && !force {
        return Ok(None);
    }
    let cfg = flags.config.as_deref().map(load_config).transpose()?;
    let cfg_layer = cfg
        .as_ref()
        .map(|c| c.layer(runs_dir))
        .transpose()?
        .unwrap_or_default();
    let preset_name = flags
        .preset
        .clone()
        .or_else(|| cfg.as_ref().and_then(|c| c.cfg.preset.clone()));
    let preset_layer = preset_name
        .as_deref()
        .map(preset)
        .transpose()?
        .unwrap_or_default();
    let flag = Layer {
        mode: inp.mode,
        strict: inp.strict.then_some(true),
        facts: inp.facts.map(Facts::parse).transpose()?.map(Facts::names),
        window: flags.window,
        read: flags.memory.or(inp.notes_on.then_some(OnOff::On)),
        write: flags.memory_write,
        notebook: inp
            .notebook
            .map(|p| confine_notebook(p, runs_dir, notebook_workspace().as_deref(), "--notebook"))
            .transpose()?
            .map(|p| p.to_string_lossy().into_owned()),
        shown: flags.notes_shown,
        filter: flags.notes_from.as_deref().map(parse_filter).transpose()?,
        player_model: flags.player_model.clone(),
        writer_model: flags.writer_model.clone(),
    };
    if flag.shown == Some(0) {
        bail!("--notes-shown must be at least 1");
    }
    let mut ovr = vec![];
    if let (Some(fp), Some(cp)) = (
        &flags.preset,
        cfg.as_ref().and_then(|c| c.cfg.preset.as_ref()),
    ) && fp != cp
    {
        ovr.push(SettingOverride {
            field: "preset".into(),
            config: cp.clone(),
            flag: fp.clone(),
        });
    }
    let (c, p, b) = (&cfg_layer, &preset_layer, &base);
    let (mode, strict, facts, window) = resolve_channels(&flag, c, p, b, inp.told_file, &mut ovr)?;
    macro_rules! pk {
        ($f:ident, $name:expr) => {
            pick($name, &flag.$f, &c.$f, &p.$f, &b.$f, &mut ovr)
        };
    }
    let read = pk!(read, "memory.read").unwrap_or(OnOff::Off);
    let write = pk!(write, "memory.write").unwrap_or(MemWrite::Off);
    let notebook = pk!(notebook, "memory.notebook");
    let shown = pk!(shown, "memory.shown").unwrap_or(DEFAULT_SHOWN);
    let filter = pk!(filter, "memory.filter");
    let player_model = pk!(player_model, "who.player_model");
    let writer_model = pk!(writer_model, "who.writer_model");
    let stored = notebook.map(|p| {
        let p = PathBuf::from(p);
        let root = canon(runs_dir).unwrap_or_else(|_| runs_dir.to_path_buf());
        p.strip_prefix(&root)
            .map(Path::to_path_buf)
            .unwrap_or(p)
            .to_string_lossy()
            .into_owned()
    });
    let who = (player_model.is_some() || writer_model.is_some()).then_some(Who {
        player_model,
        writer_model,
    });
    let lex_flag = flags
        .lexicon
        .as_deref()
        .map(|p| crate::lexicon::load(p, runs_dir, "--lexicon"))
        .transpose()?;
    let lex_cfg = match cfg
        .as_ref()
        .and_then(|c| c.cfg.lexicon.as_ref().map(|l| (c, l)))
    {
        Some((c, l)) => Some(crate::lexicon::load(
            &c.dir.join(&l.file),
            runs_dir,
            "config lexicon.file",
        )?),
        None => None,
    };
    if let (Some(f), Some(c)) = (&lex_flag, &lex_cfg)
        && f.lexicon.sha != c.lexicon.sha
    {
        ovr.push(SettingOverride {
            field: "lexicon".into(),
            config: c.lexicon.sha.clone(),
            flag: f.lexicon.sha.clone(),
        });
    }
    let lexicon = lex_flag.or(lex_cfg);
    let fields = NewFields {
        experience_window: Some(window),
        memory: Some(MemorySettings {
            read,
            write,
            notebook: stored,
            shown,
            filter,
        }),
        who,
        preset: preset_name,
        config: cfg.as_ref().map(|c| ConfigRef {
            file: c.name.clone(),
            sha256: c.sha256.clone(),
        }),
        overrides: ovr.clone(),
        lexicon: lexicon.as_ref().map(|l| LexiconRef {
            file: crate::lexicon::FILE.into(),
            sha256: l.lexicon.sha.clone(),
        }),
    };
    let store = cfg
        .as_ref()
        .and_then(|c| c.cfg.store.clone())
        .unwrap_or_default();
    Ok(Some((
        Resolved {
            mode,
            strict,
            facts,
            fields,
            config_copy: cfg.map(|c| c.raw),
            lexicon,
            store,
        },
        ovr,
    )))
}

/// Settings of a new run (`new`, `session`, `autoplay`).
pub fn resolve_new(flags: &Flags, inp: &Inputs, runs_dir: &Path) -> Result<Option<Resolved>> {
    Ok(resolve(flags, inp, runs_dir, Layer::default(), false)?.map(|r| r.0))
}

// ---------------------------------------------------------------- fork

pub struct ForkEdit<'a> {
    pub flags: &'a Flags,
    pub strict: bool,
    pub facts: Option<&'a str>,
    pub notebook: Option<&'a Path>,
}

/// Apply fork-time settings to the child's header: a fork may change memory, window and who, and may only
/// tighten strict and facts (mode is fixed). Returns the bytes to copy in, if `--config` or `--lexicon` was given
/// (a fork without its own lexicon keeps the parent's, whose file the caller copies).
pub fn apply_fork(h: &mut Header, e: &ForkEdit, runs_dir: &Path) -> Result<ForkCopies> {
    let cur = RunSettings::of(h);
    let fix = |what: String| anyhow::anyhow!("run fixes {what}; fork cannot change it");
    let parent_names = cur.facts.names();
    let base = Layer {
        mode: Some(h.mode),
        strict: Some(h.strict),
        facts: Some(parent_names.clone()),
        window: Some(cur.window),
        read: Some(if cur.read { OnOff::On } else { OnOff::Off }),
        write: Some(cur.write),
        notebook: cur
            .notebook_path(runs_dir)?
            .map(|p| p.to_string_lossy().into_owned()),
        shown: Some(cur.shown),
        filter: cur.filter.clone(),
        player_model: cur.who.as_ref().and_then(|w| w.player_model.clone()),
        writer_model: cur.who.as_ref().and_then(|w| w.writer_model.clone()),
    };
    let inp = Inputs {
        mode: None,
        strict: e.strict,
        facts: e.facts,
        notebook: e.notebook,
        notes_on: false,
        told_file: h.told_override.is_some(),
    };
    let Some((r, _)) = resolve(e.flags, &inp, runs_dir, base, e.notebook.is_some())? else {
        // only `--strict` / `--facts`
        if e.strict {
            h.strict = true;
        }
        if let Some(f) = e.facts.map(Facts::parse).transpose()? {
            if (f.told && !cur.facts.told) || (f.experience && !cur.facts.experience) {
                bail!(
                    "run fixes {}; fork can only tighten it",
                    describe_facts(&cur.facts)
                );
            }
            h.facts = Some(f.names());
        }
        if cur.fresh {
            crate::facts::check_new(
                h.strict,
                &Facts::recorded(h),
                h.told_override.is_some(),
                h.experience_window,
            )?;
        }
        return Ok(ForkCopies::default());
    };
    if r.mode != h.mode {
        return Err(fix(format!(
            "mode={}",
            if h.mode == Mode::Blind {
                "blind"
            } else {
                "assisted"
            }
        )));
    }
    if h.strict && !r.strict {
        return Err(fix("strict=true".into()));
    }
    if (r.facts.told && !cur.facts.told) || (r.facts.experience && !cur.facts.experience) {
        return Err(fix(describe_facts(&cur.facts)));
    }
    h.strict = r.strict;
    h.facts = Some(r.facts.names());
    let store = r.store;
    let f = r.fields;
    h.experience_window = f.experience_window;
    h.memory = f.memory;
    h.who = f.who.or_else(|| h.who.take());
    h.preset = f.preset.or_else(|| h.preset.take());
    if f.config.is_some() {
        h.config = f.config;
        h.overrides = f.overrides;
    }
    let lexicon = r.lexicon.map(|l| l.raw);
    if f.lexicon.is_some() {
        h.lexicon = f.lexicon;
    }
    if let Some(l) = &h.lexicon {
        crate::lexicon::check_notebook(&l.sha256, h.memory.as_ref(), runs_dir)?;
    }
    Ok(ForkCopies {
        config: r.config_copy,
        lexicon,
        store,
    })
}

/// The files a fork writes into the child besides the trace: its own, when its flags brought them.
#[derive(Default)]
pub struct ForkCopies {
    pub config: Option<Vec<u8>>,
    pub lexicon: Option<Vec<u8>>,
    /// The fork's own config's `[store]` keys, laid over the parent's row.
    pub store: StoreCfg,
}

// ---------------------------------------------------------------- data policy

/// The run's copy of its config, verified against the header's sha256; `None` for a run without a config.
fn run_config(dir: &Path, h: &Header) -> Result<Option<RunConfig>> {
    let Some(c) = &h.config else { return Ok(None) };
    let path = dir.join(CONFIG_COPY);
    let raw = std::fs::read(&path).with_context(|| {
        format!(
            "{}: the run records a config but {} is missing",
            dir.display(),
            path.display()
        )
    })?;
    let cfg = parse_config(&raw, &path.display().to_string())?;
    if config_sha(&cfg)? != c.sha256 {
        bail!(
            "{}: {CONFIG_COPY} does not match the sha256 recorded in the header",
            dir.display()
        );
    }
    Ok(Some(cfg))
}

/// `(step_deadline_secs, rebuild_secs)` of the run's config copy, with the defaults for a run without a config or
/// without those keys. A config copy that cannot be read counts as none: a daemon takes the defaults.
pub fn daemon_timing(dir: &Path) -> (u64, u64) {
    let st = header_of(dir)
        .and_then(|h| run_config(dir, &h).ok().flatten())
        .and_then(|c| c.store)
        .unwrap_or_default();
    (
        st.step_deadline_secs.unwrap_or(DEFAULT_STEP_DEADLINE_SECS),
        st.rebuild_secs.unwrap_or(DEFAULT_REBUILD_SECS),
    )
}

/// `(continue_until_budget, max_resumes)` of the run's config copy; `(true, default)` without a config or without the keys.
pub fn resume_settings(dir: &Path) -> Result<(bool, u64)> {
    let st = match header_of(dir) {
        Some(h) => run_config(dir, &h)?
            .and_then(|c| c.store)
            .unwrap_or_default(),
        None => StoreCfg::default(),
    };
    Ok((
        st.continue_until_budget
            .unwrap_or(DEFAULT_CONTINUE_UNTIL_BUDGET),
        st.max_resumes.unwrap_or(DEFAULT_MAX_RESUMES),
    ))
}

/// The `gruesight play` settings of the run's config copy that shape what the player is sent: the defaults without a config or without the keys.
pub struct PlaySettings {
    /// `help`, `system` or `every_turn`.
    pub told_placement: String,
    pub why: bool,
    pub history_steps: Option<usize>,
    /// The player sees the game's screen as a picture instead of the adapter's text.
    pub picture: bool,
}

pub fn play_settings(dir: &Path) -> Result<PlaySettings> {
    let st = match header_of(dir) {
        Some(h) => run_config(dir, &h)?
            .and_then(|c| c.store)
            .unwrap_or_default(),
        None => StoreCfg::default(),
    };
    Ok(PlaySettings {
        told_placement: st
            .told_placement
            .unwrap_or_else(|| DEFAULT_TOLD_PLACEMENT.into()),
        why: st.why.unwrap_or(DEFAULT_WHY),
        history_steps: st
            .history_steps
            .map(|n| usize::try_from(n).unwrap_or(usize::MAX)),
        picture: st.sees.as_deref().unwrap_or(DEFAULT_SEES) == "picture",
    })
}

/// Does the `[data_policy]` table allow training on `model`'s output? The full `provider/model` id decides (ignoring case), so `a/x` and `b/x` never
/// stand in for each other. Only a name that carries no provider, on either side (Claude Code reports `claude-haiku-5-5` for the key
/// `anthropic/claude-haiku-5-5`), is compared by its model part; when several keys fit, all must allow it.
fn may_train(table: &BTreeMap<String, DataPolicy>, model: &str) -> bool {
    if let Some((_, p)) = table.iter().find(|(k, _)| k.eq_ignore_ascii_case(model)) {
        return p.train;
    }
    let tail = |s: &str| {
        s.rsplit_once('/')
            .map_or(s, |(_, m)| m)
            .to_ascii_lowercase()
    };
    let want = tail(model);
    let mut fit = table
        .iter()
        .filter(|(k, _)| (!k.contains('/') || !model.contains('/')) && tail(k) == want)
        .peekable();
    fit.peek().is_some() && fit.all(|(_, p)| p.train)
}

/// `export-imitation`: a run recorded with a config may only be exported as training data when the config's
/// data_policy gives its player model `train = true`. Runs without a config are unchanged.
pub fn check_train(dir: &Path, h: &Header) -> Result<()> {
    let Some(cfg) = run_config(dir, h)? else {
        return Ok(());
    };
    let Some(model) = h.who.as_ref().and_then(|w| w.player_model.as_deref()) else {
        bail!(
            "{}: not exported: the run has a data_policy but records no player_model, so its train permission is unknown (default: train=false)",
            dir.display()
        );
    };
    if !may_train(&cfg.data_policy, model) {
        bail!(
            "{}: not exported: data_policy has train=false for {model} (the default when unlisted)",
            dir.display()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(extra: &str) -> Header {
        serde_json::from_str(&format!(
            r#"{{"protocol":"gruesight/1","game":"g","game_version":"1","git":null,"seed":0,"start":"s","settings":{{}},"tick_rate":60,"screen":{{"w":1,"h":1}},"mode":"assisted","hash_interval":30,"created":"t"{extra}}}"#
        ))
        .unwrap()
    }

    #[test]
    fn a_workspace_notebook_is_a_jsonl_file_of_an_experiment() {
        let ws = tempfile::tempdir().unwrap();
        let runs = tempfile::tempdir().unwrap();
        let ok = |p: &str| {
            confine_notebook(&ws.path().join(p), runs.path(), Some(ws.path()), "t").is_ok()
        };
        assert!(ok("experiments/g/e/notebooks/a.c1.jsonl"));
        for p in [
            "gruesight.db",
            "experiments/g/e/notebooks/a.db",
            "experiments/g/e/rejected.jsonl",
            "experiments/g/e/notebooks/sub/a.jsonl",
            "experiments/g/e/notebooks/../rejected.jsonl",
            "a.jsonl",
        ] {
            assert!(!ok(p), "{p}");
        }
        assert!(
            confine_notebook(
                &runs.path().join("notes.jsonl"),
                runs.path(),
                Some(ws.path()),
                "t"
            )
            .is_ok(),
            "the runs dir as before"
        );
        // a link in the notebook folder that leads to another file of the workspace is resolved first
        let nb = ws.path().join("experiments/g/e/notebooks");
        std::fs::create_dir_all(&nb).unwrap();
        std::fs::write(ws.path().join("gruesight.db"), "").unwrap();
        std::os::unix::fs::symlink(ws.path().join("gruesight.db"), nb.join("x.jsonl")).unwrap();
        assert!(!ok("experiments/g/e/notebooks/x.jsonl"));
    }

    #[test]
    fn a_policy_key_covers_its_own_provider_only() {
        let table = |s: &str| parse_config(s.as_bytes(), "t").unwrap().data_policy;
        let entry = |k: &str, train: bool| format!("[data_policy.\"{k}\"]\ntrain = {train}\n");
        let t = table(
            &[
                entry("a/x", true),
                entry("b/x", false),
                entry("b/y", true),
                entry("bare", true),
            ]
            .concat(),
        );
        for (model, want) in [
            ("a/x", true),
            ("A/X", true),
            ("b/x", false),
            ("c/x", false),
            ("x", false),
            ("y", true),
            ("any/bare", true),
            ("none", false),
        ] {
            assert_eq!(may_train(&t, model), want, "{model}");
        }
        let e = parse_config(b"[data_policy.\"a/x\"]\n[data_policy.\"A/x\"]\n", "t")
            .unwrap_err()
            .to_string();
        assert!(e.contains("twice"), "{e}");
    }

    #[test]
    fn an_old_header_gives_todays_view() {
        let h = header("");
        let s = RunSettings::of(&h);
        assert!(
            !s.fresh
                && !s.read
                && s.shown == DEFAULT_SHOWN
                && s.window == Window::Run
                && s.filter.is_none()
        );
        assert_eq!(
            s.facts,
            Facts::LEGACY,
            "no recorded facts: everything shown, no EXPERIENCE"
        );
        let v = View::of_run(&h, false, None).unwrap();
        assert!(!v.strict && v.facts == Facts::LEGACY);
        // a v1 call: `--facts` is a full override (even a looser one), `--strict` tightens, notes and notebook come from the flags
        let v = View::of_run(&h, true, Some("experience")).unwrap();
        assert!(
            v.strict
                && v.facts
                    == Facts {
                        told: false,
                        experience: true,
                        told_lines: true
                    }
        );
        let c = CallFlags {
            strict: false,
            facts: Some("told"),
            notes: true,
            notebook: Some(Path::new("nb.jsonl")),
            since_fork: true,
        };
        let p = s.call(Path::new("runs"), &c).unwrap();
        assert!(p.notes && p.since_fork && p.notebook.as_deref() == Some(Path::new("nb.jsonl")));
        // the header keeps no trace of any new field
        let back = serde_json::to_string(&TraceRecord::Header(h)).unwrap();
        for k in [
            "memory",
            "experience_window",
            "who",
            "preset",
            "config",
            "overrides",
        ] {
            assert!(!back.contains(&format!("\"{k}\"")), "{k}: {back}");
        }
    }

    #[test]
    fn a_run_with_new_fields_only_takes_tighter_calls() {
        let h = header(
            r#","facts":["experience"],"memory":{"read":"on","write":"off","notebook":"nb.jsonl","shown":3},"experience_window":"run""#,
        );
        let s = RunSettings::of(&h);
        assert!(s.fresh && s.read && s.shown == 3);
        assert!(
            s.view(false, Some("none")).is_ok(),
            "dropping a channel is tighter"
        );
        let e = s.view(false, Some("told")).unwrap_err().to_string();
        assert_eq!(e, "run fixes facts=experience; fork to change it");
        let c = |notes, nb: Option<&'static str>, since_fork| CallFlags {
            strict: false,
            facts: None,
            notes,
            notebook: nb.map(Path::new),
            since_fork,
        };
        let p = s
            .call(Path::new("/r"), &c(true, Some("/r/nb.jsonl"), true))
            .unwrap();
        assert!(p.notes && p.since_fork && p.notebook.as_deref() == Some(Path::new("/r/nb.jsonl")));
        assert!(
            s.call(Path::new("/r"), &c(false, Some("/r/other.jsonl"), false))
                .unwrap_err()
                .to_string()
                .starts_with("run fixes memory.notebook=nb.jsonl")
        );
        let off = RunSettings::of(&header(
            r#","memory":{"read":"off","write":"off","shown":5}"#,
        ));
        assert_eq!(
            off.call(Path::new("/r"), &c(true, None, false))
                .err()
                .map(|e| e.to_string())
                .as_deref(),
            Some("run fixes memory.read=off; fork to change it")
        );
    }

    #[test]
    fn the_config_hash_ignores_comments_and_order_but_not_values() {
        let a = parse_config(b"# a comment\nmode = \"blind\"\nstrict = false\n", "a").unwrap();
        let b = parse_config(b"strict = false   \nmode = \"blind\"\n", "b").unwrap();
        let c = parse_config(b"strict = true\nmode = \"blind\"\n", "c").unwrap();
        assert_eq!(config_sha(&a).unwrap(), config_sha(&b).unwrap());
        assert_ne!(config_sha(&a).unwrap(), config_sha(&c).unwrap());
        assert!(
            parse_config(b"bogus = 1\n", "x").is_err(),
            "unknown keys are errors"
        );
        // an older run's config may hold the two dropped limits: it still parses, and they still count in its hash
        let old = parse_config(
            b"[limits]\nnotes_shown = 4\nrecap_last_turns = 10\nexperience_window_flights = 6\n",
            "x",
        )
        .unwrap();
        assert!(serde_json::to_string(&old).unwrap().contains(
            r#""limits":{"notes_shown":4,"recap_last_turns":10,"experience_window_flights":6}"#
        ));
        assert_eq!(
            parse_config(b"[lexicon]\nfile = \"x\"\n", "x")
                .unwrap()
                .lexicon
                .unwrap()
                .file,
            "x"
        );
        assert!(parse_config(b"[lexicon]\nbogus = 1\n", "x").is_err());
    }

    #[test]
    fn store_settings_are_checked_and_a_config_without_them_hashes_as_before() {
        for bad in [
            "step_budget = 0",
            "turn_cap = 0",
            "note_limit = 0",
            "note_limit = 4001",
            "budget_shown = \"always\"",
            "transport = \"carrier_pigeon\"",
        ] {
            let e = parse_config(format!("[store]\n{bad}\n").as_bytes(), "x")
                .unwrap_err()
                .to_string();
            assert!(e.contains("store."), "{bad}: {e}");
        }
        assert!(parse_config(b"[store]\nnote_limit = 4000\n", "x").is_ok());
        assert!(parse_config(b"[store]\nstep_budget = 3\nturn_cap = 9\nnote_limit = 80\nbudget_shown = \"start\"\ntransport = \"mcp\"\n", "x").is_ok());
        assert!(
            parse_config(b"[store]\nbogus = 1\n", "x").is_err(),
            "unknown [store] keys are errors"
        );
        assert!(
            parse_config(
                b"[store]\nstep_budget = 3\ncontinue_until_budget = true\nmax_resumes = 5\n",
                "x"
            )
            .is_ok()
        );
        assert!(parse_config(b"[store]\nmax_resumes = 0\n", "x").is_err());
        for ok in ["help", "system", "every_turn"] {
            assert!(
                parse_config(
                    format!("[store]\ntold_placement = \"{ok}\"\n").as_bytes(),
                    "x"
                )
                .is_ok(),
                "{ok}"
            );
        }
        assert!(parse_config(b"[store]\ntold_placement = \"sometimes\"\n", "x").is_err());
        assert!(parse_config(b"[store]\nhistory_steps = 3\n", "x").is_ok());
        assert!(parse_config(b"[store]\nhistory_steps = 0\n", "x").is_err());
        let (h, g) = (
            StoreCfg {
                history_steps: Some(2),
                ..Default::default()
            },
            StoreCfg {
                history_steps: Some(5),
                ..Default::default()
            },
        );
        assert_eq!(
            (
                h.over(&StoreCfg::default()).history_steps,
                h.over(&g).history_steps,
                StoreCfg::default().over(&StoreCfg::default()).history_steps
            ),
            (Some(2), Some(5), None)
        );
        assert!(parse_config(b"[store]\nwhy = true\n", "x").is_ok());
        assert!(parse_config(b"[store]\nwhy = \"yes\"\n", "x").is_err());
        let (w, f) = (
            StoreCfg {
                why: Some(true),
                ..Default::default()
            },
            StoreCfg {
                why: Some(false),
                ..Default::default()
            },
        );
        assert_eq!(
            (
                w.over(&StoreCfg::default()).why,
                w.over(&f).why,
                StoreCfg::default().over(&f).why
            ),
            (Some(true), Some(false), Some(false))
        );
        let (a, b) = (
            StoreCfg {
                told_placement: Some("system".into()),
                ..Default::default()
            },
            StoreCfg {
                told_placement: Some("every_turn".into()),
                ..Default::default()
            },
        );
        assert_eq!(
            a.over(&StoreCfg::default()).told_placement.as_deref(),
            Some("system")
        );
        assert_eq!(a.over(&b).told_placement.as_deref(), Some("every_turn"));
        // transport_from_env: the variable first, then a role, else none
        assert_eq!(transport_of(Some("mcp"), false), "mcp");
        assert_eq!(transport_of(Some("api"), true), "tool_loop");
        assert_eq!(transport_of(None, true), "cli");
        assert_eq!(transport_of(Some("other"), true), "cli");
        assert_eq!(transport_of(None, false), "none");
        // no [store] table: nothing about it is serialised, so the sha is the one every earlier config had
        let cfg = parse_config(b"mode = \"blind\"\nstrict = false\n", "x").unwrap();
        assert!(cfg.store.is_none() && !serde_json::to_string(&cfg).unwrap().contains("store"));
        assert_eq!(
            config_sha(&cfg).unwrap(),
            "c28d363a9bb25c0733af9960b28c3b99c3e48604eacf8b94ea2cb901fc4596c2"
        );
    }

    #[test]
    fn check_config_defaults_match_runtime_paths() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("defaults.toml");
        std::fs::write(&path, "[store]\n").unwrap();
        let checked = check_config(&path).unwrap().store;

        let new_run = crate::store::runs::NewRun::default();
        let knobs = crate::player_text::Knobs::default();
        let (step_deadline_secs, rebuild_secs) = daemon_timing(dir.path());
        let (continue_until_budget, max_resumes) = resume_settings(dir.path()).unwrap();
        let play = play_settings(dir.path()).unwrap();

        assert_eq!(checked.note_limit, new_run.note_limit);
        assert_eq!(checked.note_limit, knobs.note_limit);
        assert_eq!(checked.budget_shown, new_run.budget_shown);
        assert_eq!(checked.budget_shown, knobs.budget_shown);
        assert_eq!(checked.claims_told, new_run.claims_told);
        assert_eq!(checked.claims_told, knobs.claims_told);
        assert_eq!(checked.step_deadline_secs, step_deadline_secs);
        assert_eq!(checked.rebuild_secs, rebuild_secs);
        assert_eq!(checked.continue_until_budget, continue_until_budget);
        assert_eq!(checked.max_resumes, max_resumes);
        assert_eq!(checked.told_placement, play.told_placement);
        assert_eq!(checked.why, play.why);
        assert_eq!(checked.sees == "picture", play.picture);
        assert_eq!(checked.history_steps, None);

        let schema = crate::store::SCHEMA_SQL;
        let note_limit_sql = format!(
            "note_limit    INTEGER NOT NULL DEFAULT {DEFAULT_NOTE_LIMIT} CHECK (note_limit > 0 AND note_limit <= {MAX_NOTE_LIMIT})"
        );
        let budget_shown_sql =
            format!("budget_shown  TEXT NOT NULL DEFAULT '{DEFAULT_BUDGET_SHOWN}'");
        assert!(schema.contains(&note_limit_sql), "{note_limit_sql}");
        assert!(schema.contains(&budget_shown_sql), "{budget_shown_sql}");
    }
}
