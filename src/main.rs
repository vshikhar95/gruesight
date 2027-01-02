//! The `gruesight` binary: the clap definitions of every subcommand and the dispatch to the module that does the work.
//! The player's step language lives in `command`; this file may depend on every module and nothing depends on it.

mod adapter;
mod agent;
mod api;
mod autoplay;
mod bundle;
mod check;
mod command;
mod config;
mod connector;
mod counterfactual;
mod daemon;
mod deadline;
mod doctor;
mod dump;
mod experience;
mod facts;
mod fork;
mod imitation;
mod import;
mod init_js;
mod judge;
mod leakcheck;
mod lexicon;
mod lint;
mod llm;
mod mcp;
mod movecheck;
mod notebook;
mod outcome;
mod overlay;
mod perfetto;
mod pin;
mod play;
mod player;
mod player_text;
mod project;
mod prompt;
mod protocol;
mod provenance;
mod recap;
mod record;
mod remind;
mod render;
mod resolved;
mod run;
mod run_store;
mod score;
mod settings;
mod store;
mod stress;
mod surface;
mod turns;
mod until;
mod view;
mod workspace;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use command::{Command, Flow, Show, TIME_NOTE, exec, run_line, run_line_st};
use config::Game;
use protocol::Mode;
use run::Run;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

#[derive(Parser)]
#[command(
    version,
    about = "Text-first play harness: play games as text, record replayable traces",
    after_help = TIME_NOTE
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(clap::Args)]
struct NewArgs {
    /// Game directory containing gruesight.toml.
    game: PathBuf,
    #[arg(long, default_value_t = 0)]
    seed: u32,
    /// Start point (default: the adapter's first).
    #[arg(long)]
    start: Option<String>,
    /// Perception mode (default: blind).
    #[arg(long, value_enum)]
    mode: Option<Mode>,
    /// Pin to a dirty game tree by copying it into the run (default: refuse).
    #[arg(long)]
    allow_dirty: bool,
    /// Show the agent only content read or derived from the game: no authored lines, fields or
    /// hints. Recorded in the header; every later `act` on the run is strict too.
    #[arg(long)]
    strict: bool,
    /// Fact channels shown to the agent: `told`, `experience`, a comma list, or `none` (default: told only
    /// in assisted without --strict, experience always). Recorded in the header.
    #[arg(long)]
    facts: Option<String>,
    /// Replace the adapter's `told:` hints with this file's lines (one hint per line): an A/B control, such
    /// as a deliberately wrong hint. Recorded in the header (`told_override`, with the file's sha256).
    #[arg(long)]
    told_file: Option<PathBuf>,
    #[command(flatten)]
    notes: NotesArgs,
    #[command(flatten)]
    settings: settings::Flags,
}

/// The notebook: `--notes` only decides whether NOTES are shown and whether
/// the note commands are offered; writing is never prompted.
#[derive(clap::Args, Clone)]
struct NotesArgs {
    /// Show the notebook: `--notes=planner`, `--notes=both`, or bare `--notes` (= both). Default off.
    #[arg(long, value_enum, num_args = 0..=1, require_equals = true, default_missing_value = "both", default_value_t = notebook::Notes::Off)]
    notes: notebook::Notes,
    /// Another notebook file: an arm namespace for A/B runs (default `<runs_dir>/notebook.jsonl`).
    #[arg(long)]
    notebook: Option<PathBuf>,
}

#[derive(clap::Args)]
struct AutoplayArgs {
    /// A game directory (starts a new run, like `new`) or a run directory (resumes it).
    target: PathBuf,
    #[arg(long, default_value_t = 0)]
    seed: u32,
    #[arg(long)]
    start: Option<String>,
    /// Perception mode (default: blind).
    #[arg(long, value_enum)]
    mode: Option<Mode>,
    #[arg(long)]
    strict: bool,
    #[arg(long)]
    allow_dirty: bool,
    /// Policy plugin, configured as [policies.NAME] in gruesight.toml.
    #[arg(long)]
    policy: String,
    /// Planner plugin, configured as [planners.NAME].
    #[arg(long)]
    planner: Option<String>,
    /// Decision cadence in game time (0.25s, 250ms, bare seconds). Default: `[autoplay] interval`
    /// in gruesight.toml, else 0.25s.
    #[arg(long, value_parser = autoplay::parse_secs)]
    interval: Option<f64>,
    /// How stale the policy's observation is (clamped below the interval). Default: `[autoplay]
    /// reaction`, else 0.2s.
    #[arg(long, value_parser = autoplay::parse_secs)]
    reaction: Option<f64>,
    /// Observation deltas kept for the policy.
    #[arg(long, default_value_t = 8)]
    window: usize,
    /// Call the planner when the deltas since its last call exceed this many estimated tokens
    /// (and --planner-min-gap has passed).
    #[arg(long, default_value_t = 6000)]
    summarize_at: usize,
    #[arg(long, value_enum, value_delimiter = ',', default_values = ["scene", "objective", "stuck"])]
    planner_on: Vec<autoplay::Trigger>,
    /// Also call the planner this often (0 = never).
    #[arg(long, default_value = "5s", value_parser = autoplay::parse_secs)]
    planner_every: f64,
    /// Game time after any planner call during which the `summarize` and `every` triggers are
    /// suppressed; `scene`, `objective` and `stuck` always fire.
    #[arg(long, default_value = "3s", value_parser = autoplay::parse_secs)]
    planner_min_gap: f64,
    /// Game time to play.
    #[arg(long, default_value = "60s", value_parser = autoplay::parse_secs)]
    max_time: f64,
    /// What the policy decides: one yes/no per button ("hold it for the next interval?"), or one
    /// action from the closed enum (`none`, `keep`, buttons, combos).
    #[arg(long, value_enum, default_value_t = autoplay::Space::Buttons)]
    action_space: autoplay::Space,
    /// Buttons the policy may not hold in `--action-space buttons` (comma-separated, from `hello.buttons`).
    #[arg(long, value_delimiter = ',')]
    exclude_buttons: Vec<String>,
    /// Keep `start`, `select`, `pause` and `menu` in the buttons-mode allowed list (masked by default,
    /// so a policy cannot get stuck in a pause menu).
    #[arg(long)]
    allow_menu_buttons: bool,
    /// Largest button combination in the combos action enum.
    #[arg(long, default_value_t = 2)]
    combo: usize,
    /// Keep up to 500 characters of an invalid policy reply in the trace (`decision.invalid_raw`).
    /// Off by default: the reply may contain the model's reasoning text, so only its length is kept.
    #[arg(long)]
    keep_invalid_raw: bool,
    /// Game directory when resuming a run elsewhere.
    #[arg(long)]
    game: Option<PathBuf>,
    /// TOML file with extra [policies.*], [planners.*], [judges.*] merged with the game's
    /// (default: env GRUESIGHT_PLUGINS). A name defined in both is an error.
    #[arg(long)]
    plugins: Option<PathBuf>,
    /// Fact channels shown to the policy (see `new --facts`); recorded in the invocation's config segment.
    #[arg(long)]
    facts: Option<String>,
    #[command(flatten)]
    notes: NotesArgs,
    #[command(flatten)]
    settings: settings::Flags,
    /// While dialogue is open (controls locked, or a dialogue box on screen) the harness presses BUTTON like
    /// `tap` (paced: it waits for each page, presses once, releases) instead of asking the policy, and stops
    /// at choices. Bare `--auto-advance` picks confirm, interact, jump or shoot, whichever the game has.
    /// Off by default; recorded in the header and config segments; those presses are not decisions.
    #[arg(long, num_args = 0..=1, default_missing_value = "auto", value_name = "BUTTON")]
    auto_advance: Option<String>,
}

#[derive(Subcommand)]
enum ConfigCmd {
    /// Validate a run config file and print its normalized sha256 and effective `[store]` settings.
    Check {
        /// Path to the TOML run config file.
        file: PathBuf,
        /// Print validation result and effective `[store]` defaults as JSON.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum WorkspaceCmd {
    /// Create or check `$GRUESIGHT_WORKSPACE/gruesight.db`, and nothing else.
    Init,
    /// List the open runs whose directory has no matching `run.id` (a crash between creating a run's row and its
    /// first projection leaves one). Reads only, unless `--close-orphans`.
    Check {
        /// A runs folder to look in (`<folder>/<run name>`); repeat for several games. Without GRUESIGHT_WORKSPACE the
        /// single folder is the workspace too.
        #[arg(long, required = true)]
        runs: Vec<PathBuf>,
        /// Close each orphan `closed_by_harness` (skipping any run another process holds).
        #[arg(long)]
        close_orphans: bool,
    },
    /// Bring `$GRUESIGHT_WORKSPACE/gruesight.db` to this build's schema version (a copy of the old one is kept beside it).
    /// Refused while a run is being played or an experiment is not sealed.
    Migrate {
        /// Migrate although some experiments are not sealed: their pinned binary cannot continue them afterwards.
        #[arg(long)]
        allow_unsealed: bool,
    },
}

/// The options `save-note` and `replace-note` share.
#[derive(clap::Args)]
struct NoteOpts {
    /// The run directory (default: env GRUESIGHT_RUN).
    #[arg(long)]
    run: Option<PathBuf>,
    /// Who is writing: `agent` (default), `planner` or `human`.
    #[arg(long, default_value = "agent", value_parser = ["agent", "planner", "human"])]
    by: String,
    #[arg(long)]
    game: Option<PathBuf>,
    /// Another notebook file (an arm namespace).
    #[arg(long)]
    notebook: Option<PathBuf>,
    /// Write the call's outcome as one JSON object to this file; for connectors.
    #[arg(long, hide = true)]
    envelope: Option<PathBuf>,
    /// Stamp the entry with this source id (a slug of at most 64 letters, digits, `-`, `_`) instead of the one
    /// derived from `memory.write`. The source is the harness's to set, never the player's: an operator or a harness
    /// that runs a note method passes it here, or sets env GRUESIGHT_NOTE_SOURCE (no role only; the flag wins over it).
    /// A player role may not pass the flag, and under a player role the environment is NOT read: a player at a shell
    /// gets the source derived from `memory.write`. The MCP connector reads the variable once at start-up and hands
    /// it to this command on an internal option. THE LIMIT: on the shell transport a player controls its own process
    /// environment (it can set GRUESIGHT_TRANSPORT or unset GRUESIGHT_ROLE), so the note source is protected there
    /// against accident only; experiments use the MCP transport, where the connector pins it.
    #[arg(long)]
    source: Option<String>,
    /// Internal: the connector's pinned note source (accepted only under a player role on a tool transport).
    #[arg(long, hide = true)]
    mcp_source: Option<String>,
}

#[derive(Subcommand)]
#[allow(clippy::large_enum_variant)] // parsed once; boxing would touch every arm
enum Cmd {
    /// For launchers: fill `tool_names_seen` (and extra `client` fields) in a surface.json.
    #[command(hide = true)]
    SurfaceFill {
        file: PathBuf,
        #[arg(long)]
        tool_names_seen: String,
        #[arg(long)]
        source: Option<String>,
        #[arg(long)]
        client_json: Option<String>,
    },
    /// Say what this machine has and lacks for playing runs, AI players and each game, and how to fix it. Changes nothing;
    /// exits 1 when a required part is missing.
    Doctor(doctor::DoctorArgs),
    /// Install the Node.js adapter starter in a game directory.
    InitJs {
        game: PathBuf,
        /// Include the playable Signal Crossing game and its completed adapter.
        #[arg(long)]
        example: bool,
    },
    /// Replay a run and score a game event as an objective. Prints one JSON result.
    Score {
        run: PathBuf,
        /// Game or standard event kind, optionally filtered as kind[key=value]. Default: the run's own `[store] goal`.
        #[arg(long)]
        goal: Option<String>,
        /// Intermediate milestone to count between planner calls (same grammar as goal).
        #[arg(long)]
        progress: Option<String>,
        /// Count events within this many game ticks from the start or fork (inclusive). Default, when --goal is the run's own: its `[store] tick_budget`.
        #[arg(long)]
        budget_ticks: Option<u64>,
        #[arg(long)]
        game: Option<PathBuf>,
    },
    /// Serve this run's player tools (step, look, help, and the note tools with --notebook) as a stdio MCP server.
    Mcp(mcp::McpArgs),
    /// Print the nested timeouts of a run: the connector's wait, and the client's tool timeout in ms (for `MCP_TOOL_TIMEOUT`).
    #[command(hide = true)]
    McpTimeouts {
        run: PathBuf,
        /// `{step_deadline_secs, rebuild_secs, connector_wait_secs, client_tool_timeout_ms}` instead of the bare milliseconds.
        #[arg(long)]
        json: bool,
    },
    /// For an outside launcher of a player: the player stopped; print the "keep playing" message while its run is not over, else nothing. After `[store] max_resumes` messages in a row with no step between them it closes the run `player_stuck`.
    #[command(hide = true)]
    ResumePrompt {
        run: PathBuf,
        /// Print it as a Stop hook's answer (Claude Code, Codex).
        #[arg(long)]
        hook: bool,
    },
    /// Print the filled player prompts (templates compiled in): relay-0 is today's relay prompt, player-1 the spec template.
    #[command(hide = true)]
    Prompt(prompt::PromptArgs),
    /// An LLM plays one run through a tool loop (see PROTOCOL.md).
    Play(play::PlayArgs),
    /// Start a run and read commands from stdin (EOF detaches, `quit` closes the run).
    Session {
        #[command(flatten)]
        new: NewArgs,
        /// Who is playing, for the record: `person`, `script` or `model:<id>` (default: unknown).
        #[arg(long = "as", value_name = "WHO")]
        who: Option<record::Declared>,
    },
    /// Start a run, print it and its first perception, and detach (continue with `act`).
    New(NewArgs),
    /// Resume a run by replaying it, apply one command, print the result, detach.
    Act {
        /// The run directory (default: env GRUESIGHT_RUN; if the first word is not a run dir and the env is set, it is the command's first word).
        run: Option<PathBuf>,
        /// Game directory (default: nearest ancestor of the run with gruesight.toml).
        #[arg(long)]
        game: Option<PathBuf>,
        /// Strict output for this call even if the run is not strict (see `new --strict`).
        #[arg(long)]
        strict: bool,
        /// Fact channels for this call (see `new --facts`); default: the run's recorded ones.
        #[arg(long)]
        facts: Option<String>,
        #[command(flatten)]
        notes: NotesArgs,
        /// EXPERIENCE lines use only this fork's own flights (takeoff after the fork tick). Perception otherwise unchanged.
        #[arg(long)]
        experience_since_fork: bool,
        /// Who is calling, for the record: `person`, `script` or `model:<id>` (default: unknown).
        #[arg(long = "as", value_name = "WHO")]
        who: Option<record::Declared>,
        /// Write the call's outcome (ran, of, ticks, error code) as one JSON object to this file; for connectors.
        #[arg(long, hide = true)]
        envelope: Option<PathBuf>,
        /// Fail with `daemon_unavailable` instead of replaying when no daemon answers; for connectors.
        #[arg(long, hide = true)]
        require_daemon: bool,
        /// The command, e.g. `hold right 30`.
        #[arg(num_args = 0.., trailing_var_arg = true)]
        command: Vec<String>,
    },
    /// Close a run from outside its engine (the harness's end of a run). `quit` is for playtests only.
    #[command(hide = true)]
    Close {
        run: PathBuf,
        /// Why: `turn_cap`, `closed_by_harness` or `quit`.
        #[arg(long)]
        reason: String,
        /// Game directory (default: nearest ancestor of the run with gruesight.toml).
        #[arg(long)]
        game: Option<PathBuf>,
    },
    /// Cut a run at a tick into a new open run (header copied plus `parent`, inputs, events and
    /// hashes up to the tick); continue it with `act` or `autoplay`.
    Fork {
        run: PathBuf,
        /// Tick to cut at (0 = just the opening).
        #[arg(long)]
        at: u64,
        /// New run directory (default: next to the parent, `<parent>-fork<tick>`).
        #[arg(long)]
        out: Option<PathBuf>,
        /// Game directory (default: nearest ancestor of the run with gruesight.toml).
        #[arg(long)]
        game: Option<PathBuf>,
        /// Tighten: the child is strict (a fork cannot loosen it).
        #[arg(long)]
        strict: bool,
        /// Tighten: fact channels, a subset of the parent's (see `new --facts`).
        #[arg(long)]
        facts: Option<String>,
        /// Notebook file the child reads (memory.notebook).
        #[arg(long)]
        notebook: Option<PathBuf>,
        #[command(flatten)]
        settings: settings::Flags,
    },
    /// Write a plain-text note for later runs. You write only the text; gruesight records the run, the moment, the place and the last events.
    /// Refused unless the run was started with notes on (`--preset learn-free`, or `memory.write` in its config).
    SaveNote {
        /// What you learned, in plain text.
        text: String,
        #[command(flatten)]
        opts: NoteOpts,
    },
    /// Replace an earlier note with a corrected one.
    ReplaceNote {
        /// The id shown with the note.
        id: String,
        /// What it should say, in plain text.
        text: String,
        #[command(flatten)]
        opts: NoteOpts,
    },
    /// List the game's notebook (latest entry wins), with each note's status tag.
    ListNotes {
        /// Game directory (default: the run's game).
        #[arg(long)]
        game: Option<PathBuf>,
        /// Read as this run would (default: env GRUESIGHT_RUN; its provenance filter and build; blind and strict hide told and human notes).
        #[arg(long)]
        run: Option<PathBuf>,
        #[arg(long)]
        json: bool,
        /// Include superseded and retracted entries.
        #[arg(long)]
        all: bool,
        #[arg(long)]
        notebook: Option<PathBuf>,
        /// Check the claims of notes made before 2026-12-30 against its evidence run and warn on contradictions and unreadable lines.
        #[arg(long)]
        check: bool,
    },
    /// Play a game with a policy plugin deciding every --interval of game time (and an optional
    /// planner setting the goal); records decisions and goals in the trace, then detaches.
    Autoplay(AutoplayArgs),
    /// Write (observation, goal, action) training pairs from autoplay or act runs as JSONL.
    ExportImitation {
        #[arg(required = true)]
        runs: Vec<PathBuf>,
        /// Output directory: examples.jsonl and manifest.json.
        #[arg(long)]
        out: PathBuf,
        /// Observation mode (default: each run's own).
        #[arg(long, value_enum)]
        mode: Option<Mode>,
        /// Also export autoplay decisions whose policy output was invalid or errored.
        #[arg(long)]
        include_invalid: bool,
        /// Game directory (default: nearest ancestor of each run with gruesight.toml).
        #[arg(long)]
        game: Option<PathBuf>,
    },
    /// Set up a real game from `adapters/<game>/`: upstream at its pinned commit plus our files.
    Adapter {
        #[command(subcommand)]
        cmd: overlay::AdapterCmd,
    },
    /// Inspect or prune the snapshot cache of pinned game commits.
    Cache {
        #[command(subcommand)]
        cmd: pin::CacheCmd,
    },
    /// Bring a legacy run directory (no `run.id`, recorded before the run store) into the store: it is verified by
    /// replay, stored as one step per input, and written as a NEW run directory. The legacy directory is never changed.
    /// A legacy run that is a fork child is imported as a plain run (no parent link). One legacy run is one stored run:
    /// a second import is refused. An import interrupted after the run was stored is completed by running the same
    /// command again (or with `--out <a parent>/<the stored directory name>` to restore a lost directory elsewhere).
    #[command(hide = true)]
    Import {
        /// The legacy run directory.
        dir: PathBuf,
        /// New run directory (default: `<dir>-imported` beside it).
        #[arg(long)]
        out: Option<PathBuf>,
        /// Game directory (default: nearest ancestor of the run with gruesight.toml).
        #[arg(long)]
        game: Option<PathBuf>,
    },
    /// Print a closed run's counts (steps, ticks, deaths, episodes) and its `run_sha256`, from the run store.
    /// Refuses a run that is still open. The output is JSON.
    #[command(hide = true)]
    RunCounts {
        /// The run id (32 hex characters; the workspace is `GRUESIGHT_WORKSPACE`), or the run's directory (its
        /// workspace is resolved as for `act`).
        run: String,
        /// Accepted for scripts; JSON is the only format.
        #[arg(long)]
        json: bool,
    },
    /// Write a run from the run store as files (header.json, inputs.jsonl, trace.jsonl, hashes.jsonl, steps.jsonl, then who played and what they saw; see export.json)
    /// and print `run_sha256`. Refuses a target inside a git work tree or one that already holds an export.
    Export {
        /// The run id (32 hex characters; the workspace is `GRUESIGHT_WORKSPACE`), or the run's directory.
        run: String,
        /// The folder to write into (created if missing).
        out: PathBuf,
    },
    /// Print the sha256 of the embedded workspace schema (the freeze pin set records it).
    #[command(hide = true)]
    SchemaSha,
    /// Workspace commands.
    Workspace {
        #[command(subcommand)]
        cmd: WorkspaceCmd,
    },
    /// Store what the models of a run said and did (its model turns) in the workspace database, from the files the players left.
    #[command(hide = true)]
    Turns {
        #[command(subcommand)]
        cmd: turns::Cmd,
    },
    /// The notes of a notebook in the workspace database (the notebook file is written from it).
    Notebook {
        #[command(subcommand)]
        cmd: notebook::NotebookCmd,
    },
    /// Optional background adapter per run: makes `act` fast (no replay).
    Daemon {
        #[command(subcommand)]
        cmd: daemon::Cmd,
    },
    /// Count what a disguised run (`--lexicon`) leaked: each `from`, each `forbid`, the game id and
    /// the game directory's name in `<run>/private/view.log` (and `--also` files). Counts only; exits 1 on any hit.
    #[command(hide = true)]
    LeakCheck(leakcheck::Args),
    /// Read-only account of a session for the reflect writer: deaths, or `--last-turns N` acts
    /// with their regenerated observations.
    #[command(hide = true)]
    Recap(recap::Args),
    /// Write a static HTML page for a run or a game into a cache folder and open it (read-only; takes no run settings).
    View(view::Args),
    /// Replay a run against a fresh adapter and verify every recorded hash.
    Replay {
        run: PathBuf,
        #[arg(long)]
        game: Option<PathBuf>,
        /// Replay on the live working tree instead of the run's pinned commit; a divergence is a
        /// REGRESSION (exit 1).
        #[arg(long)]
        against_head: bool,
        /// Also replay twice in fresh processes and compare their state dumps at the end of the
        /// run (needs capability `state_dump`); a mismatch does this automatically.
        #[arg(long)]
        diff: bool,
    },
    /// Project a run into a Markdown document for one purpose (stdout).
    Project {
        run: PathBuf,
        #[arg(value_enum)]
        projection: project::Projection,
        #[arg(long, default_value_t = 0)]
        from_tick: u64,
        #[arg(long)]
        to_tick: Option<u64>,
        #[arg(long, value_enum, default_value_t = project::Detail::Short)]
        detail: project::Detail,
        #[arg(long)]
        game: Option<PathBuf>,
    },
    /// Run the generic checks (oracles); writes <run-dir>/checks.json and check_failed events.
    /// Exits 1 if any check fails.
    Check {
        run: PathBuf,
        /// Run only these checks (repeatable).
        #[arg(long)]
        only: Vec<String>,
        /// Instead: replay a tick range (`A..B`, default every attempt→success/fail bracket) with
        /// no input and diff against the recorded input; writes <run-dir>/counterfactual.json.
        #[arg(long, value_name = "A..B", num_args = 0..=1, default_missing_value = "")]
        counterfactual: Option<String>,
        #[arg(long)]
        game: Option<PathBuf>,
    },
    /// Collect a tick range of a run (trace slice, perception, layout, findings, frames, audio,
    /// video) into <run>/bundles/<from>-<to>/ with a manifest.json; prints that directory.
    Bundle {
        run: PathBuf,
        /// Tick range `FROM-TO`.
        range: String,
        /// Render a frame every N ticks.
        #[arg(long, value_name = "N", conflicts_with = "frames_at_events")]
        frames_every: Option<u64>,
        /// Render frames at FROM, TO and every standard event.
        #[arg(long)]
        frames_at_events: bool,
        /// Render the range's audio (needs `[renderer] audio`).
        #[arg(long)]
        audio: bool,
        /// Make video.mp4 with ffmpeg (frames every N, default 2; audio if a renderer has it).
        #[arg(long)]
        video: bool,
        #[arg(long)]
        game: Option<PathBuf>,
    },
    /// Have a judge plugin review one aspect (rubric) of a run, k times; writes
    /// <run>/reviews/<aspect>/ (input folder, <judge>-<i>.json, <judge>-summary.json). Exits 1 if any review failed.
    Judge {
        run: PathBuf,
        /// Rubric aspect, e.g. story-dialogue.
        #[arg(long)]
        aspect: String,
        /// A judge configured as [judges.NAME] in gruesight.toml.
        #[arg(long)]
        judge: String,
        /// Tick range `FROM-TO` (default: the whole run).
        #[arg(long)]
        range: Option<String>,
        /// How many independent reviews to take.
        #[arg(long, default_value_t = 1)]
        k: usize,
        #[arg(long)]
        game: Option<PathBuf>,
        /// Extra [judges.*] (and other plugin tables) file; default env GRUESIGHT_PLUGINS.
        #[arg(long)]
        plugins: Option<PathBuf>,
    },
    /// Markdown table of every review under <run>/reviews/ (stdout).
    ReviewReport { run: PathBuf },
    /// Merge an AI agent's OpenTelemetry metadata (Collector `file` exporter JSON) into <run>/agent.jsonl.
    /// Prompt text, reply text (unless --keep-replies), thinking and tool output are never stored.
    #[command(hide = true)]
    AgentIngest {
        run: PathBuf,
        /// Collector output files (newline-delimited OTLP JSON logs).
        #[arg(long, required = true, num_args = 1..)]
        otel: Vec<PathBuf>,
        /// Extra agent session ids to keep (repeatable).
        #[arg(long)]
        session: Vec<String>,
        /// Keep the agent's visible reply text, truncated to 2000 chars (needs OTEL_LOG_ASSISTANT_RESPONSES=1).
        #[arg(long)]
        keep_replies: bool,
    },
    /// Write <run-dir>/perfetto.json (Chrome trace JSON) for ui.perfetto.dev.
    ExportPerfetto { run: PathBuf },
    /// Check an adapter without making a run: hello, reset, scripted steps, every payload and rule,
    /// and a second process to compare hashes (determinism, split-invariance). Exits 1 on any failure.
    ///
    /// With --stress, instead run a determinism stress test: three fresh processes get the same
    /// seeded random input (random button subsets, 1..=8 frames per step) for --ticks ticks; P1
    /// steps plainly, P2 splits every step into random sub-steps, P3 calls perceive (and layout)
    /// before every step. state_hash is compared at every step boundary; the first divergence is
    /// reported with the processes that disagree, the last inputs and the differing state_dump
    /// keys. Catches impure observation and process-dependent state (ids, addresses) that the
    /// short scripted session misses.
    ///
    /// With --probes, instead run fixed edge cases, each in a fresh process and bounded by a timeout:
    /// a step of 0 frames, the longest step a play command can ask, every button held at once then
    /// released, a second reset, and quit with buttons held and after a refused step.
    Lint {
        /// Game directory containing gruesight.toml.
        game: PathBuf,
        /// Run the randomized three-process determinism stress test instead of the scripted checks.
        #[arg(long)]
        stress: bool,
        /// Run the edge-case probes instead of the scripted checks.
        #[arg(long, conflicts_with = "stress")]
        probes: bool,
        /// Ticks to run with --stress.
        #[arg(long, default_value_t = 3000, requires = "stress")]
        ticks: u64,
        /// Seed for the random input (and the reset seed) with --stress.
        #[arg(long, default_value_t = 0, requires = "stress")]
        seed: u32,
    },
    /// Validate a run config file.
    Config {
        #[command(subcommand)]
        cmd: ConfigCmd,
    },
    /// Print this binary's version, build git sha, and workspace schema identity.
    Version {
        /// Print as JSON (`version`, `core_sha`, `schema_version`, `schema_sha`).
        #[arg(long)]
        json: bool,
    },
    /// Write the JSON Schema of the adapter contract and run files.
    #[command(hide = true)]
    Schema {
        #[arg(default_value = "schema")]
        dir: PathBuf,
    },
}

fn main() {
    if let Err(e) =
        check_notes_spelling(&std::env::args().collect::<Vec<_>>()).and_then(|()| run(Cli::parse()))
    {
        eprintln!("{}", lexicon::player_text(&outcome::main_error(&e)));
        std::process::exit(if e.is::<settings::NotInRole>() {
            2
        } else if e.is::<store::counts::RunOpen>() {
            store::counts::RUN_OPEN_EXIT
        } else {
            1
        });
    }
}

fn run(mut cli: Cli) -> Result<()> {
    let abs = |p: &mut Option<PathBuf>| -> Result<()> {
        if let Some(q) = p.as_mut() {
            *q = settings::absolute_notebook(q)?;
        }
        Ok(())
    };
    match &mut cli.cmd {
        Cmd::Act { notes, .. } => abs(&mut notes.notebook)?,
        Cmd::SaveNote {
            opts: NoteOpts { notebook, .. },
            ..
        }
        | Cmd::ReplaceNote {
            opts: NoteOpts { notebook, .. },
            ..
        }
        | Cmd::ListNotes { notebook, .. }
        | Cmd::Fork { notebook, .. } => abs(notebook)?,
        _ => {}
    }
    match cli.cmd {
        Cmd::Doctor(a) => doctor::run(&a),
        Cmd::InitJs { game, example } => init_js::install(&game, example),
        Cmd::Score {
            run,
            goal,
            progress,
            budget_ticks,
            game,
        } => score::run(
            &run,
            game.as_deref(),
            goal.as_deref(),
            progress.as_deref(),
            budget_ticks,
        ),
        Cmd::Session { new, who } => session(new, who),
        // the one place the process environment is written: single-threaded here, before any client or runtime
        Cmd::Play(a) => {
            player::reject_stale_role_env()?;
            player::pin_process_env(&a.bind.role, "api");
            play::run(a)
        }
        Cmd::Mcp(a) => {
            player::reject_stale_role_env()?;
            player::pin_process_env(&a.bind.role, "mcp");
            mcp::serve(std::env::current_exe()?, a)
        }
        Cmd::McpTimeouts { run, json } => mcp::print_timeouts(&run, json),
        Cmd::Prompt(a) => prompt::run(a),
        Cmd::ResumePrompt { run, hook } => remind::print(&run, hook),
        Cmd::SurfaceFill {
            file,
            tool_names_seen,
            source,
            client_json,
        } => surface::fill(
            &file,
            &tool_names_seen,
            source.as_deref(),
            client_json.as_deref(),
        ),
        Cmd::New(a) => {
            let game = Game::load(&a.game)?;
            let mut run = create(&a)?;
            let mut out = std::io::stdout().lock();
            let mut out = lexicon::tee(&mut out);
            let show = Show {
                view: facts::View::new(run.header.strict, facts::Facts::of(&run.header)),
                notes: notes_reader(&game, &run.header, &a.notes),
                exp_since_fork: settings::RunSettings::of(&run.header).window
                    == protocol::Window::Fork,
                lex: lexicon::current(),
            };
            exec(
                &mut run,
                Command::Look { json: false },
                &mut out,
                &show,
                true,
                0,
            )?;
            run.finish(false)
        }
        Cmd::Act {
            run,
            game,
            strict,
            facts,
            notes,
            experience_since_fork,
            who,
            envelope,
            require_daemon,
            command,
        } => {
            let (run, words) = resolve_run(run, command)?;
            settings::reject_trailing_flags(&words)?;
            act(
                &run,
                game.as_deref(),
                &words.join(" "),
                strict,
                facts,
                &notes,
                experience_since_fork,
                who,
                envelope.as_deref(),
                require_daemon,
            )?;
            turns::ingest_own(&run);
            Ok(())
        }
        Cmd::Close { run, reason, game } => {
            let reason = reason
                .parse::<store::runs::EndReason>()
                .context("--reason")?;
            // A daemon that serves the run closes it itself (it holds the engine and the lock); only without one does
            // this command take the lock, so a relay can close a run a daemon is serving.
            match daemon::close(&run, game.as_deref(), reason) {
                Some(r) => r,
                None => workspace::close_command(&run, game.as_deref(), reason),
            }?;
            turns::ingest_own(&run);
            Ok(())
        }
        Cmd::Fork {
            run,
            at,
            out,
            game,
            strict,
            facts,
            notebook,
            settings,
        } => {
            let edit = settings::ForkEdit {
                flags: &settings,
                strict,
                facts: facts.as_deref(),
                notebook: notebook.as_deref(),
            };
            let dir = fork::fork(&run, at, out.as_deref(), game.as_deref(), Some(&edit))?;
            println!("run {}", dir.display());
            if let Some(h) =
                settings::header_of(&dir).filter(|h| settings::RunSettings::of(h).fresh)
            {
                println!("{}", settings::line(&h));
            }
            println!(
                "forked {} at tick {at}; continue with: gruesight act {} <command>",
                run.display(),
                dir.display()
            );
            Ok(())
        }
        Cmd::SaveNote { text, opts } => write_note("save_note", None, &text, opts),
        Cmd::ReplaceNote { id, text, opts } => write_note("replace_note", Some(&id), &text, opts),
        Cmd::ListNotes {
            game,
            run,
            json,
            all,
            notebook,
            check,
        } => notebook::notes(
            game.as_deref(),
            run.or_else(env_run).as_deref(),
            json,
            all,
            notebook.as_deref(),
            check,
        ),
        Cmd::Autoplay(a) => autoplay_cmd(a),
        Cmd::Recap(a) => recap::run(&a),
        Cmd::View(a) => view::run(&a),
        Cmd::LeakCheck(a) => leakcheck::run(&a),
        Cmd::ExportImitation {
            runs,
            out,
            mode,
            include_invalid,
            game,
        } => imitation::export(&runs, &out, mode, include_invalid, game.as_deref()),
        Cmd::Import { dir, out, game } => {
            let new = import::import_dir(&dir, out.as_deref(), game.as_deref())?;
            println!("run {}", new.display());
            println!(
                "imported {} as a closed run; fork it with: gruesight fork {} --at <tick>",
                dir.display(),
                new.display()
            );
            Ok(())
        }
        Cmd::RunCounts { run, .. } => {
            let (conn, id) = workspace::open_by_arg(&run)?;
            println!(
                "{}",
                serde_json::to_string(&store::counts::run_counts(&conn, &id)?)?
            );
            Ok(())
        }
        Cmd::Export { run, out } => {
            let (c, run) = workspace::open_by_arg(&run)?;
            let sha = store::export::export_run(&c, &run, &out)?;
            if store::runs::read_run(&c, &run)?.is_some_and(|r| !r.closed) {
                eprintln!(
                    "warning: run {run} is still open, so this sha is not final: it changes with every step"
                );
            }
            println!("{sha}");
            Ok(())
        }
        Cmd::SchemaSha => {
            println!("{}", store::schema_sha());
            Ok(())
        }
        Cmd::Config {
            cmd: ConfigCmd::Check { file, json },
        } => {
            if let Some(role) = settings::role() {
                return Err(settings::NotInRole(format!(
                    "`config check` is not allowed in role {role}"
                ))
                .into());
            }
            let checked = settings::check_config(&file)?;
            if json {
                println!("{}", serde_json::to_string(&checked)?);
            } else {
                println!(
                    "ok: {} (sha256 {})",
                    file.display(),
                    &checked.config_sha256[..12]
                );
            }
            Ok(())
        }
        Cmd::Version { json } => {
            let version = env!("CARGO_PKG_VERSION");
            let core_sha = option_env!("GRUESIGHT_CORE_SHA").filter(|s| !s.is_empty());
            if json {
                println!(
                    "{}",
                    serde_json::to_string(&serde_json::json!({
                        "version": version,
                        "core_sha": core_sha,
                        "schema_version": store::SCHEMA_VERSION,
                        "schema_sha": store::schema_sha(),
                    }))?
                );
            } else if let Some(sha) = core_sha {
                println!("gruesight {version} ({sha})");
            } else {
                println!("gruesight {version}");
            }
            Ok(())
        }
        Cmd::Workspace {
            cmd: WorkspaceCmd::Init,
        } => {
            store::open(&store::workspace()?)?;
            Ok(())
        }
        Cmd::Workspace {
            cmd:
                WorkspaceCmd::Check {
                    runs,
                    close_orphans,
                },
        } => workspace::workspace_check(&runs, close_orphans),
        Cmd::Workspace {
            cmd: WorkspaceCmd::Migrate { allow_unsealed },
        } => workspace::migrate_command(allow_unsealed),
        Cmd::Turns { cmd } => turns::run(cmd),
        Cmd::Notebook { cmd } => notebook::notebook_command(cmd),
        Cmd::Daemon { cmd } => daemon::run(cmd),
        Cmd::Adapter { cmd } => overlay::run(cmd),
        Cmd::Cache { cmd } => pin::cache(cmd),
        Cmd::Replay {
            run,
            game,
            against_head: true,
            ..
        } => replay_against_head(&run, game.as_deref()),
        Cmd::Replay {
            run, game, diff, ..
        } => {
            let game = Game::for_run(&run, game.as_deref())?;
            let (r, done) = Run::replay(&run, &game, &[])?;
            r.abandon();
            done.require_hashed_tail()?;
            println!(
                "ok: replayed {} ticks, verified {} hashes and every tick's events",
                done.ticks, done.hashes
            );
            if diff {
                let Some(v) = dump::compare(&run, &game, done.ticks, None)? else {
                    bail!("--diff needs the adapter capability state_dump")
                };
                println!("{}", v.text);
                if !v.agree {
                    std::process::exit(1);
                }
            }
            Ok(())
        }
        Cmd::Project {
            run,
            projection,
            from_tick,
            to_tick,
            detail,
            game,
        } => {
            let opts = project::Opts {
                from: from_tick,
                to: to_tick,
                detail,
            };
            print!(
                "{}",
                project::project(&run, game.as_deref(), projection, &opts)?
            );
            Ok(())
        }
        Cmd::Check {
            run,
            counterfactual: Some(range),
            game,
            ..
        } => {
            let doc = project::Doc::load(&run)?;
            let g = config::Game::for_run(&run, game.as_deref())?;
            let ranges: Vec<(u64, u64, Option<String>)> = if range.is_empty() {
                counterfactual::challenge_ranges(&doc)
                    .into_iter()
                    .map(|(a, b, c)| (a, b, Some(c)))
                    .collect()
            } else {
                let (a, b) = counterfactual::parse_range(&range)?;
                vec![(a, b, None)]
            };
            if ranges.is_empty() {
                bail!("no attempt→success/fail brackets in this run; pass a range A..B");
            }
            let outcomes = counterfactual::run(&run, &g, &doc, &ranges)?;
            for o in &outcomes {
                let what = o.challenge.as_deref().unwrap_or("range");
                match o.verdict() {
                    Some(v) => println!("{} {what}: {v}", doc.clock(o.to)),
                    None => println!(
                        "{} {what}: input mattered (ticks {}..{})",
                        doc.clock(o.to),
                        o.from,
                        o.to
                    ),
                }
            }
            let path = run.join("counterfactual.json");
            std::fs::write(&path, serde_json::to_string_pretty(&outcomes)? + "\n")?;
            println!("wrote {}", path.display());
            Ok(())
        }
        Cmd::Check {
            run, only, game, ..
        } => {
            if check::run(&run, game.as_deref(), &only)? {
                std::process::exit(1);
            }
            Ok(())
        }
        Cmd::Bundle {
            run,
            range,
            frames_every,
            frames_at_events,
            audio,
            video,
            game,
        } => {
            let (from, to) = bundle::parse_range(&range)?;
            let opts = bundle::Opts {
                from,
                to,
                frames_every,
                frames_at_events,
                audio,
                video,
            };
            println!("{}", bundle::run(&run, game.as_deref(), &opts)?.display());
            Ok(())
        }
        Cmd::Judge {
            run,
            aspect,
            judge,
            range,
            k,
            game,
            plugins,
        } => {
            let a = judge::JudgeArgs {
                run: &run,
                aspect: &aspect,
                judge: &judge,
                range: range.as_deref(),
                k,
                game: game.as_deref(),
                plugins: plugins.as_deref(),
            };
            if judge::judge(&a)? {
                std::process::exit(1);
            }
            Ok(())
        }
        Cmd::ReviewReport { run } => {
            print!("{}", judge::report(&run)?);
            Ok(())
        }
        Cmd::ExportPerfetto { run } => {
            let trace: Vec<protocol::TraceRecord> = run::read_jsonl(&run.join("trace.jsonl"))?;
            let path = run.join("perfetto.json");
            let (wall, agent) = agent::load(&run)?;
            std::fs::write(
                &path,
                serde_json::to_string(&perfetto::export_with(&trace, &wall, &agent)?)?,
            )?;
            println!("{}", path.display());
            Ok(())
        }
        Cmd::Lint {
            game,
            stress,
            probes,
            ticks,
            seed,
        } => {
            let failed = if stress {
                stress::run(&game, ticks, seed)?
            } else if probes {
                lint::probes(&game)?
            } else {
                lint::run(&game)?
            };
            if failed {
                std::process::exit(1);
            }
            Ok(())
        }
        Cmd::AgentIngest {
            run,
            otel,
            session,
            keep_replies,
        } => agent::ingest(&run, &otel, &session, keep_replies),
        Cmd::Schema { dir } => write_schemas(&dir),
    }
}

/// Replay on the live tree. Divergence or adapter failure is a finding: stdout, exit 1.
fn replay_against_head(run: &Path, game: Option<&Path>) -> Result<()> {
    let game = Game::for_run_live(run, game)?;
    let head = pin::head_short(&game.workdir());
    let at = match run::read_jsonl::<protocol::TraceRecord>(&run.join("trace.jsonl"))?
        .into_iter()
        .next()
    {
        Some(protocol::TraceRecord::Header(h)) => h
            .build
            .map(|b| b.commit)
            .or(h.git)
            .unwrap_or_else(|| "an unknown commit".into()),
        _ => bail!("{}: first line is not a header", run.display()),
    };
    match Run::replay(run, &game, &[]) {
        Ok((r, done)) => {
            r.abandon();
            if let Err(e) = done.require_hashed_tail() {
                println!(
                    "REGRESSION: the run recorded at {at} does not verify on HEAD {head}: {e:#}"
                );
                std::process::exit(1);
            }
            println!(
                "ok (against HEAD {head}): replayed {} ticks, verified {} hashes and every tick's events",
                done.ticks, done.hashes
            );
            if !done.added.is_empty() {
                let list: Vec<String> = done
                    .added
                    .iter()
                    .map(|(k, n)| format!("{k} x{n}"))
                    .collect();
                println!(
                    "added (not a regression): HEAD emits experimental events the recording does not declare: {}",
                    list.join(", ")
                );
            }
            Ok(())
        }
        Err(e) => {
            println!("REGRESSION: the run recorded at {at} diverges on HEAD {head}: {e:#}");
            std::process::exit(1);
        }
    }
}

fn create(a: &NewArgs) -> Result<Run> {
    create_with(a, None)
}

/// `create`, also recording the `--auto-advance` button (an autoplay run).
fn create_with(a: &NewArgs, auto_advance: Option<String>) -> Result<Run> {
    create_for(a, auto_advance, false)
}

/// `player`: the output goes straight to the player (`session`), so even the `run <dir>` line is redacted.
fn create_for(a: &NewArgs, auto_advance: Option<String>, player: bool) -> Result<Run> {
    let game = Game::load(&a.game)?;
    let mut facts = a.facts.as_deref().map(facts::Facts::parse).transpose()?;
    let told_file = a
        .told_file
        .as_ref()
        .map(|p| std::fs::read(p).with_context(|| format!("reading --told-file {}", p.display())))
        .transpose()?;
    // run settings (spec 0, 1.2): only when a new flag, preset or config is used; otherwise a v1 run
    let inp = settings::Inputs {
        mode: a.mode,
        strict: a.strict,
        facts: a.facts.as_deref(),
        notebook: a.notes.notebook.as_deref(),
        notes_on: a.notes.notes.on(),
        told_file: told_file.is_some(),
    };
    let resolved = settings::resolve_new(&a.settings, &inp, &game.runs_dir())?;
    let mut lexicon = None;
    let mut store_cfg = settings::StoreCfg::default();
    let (mode, strict, fields) = match resolved {
        Some(r) => {
            facts = Some(r.facts);
            lexicon = r.lexicon;
            store_cfg = r.store;
            (r.mode, r.strict, Some((r.fields, r.config_copy)))
        }
        None => (a.mode.unwrap_or(Mode::Blind), a.strict, None),
    };
    let (fields, config_copy) =
        fields.map_or((settings::NewFields::default(), None), |(f, c)| (f, c));
    if lexicon.is_some() && store_cfg.goal.is_some() && store_cfg.goal_text.is_none() {
        bail!(
            "a run with a lexicon needs store.goal_text: without it the player would read the goal in the game's own words"
        );
    }
    if let Some(l) = &lexicon {
        lexicon::check_notebook(&l.lexicon.sha, fields.memory.as_ref(), &game.runs_dir())?;
    }
    lexicon::install_pre(&game.dir, lexicon.is_some());
    let extra = run::Extra {
        facts,
        auto_advance,
        told_file,
        fields,
        lexicon: lexicon.as_ref().map(|l| l.lexicon.clone()),
        store: store_cfg,
    };
    let run = Run::create(
        &game,
        a.seed,
        a.start.clone(),
        mode,
        a.allow_dirty,
        strict,
        extra,
    )?;
    if let Some(raw) = config_copy {
        std::fs::write(run.dir.join(settings::CONFIG_COPY), raw)?;
    }
    if let Some(l) = &lexicon {
        std::fs::create_dir_all(run.dir.join("private"))?;
        std::fs::write(run.dir.join(lexicon::FILE), &l.raw)?;
    }
    // everything from here on is what the player may read: mapped and path-free under a lexicon or a role
    let nb = settings::RunSettings::of(&run.header)
        .notebook_path(&game.runs_dir())
        .ok()
        .flatten();
    lexicon::install_run(
        Some(&game.dir),
        &run.dir,
        Some(&notebook::path_for(&game, nb.as_deref())),
        &run.header,
    )?;
    let line = format!("run {}", run.dir.display());
    if player || settings::role().is_some() {
        lexicon::say(&line)
    } else {
        println!("{line}")
    } // `new`: the operator's handle
    if settings::RunSettings::of(&run.header).fresh {
        lexicon::say(&settings::line(&run.header));
    }
    let hz = run.header.tick_rate;
    lexicon::say(&format!(
        "note: the game is frozen between commands. Time advances only through `hold <button>... <ticks>` \
         ({hz} ticks = 1 s of game time, computed instantly). Big inputs are a normal frameskip: to wait, \
         send one `wait {}`, or `wait-until <event-kind>`.",
        hz * 10
    ));
    // hints are the adapter author's words: authored by definition (none under --strict), and `told: ` ones
    // show only with the told channel on
    let view = facts::View::new(run.header.strict, facts::Facts::of(&run.header));
    for h in facts::visible_hints(facts::run_hints(&run.header, &run.hello), &view) {
        lexicon::say(&format!("hint: {h}"));
    }
    if let Some(g) = run.goal_line() {
        lexicon::say(&g);
    }
    if let Some(p) = facts::primer(&run.header) {
        lexicon::say(&format!("primer [{}]: {p}", facts::PRIMER_TAG));
    }
    Ok(run)
}

/// The notebook reader for `--notes`, if on.
fn notes_reader(game: &Game, header: &protocol::Header, n: &NotesArgs) -> Option<notebook::Reader> {
    let st = settings::RunSettings::of(header);
    let (on, nb) = if st.fresh {
        (st.read, st.notebook_path(&game.runs_dir()).ok().flatten())
    } else {
        (n.notes.on(), n.notebook.clone())
    };
    on.then(|| {
        notebook::Reader::new(
            notebook::path_for(game, nb.as_deref()),
            game.runs_dir(),
            header,
        )
    })
}

fn env_run() -> Option<PathBuf> {
    std::env::var_os("GRUESIGHT_RUN")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn is_run_dir(p: &Path) -> bool {
    p.join(run::TRACE).is_file()
}

/// `act`'s run: the first positional if it is a run dir (or no `GRUESIGHT_RUN` is set), else `GRUESIGHT_RUN`,
/// with the first positional pushed back onto the command (spec 0, 1.4).
fn resolve_run(run: Option<PathBuf>, mut words: Vec<String>) -> Result<(PathBuf, Vec<String>)> {
    match (run, env_run()) {
        (Some(r), Some(e)) if !is_run_dir(&r) => {
            words.insert(0, r.to_string_lossy().into_owned());
            Ok((e, words))
        }
        (Some(r), _) => Ok((r, words)),
        (None, Some(e)) => Ok((e, words)),
        (None, None) => bail!("no run: give a run directory, or set GRUESIGHT_RUN"),
    }
}

/// `save-note` and `replace-note`. `tool`: the name of the call in the envelope, the same as the tool's.
fn write_note(tool: &str, replaces: Option<&str>, text: &str, o: NoteOpts) -> Result<()> {
    let Some(run) = o.run.or_else(env_run) else {
        bail!("no run: give --run, or set GRUESIGHT_RUN")
    };
    if (o.source.is_some() && outcome::role())
        || (o.mcp_source.is_some() && !(outcome::role() && outcome::tool_transport()))
    {
        return Err(outcome::coded("usage", player_text::NOTE_SOURCE_BY_HARNESS));
    }
    // under a player role the environment is never consulted (a shell player controls its own); the connector's pinned source comes on the internal option
    let source = if outcome::role() {
        o.mcp_source
    } else {
        o.source
            .or_else(|| std::env::var("GRUESIGHT_NOTE_SOURCE").ok())
    };
    let a = notebook::NoteArgs {
        run: &run,
        text,
        replaces,
        by: &o.by,
        game: o.game.as_deref(),
        notebook: o.notebook.as_deref(),
        source: source.as_deref().filter(|s| !s.is_empty()),
    };
    let st = outcome::Stats::start(&run, "");
    let res = notebook::note(&a);
    if let Some(p) = &o.envelope {
        outcome::write_envelope(
            p,
            tool,
            &st,
            res.as_ref()
                .err()
                .map(|e| outcome::code_of(e).unwrap_or("failed")),
        );
    }
    res
}

/// `--notes planner` (a space instead of `=`) would parse as bare `--notes` plus a stray word: say so.
fn check_notes_spelling(args: &[String]) -> Result<()> {
    for w in args.windows(2) {
        if w[0] == "--notes" && ["off", "planner", "both"].contains(&w[1].as_str()) {
            bail!(
                "--notes takes its value with `=`: write --notes={} (bare --notes means both; --memory on is the plain replacement)",
                w[1]
            );
        }
    }
    Ok(())
}

fn autoplay_cmd(a: AutoplayArgs) -> Result<()> {
    let is_game = config::has_config(&a.target);
    let game = if is_game {
        Game::load(&a.target)?
    } else {
        Game::for_run(&a.target, a.game.as_deref())?
    }
    .with_plugins(a.plugins.as_deref())?;
    let cfg = &game.cfg.autoplay;
    let facts_flag = a.facts.as_deref().map(facts::Facts::parse).transpose()?;
    let facts_raw = a.facts.clone();
    let o = autoplay::Opts {
        policy: a.policy,
        planner: a.planner,
        interval_s: a.interval.or(cfg.interval).unwrap_or(0.25),
        reaction_s: a.reaction.or(cfg.reaction).unwrap_or(0.2),
        window: a.window,
        summarize_at: a.summarize_at,
        planner_on: a.planner_on,
        planner_every_s: a.planner_every,
        planner_min_gap_s: a.planner_min_gap,
        max_time_s: a.max_time,
        space: a.action_space,
        exclude_buttons: a.exclude_buttons,
        allow_menu_buttons: a.allow_menu_buttons,
        combo: a.combo,
        strict: a.strict,
        keep_invalid_raw: a.keep_invalid_raw,
        facts: facts_flag,
        notes: a.notes.notes,
        notebook: a.notes.notebook.clone(),
        auto_advance: a.auto_advance,
    };
    autoplay::plugins(&game, &o)?; // fail before creating a run
    if a.settings.lexicon.is_some() {
        eprintln!(
            "note: --lexicon is recorded and applies to `act`/`save-note`/`recap` output; the policy's and planner's own prompts are not mapped (v0)"
        );
    }
    let mut run = if is_game {
        let n = NewArgs {
            game: a.target,
            seed: a.seed,
            start: a.start,
            mode: a.mode,
            allow_dirty: a.allow_dirty,
            strict: a.strict,
            facts: a.facts,
            told_file: None,
            notes: a.notes,
            settings: a.settings,
        };
        create_with(&n, o.auto_advance.clone())?
    } else {
        if a.settings.used() {
            bail!(
                "run settings apply when a run is created; this run is fixed (fork it with the flags instead)"
            );
        }
        Run::acquire(&a.target, a.game.as_deref(), Some(run_store::LOCK_WAIT))?
    };
    let mut o = autoplay::Opts {
        strict: o.strict || run.header.strict,
        ..o
    };
    // a run with the new settings fixes notes and notebook; the flags may only tighten (spec 0, 1.3)
    let st = settings::RunSettings::of(&run.header);
    if st.fresh {
        let c = settings::CallFlags {
            strict: o.strict,
            facts: facts_raw.as_deref(),
            notes: o.notes.on(),
            notebook: o.notebook.as_deref(),
            since_fork: false,
        };
        let plan = st.call(&game.runs_dir(), &c)?;
        o.notes = if !plan.notes {
            notebook::Notes::Off
        } else if o.notes.on() {
            o.notes
        } else {
            notebook::Notes::Both
        };
        o.notebook = plan.notebook;
    }
    run.session = record::open(&run.dir, &autoplay_session(&game, &o));
    let session = run.session;
    let res = autoplay::run(&mut run, &game, &o);
    // A decision or goal recorded after the last step has no step to ride with.
    run.discard_pending("autoplay ended after a record with no step after it");
    let dir = run.dir.clone();
    run.finish(false)?;
    record::end(
        &dir,
        Some(&game.dir),
        session,
        if res.is_ok() { "done" } else { "error" },
        None,
    );
    turns::ingest_own(&dir);
    res
}

/// Who autoplay is: a model when its policy plugin names one, else a script.
fn autoplay_session<'a>(game: &'a Game, o: &autoplay::Opts) -> record::Who<'a> {
    let named = |m: &Option<String>| {
        m.clone().map(|asked| record::Model {
            asked,
            ..Default::default()
        })
    };
    let policy = game.cfg.policies.get(&o.policy);
    let planner = o.planner.as_ref().and_then(|n| game.cfg.planners.get(n));
    let model = policy.and_then(|p| named(&p.model));
    record::Who {
        kind: if model.is_some() {
            record::Kind::Model
        } else {
            record::Kind::Script
        },
        driver: "autoplay",
        source: if model.is_some() {
            "declared"
        } else {
            "unknown"
        },
        model,
        controller: Some(serde_json::json!({
            "name": "autoplay",
            "policy": o.policy,
            "planner": o.planner,
            "planner_model": planner.and_then(|p| p.model.clone()),
            "interval_s": o.interval_s,
            "reaction_s": o.reaction_s,
            "window": o.window,
            "summarize_at": o.summarize_at,
            "planner_every_s": o.planner_every_s,
            "planner_min_gap_s": o.planner_min_gap_s,
            "max_time_s": o.max_time_s,
            "action_space": o.space.name(),
            "exclude_buttons": o.exclude_buttons,
            "allow_menu_buttons": o.allow_menu_buttons,
            "combo": o.combo,
            "planner_on": o.planner_on.iter().map(|t| format!("{t:?}").to_lowercase()).collect::<Vec<_>>(),
            "facts": o.facts.map(|f| f.names()),
            "notes": format!("{:?}", o.notes).to_lowercase(),
            "keep_invalid_raw": o.keep_invalid_raw,
            "strict": o.strict,
            "auto_advance": o.auto_advance,
        })),
        game: Some(&game.dir),
        ..Default::default()
    }
}

fn session(a: NewArgs, who: Option<record::Declared>) -> Result<()> {
    let game = Game::load(&a.game)?;
    let mut run = create_for(&a, None, true)?;
    let dir = run.dir.clone();
    run.session = record::open(
        &dir,
        &record::Who::declared("session", who.as_ref(), Some(&game.dir)),
    );
    let mut out = std::io::stdout().lock();
    let show = Show {
        view: facts::View::new(run.header.strict, facts::Facts::of(&run.header)),
        notes: notes_reader(&game, &run.header, &a.notes),
        exp_since_fork: settings::RunSettings::of(&run.header).window == protocol::Window::Fork,
        lex: lexicon::current(),
    };
    exec(
        &mut run,
        Command::Look { json: false },
        &mut lexicon::tee(&mut out),
        &show,
        true,
        0,
    )?;
    for line in std::io::stdin().lock().lines() {
        let line = line?;
        match run_line(&mut run, &line, &mut out, &show)? {
            Flow::Done if run.closed => return run.finish(false), // the run's goal, loss or limit ended it: the rest of the input is not played
            Flow::Empty | Flow::Done => {}
            Flow::Usage(e, _) => {
                run.refused(&line, e.as_ref());
                writeln!(out, "{}\n", lexicon::player_text(&format!("error: {e}")))?
            }
            Flow::Quit => {
                run.finish(true)?;
                writeln!(out, "closed")?;
                return Ok(());
            }
        }
    }
    lexicon::warn(&format!(
        "detached at tick {}; continue with: gruesight act {} <command>",
        run.tick,
        run.dir.display()
    ));
    run.finish(false)
}

#[allow(clippy::too_many_arguments)]
fn act(
    dir: &Path,
    game: Option<&Path>,
    line: &str,
    strict: bool,
    facts_flag: Option<String>,
    na: &NotesArgs,
    since_fork: bool,
    who: Option<record::Declared>,
    envelope: Option<&Path>,
    require_daemon: bool,
) -> Result<()> {
    let mut st = outcome::Stats::start(dir, line);
    if line.trim().is_empty() {
        let f = outcome::Fail::new(
            "usage",
            player_text::G_NO_COMMAND,
            if outcome::role() { 2 } else { 1 },
        );
        return outcome::finish(Err(f), dir, &st, envelope);
    }
    let res = act_call(
        dir,
        game,
        line,
        strict,
        facts_flag,
        na,
        since_fork,
        who,
        require_daemon,
        &mut st,
    );
    outcome::finish(res, dir, &st, envelope)
}

/// One `act`: through the run's daemon if one answers, else by replaying the run.
#[allow(clippy::too_many_arguments)]
fn act_call(
    dir: &Path,
    game: Option<&Path>,
    line: &str,
    strict: bool,
    facts_flag: Option<String>,
    na: &NotesArgs,
    since_fork: bool,
    who: Option<record::Declared>,
    require_daemon: bool,
    st: &mut outcome::Stats,
) -> Result<(), outcome::Fail> {
    use outcome::Fail;
    // A directory this call will refuse (a legacy run, a run of another workspace) is not touched: the refusal is decided before the lexicon
    // is installed, because installing it opens `private/view.log` and the refusal text would be appended there.
    workspace::workspace_of(dir, game)
        .and_then(|ws| run_store::open_stored(dir, &ws))
        .map_err(|e| Fail::of(&e))?;
    // what the player may read of this call: the run's lexicon, and no path under a role or a lexicon
    if let Some(h) = settings::header_of(dir) {
        let g = Game::for_run_live(dir, game).ok();
        lexicon::install_run(g.as_ref().map(|g| g.dir.as_path()), dir, None, &h)
            .map_err(|e| Fail::of(&e))?;
    }
    // a run with the new settings fixes notes, notebook and window; a flag may only tighten (spec 0, 1.3)
    let plan = settings::plan_call(
        dir,
        game,
        &settings::CallFlags {
            strict,
            facts: facts_flag.as_deref(),
            notes: na.notes.on(),
            notebook: na.notebook.as_deref(),
            since_fork,
        },
    )
    .map_err(|e| Fail::of(&e))?;
    let since_fork = plan.since_fork;
    let notes_cfg = if plan.notes {
        let g = Game::for_run_live(dir, game).map_err(|e| Fail::of(&e))?; // the notebook lives beside the runs: no pinning needed to find it
        Some(daemon::NotesCfg {
            path: notebook::path_for(&g, plan.notebook.as_deref()),
            runs_dir: g.runs_dir(),
            tags: notebook::tags_shown(Some(dir), Some(&g.dir)),
        })
    } else {
        None
    };
    if let Some(c) = &notes_cfg {
        lexicon::add_path(&c.path, "<notebook>");
    }
    let mut caller = record::Who::declared("act", who.as_ref(), game);
    // what this call asks to be shown: a run without the new settings takes it from these flags alone
    caller.limits = Some(serde_json::json!({"call": {
        "strict": strict, "facts": facts_flag, "notes": na.notes.on(),
        "notebook": na.notebook.as_deref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy()),
        "experience_since_fork": since_fork,
    }}));
    let session = record::open(dir, &caller);
    let view = daemon::ViewOpts {
        session,
        strict,
        facts: facts_flag.clone(),
        notes: notes_cfg.as_ref().map(|c| daemon::NotesCfg {
            path: c.path.clone(),
            runs_dir: c.runs_dir.clone(),
            tags: c.tags,
        }),
        exp_since_fork: since_fork,
        invocation: Some(run::Invocation::from_env()),
    };
    let mut lost = None;
    match daemon::act(dir, game, line, view, st) {
        daemon::Act::Answered(r) => return r,
        daemon::Act::NoDaemon => {}
        // The daemon may have committed the step before it went silent: look it up before anything runs again.
        daemon::Act::Lost { prior } => {
            if let Some(r) = daemon::answer_saved(dir, game, prior, line, st) {
                return r;
            }
            lost = Some(prior);
        }
    }
    if require_daemon {
        return Err(Fail::new(
            "daemon_unavailable",
            "no game server is answering for this run",
            1,
        ));
    }
    // The engine holder: the run lock, the sidecar check, the projection rebuilt from the database, a replay.
    let mut run = Run::acquire(dir, game, Some(run_store::LOCK_WAIT)).map_err(|e| {
        let f = Fail::of(&e);
        if f.code == "run_closed" {
            record::refused(dir, game, session, line, "run_closed");
        }
        f
    })?;
    run.session = session;
    // A lost reply: look the step up again now that the lock is ours (the daemon may have committed it after the
    // first lookup and before it let go), so nothing here depends on the daemon being dead.
    if let Some(prior) = lost
        && let Some((conn, id)) = run.store_ref()
        && let Some(r) = daemon::saved_in(conn, id, prior, line, st)
    {
        let _ = run.finish(false);
        return r;
    }
    let mut out = std::io::stdout().lock();
    let view = facts::View::of_run(&run.header, strict, facts_flag.as_deref())
        .map_err(|e| Fail::of(&e))?;
    let show = Show {
        view,
        notes: notes_cfg.map(|c| {
            notebook::Reader::new(c.path, c.runs_dir, &run.header)
                .strict(view.strict)
                .tags(c.tags)
        }),
        exp_since_fork: since_fork,
        lex: lexicon::current(),
    };
    match run_line_st(&mut run, line, &mut out, &show, st) {
        Err(e) => {
            st.tick_after = run.tick;
            // What the database says decides: `run.closed` is set even when the store refused the close.
            let closed = run
                .store_ref()
                .and_then(|(c, id)| store::runs::read_run(c, id).ok().flatten())
                .is_some_and(|r| r.closed);
            st.closed = closed;
            let mut f = Fail::of(&e);
            if closed {
                f.code = "adapter_failed".into();
            }
            Err(f)
        }
        Ok(Flow::Empty) => Err(Fail::new(
            "usage",
            player_text::EMPTY_COMMAND,
            if outcome::role() { 2 } else { 1 },
        )),
        Ok(Flow::Usage(e, code)) => {
            run.refused(line, e.as_ref());
            run.abandon();
            Err(Fail::new(code, e, 2))
        }
        Ok(Flow::Quit) => {
            st.closed = true;
            run.finish(true).map_err(|e| Fail::of(&e))?;
            writeln!(out, "closed").map_err(|e| Fail::of(&e.into()))?;
            Ok(())
        }
        Ok(Flow::Done) => run.finish(false).map_err(|e| Fail::of(&e)),
    }
}

fn write_schemas(dir: &Path) -> Result<()> {
    use protocol::*;
    use schemars::schema_for;
    std::fs::create_dir_all(dir)?;
    let schemas = [
        ("request", schema_for!(Request)),
        ("response", schema_for!(Response)),
        ("hello_response", schema_for!(Hello)),
        ("reset_response", schema_for!(ResetResponse)),
        ("step_response", schema_for!(StepResponse)),
        ("perceive_response", schema_for!(Perception)),
        ("state_hash_response", schema_for!(StateHashResponse)),
        ("state_dump_response", schema_for!(StateDumpResponse)),
        ("layout_response", schema_for!(LayoutResponse)),
        ("trace_record", schema_for!(TraceRecord)),
        ("standard_event", schema_for!(StandardEvent)),
        ("input_record", schema_for!(InputRecord)),
        ("hash_record", schema_for!(HashRecord)),
        ("bundle_manifest", schema_for!(Manifest)),
        ("review", schema_for!(Review)),
        ("imitation_example", schema_for!(ImitationExample)),
        ("agent_event", schema_for!(AgentEvent)),
    ];
    for (name, schema) in schemas {
        let path = dir.join(format!("{name}.json"));
        let text = serde_json::to_string_pretty(&schema)? + "\n";
        std::fs::write(&path, text).with_context(|| format!("writing {}", path.display()))?;
    }
    Ok(())
}
