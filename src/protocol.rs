//! The gruesight wire contract and run-file formats. These types are the source of
//! truth: `gruesight schema` emits JSON Schema from them and PROTOCOL.md describes them.
//!
//! Optional fields may be absent or `null` (Lua drops nil fields). List fields default
//! to `[]` when absent. Game vocabulary (`data`, `state`, `card`, `admissible`,
//! `settings`) is opaque JSON.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

pub const PROTOCOL: &str = "gruesight/1";
/// Identical to `PROTOCOL`; legacy adapters and historical recordings say these.
pub const LEGACY_PROTOCOLS: [&str; 2] = ["playtrace/1", "playtrace/0"];

pub fn is_supported_protocol(p: &str) -> bool {
    p == PROTOCOL || LEGACY_PROTOCOLS.contains(&p)
}

pub type Object = Map<String, Value>;

fn empty_object() -> Value {
    Value::Object(Object::new())
}

/// Lua encoders emit an empty table as either `[]` or `{}`; both mean "empty" here.
fn lenient<'de, D: serde::Deserializer<'de>, T: serde::de::DeserializeOwned + Default>(
    d: D,
) -> Result<T, D::Error> {
    let v = Value::deserialize(d)?;
    let empty = match &v {
        Value::Null => true,
        Value::Array(a) => a.is_empty(),
        Value::Object(o) => o.is_empty(),
        _ => false,
    };
    if empty {
        Ok(T::default())
    } else {
        serde_path_to_error::deserialize(v).map_err(serde::de::Error::custom)
    }
}

// ---------------------------------------------------------------- requests

/// One line from core to adapter.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Request {
    /// Increments from 1 per adapter process; the response echoes it.
    pub id: u64,
    #[serde(flatten)]
    pub op: Op,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    /// First request of every process. Response: `Hello`.
    Hello,
    /// Sent once, right after `hello`. Response: `ResetResponse` with `tick: 0`.
    Reset {
        seed: u32,
        /// One of `Hello.starts`.
        start: String,
        settings: Object,
    },
    /// Hold `buttons` for `frames` ticks (frames >= 1). Response: `StepResponse`.
    Step {
        buttons: Vec<String>,
        #[schemars(range(min = 1))]
        frames: u32,
    },
    /// Response: `Perception`. Must not change the simulation.
    Perceive { mode: Mode },
    /// Response: `StateHashResponse`. Must not change the simulation.
    StateHash,
    /// Capability `layout` only. Response: `LayoutResponse`. Must not change the simulation.
    Layout,
    /// Capability `state_dump` only. Response: `StateDumpResponse`. Must not change the simulation.
    StateDump,
    /// Response: `{}`; the adapter then exits.
    Quit,
}

// ---------------------------------------------------------------- responses

/// One line from adapter to core: `{id, ok: <payload>}` or `{id, error: {code, message}}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Response {
    /// Echo of the request id; `null` only when the request line could not be parsed.
    pub id: Option<u64>,
    #[serde(flatten)]
    pub outcome: Outcome,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// The op's payload (see the per-op response types).
    Ok(Value),
    Error(AdapterError),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AdapterError {
    pub code: ErrorCode,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// Malformed or invalid request (unparseable line, unknown start, bad field).
    BadRequest,
    UnknownOp,
    /// A known op the adapter does not support (e.g. `layout` without the capability).
    Unsupported,
    /// The game itself failed.
    Internal,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Hello {
    /// "gruesight/1" (or legacy "playtrace/1" / "playtrace/0").
    pub protocol: String,
    pub game: String,
    pub game_version: String,
    /// Ticks per second (integer).
    #[schemars(range(min = 1))]
    pub tick_rate: u32,
    pub screen: Screen,
    /// Every button name a `step` may hold.
    #[serde(default, deserialize_with = "lenient")]
    pub buttons: Vec<String>,
    /// Every game event kind the adapter may emit. Must not use a core-reserved kind.
    #[serde(default, deserialize_with = "lenient")]
    pub event_kinds: Vec<EventKindDecl>,
    #[serde(default, deserialize_with = "lenient")]
    pub capabilities: Vec<Capability>,
    /// Named start points for `reset`; the first is the default. Non-empty.
    #[serde(default, deserialize_with = "lenient")]
    pub starts: Vec<String>,
    /// Starts that are continuous game flow (e.g. New Game); the others jump in mid-story.
    /// Each must be in `starts`.
    #[serde(default, deserialize_with = "lenient")]
    pub continuous_starts: Vec<String>,
    /// Every setting `reset` accepts, with its default. When declared, the core rejects
    /// unknown keys in gruesight.toml and records the merged settings in the trace header.
    #[serde(default, deserialize_with = "lenient")]
    pub settings: Option<Object>,
    /// Free text for agents (e.g. "walking speed ~ 6 tiles/s"); printed after `new`/`session`
    /// and recorded in the trace header.
    #[serde(default, deserialize_with = "lenient")]
    pub hints: Vec<String>,
    /// Each held tick is one separate key press and no time passes without one. Players then use `press`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub turn_based: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Screen {
    pub w: u32,
    pub h: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct EventKindDecl {
    pub kind: String,
    pub description: String,
    /// Field name -> description of the event's `data` fields (documentation only).
    #[serde(default, deserialize_with = "lenient")]
    pub fields: BTreeMap<String, String>,
    /// The standard kind this game kind maps onto, if any. A mapped event's `data` must
    /// carry that standard kind's fields (see `StandardEvent`); extra fields are kept.
    pub standard: Option<StandardKind>,
}

/// The common event vocabulary generic projections (screenplay, gameplay) read.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum StandardKind {
    Scene,
    ActorEnter,
    ActorExit,
    DialogueLine,
    Choice,
    Objective,
    Attempt,
    Fail,
    Retry,
    Success,
    MusicCue,
    Sfx,
}

impl StandardKind {
    pub const ALL_NAMES: [&'static str; 12] = [
        "scene",
        "actor_enter",
        "actor_exit",
        "dialogue_line",
        "choice",
        "objective",
        "attempt",
        "fail",
        "retry",
        "success",
        "music_cue",
        "sfx",
    ];

    #[cfg(test)]
    pub const ALL: [StandardKind; 12] = [
        StandardKind::Scene,
        StandardKind::ActorEnter,
        StandardKind::ActorExit,
        StandardKind::DialogueLine,
        StandardKind::Choice,
        StandardKind::Objective,
        StandardKind::Attempt,
        StandardKind::Fail,
        StandardKind::Retry,
        StandardKind::Success,
        StandardKind::MusicCue,
        StandardKind::Sfx,
    ];
}

/// A mapped event's data, typed by its standard kind: `{"standard": kind, "data": {...}}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "standard", content = "data", rename_all = "snake_case")]
pub enum StandardEvent {
    /// A new scene begins (screenplay heading).
    Scene {
        place: String,
        time: Option<String>,
    },
    /// A character comes into the scene (`from`: "left edge", "door", ...).
    ActorEnter {
        actor: String,
        from: Option<String>,
    },
    ActorExit {
        actor: String,
        to: Option<String>,
    },
    /// A line of dialogue became visible. One event per page shown; `page`/`pages` (each optional,
    /// integers >= 1; page <= pages only when both are present) say which page of how many.
    DialogueLine {
        speaker: Option<String>,
        line: String,
        #[schemars(range(min = 1))]
        page: Option<u32>,
        #[schemars(range(min = 1))]
        pages: Option<u32>,
    },
    /// An option was committed (not a cursor move).
    Choice {
        #[serde(default, deserialize_with = "lenient")]
        options: Vec<String>,
        picked: String,
        /// What the pick changes, in words.
        consequence: Option<String>,
    },
    /// The objective shown to the player changed.
    Objective {
        text: String,
    },
    /// The player started a challenge.
    Attempt {
        challenge: String,
    },
    /// The player failed (died, fell, timed out). `challenge` defaults to the latest attempt.
    Fail {
        challenge: Option<String>,
        reason: Option<String>,
    },
    /// The player was put back to try again.
    Retry {
        challenge: Option<String>,
        reason: Option<String>,
    },
    /// The player cleared a challenge.
    Success {
        challenge: String,
    },
    MusicCue {
        track: String,
        action: CueAction,
    },
    /// A sound effect fired (`name` is what a perceived sound's id or source should contain).
    Sfx {
        name: String,
        source: Option<String>,
    },
}

impl StandardEvent {
    /// Parse a mapped event's data as `kind`.
    pub fn parse(kind: StandardKind, data: &Value) -> Result<StandardEvent, serde_json::Error> {
        let e: StandardEvent =
            serde_json::from_value(serde_json::json!({"standard": kind, "data": data}))?;
        if let StandardEvent::DialogueLine { page, pages, .. } = &e {
            use serde::de::Error;
            match (page, pages) {
                (Some(0), _) | (_, Some(0)) => {
                    return Err(serde_json::Error::custom(
                        "page and pages must be integers >= 1",
                    ));
                }
                (Some(p), Some(n)) if p > n => {
                    return Err(serde_json::Error::custom(format!(
                        "page {p} exceeds pages {n}"
                    )));
                }
                _ => {}
            }
        }
        Ok(e)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CueAction {
    Start,
    Stop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    Layout,
    Blind,
    Assisted,
    /// Answers `state_dump`: the canonical text behind `state_hash`.
    StateDump,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, clap::ValueEnum,
)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Only what a human would perceive.
    Blind,
    /// Adds internals and admissible actions.
    Assisted,
}

impl Mode {
    pub fn capability(self) -> Capability {
        match self {
            Mode::Blind => Capability::Blind,
            Mode::Assisted => Capability::Assisted,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ResetResponse {
    pub tick: u64,
    /// Opening events (the first scene, the cast, the starting music), all at tick 0.
    #[serde(default, deserialize_with = "lenient")]
    pub events: Vec<Event>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct StepResponse {
    /// Tick after the step: previous tick + frames.
    pub tick: u64,
    /// Events in tick order, each with previous tick < event.tick <= tick.
    #[serde(default, deserialize_with = "lenient")]
    pub events: Vec<Event>,
}

/// Where a piece of perceived content comes from. Absent means unspecified (never an error).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// Read directly from the running game: its state, its own names, text it draws.
    Game,
    /// Computed from game state by a rule the adapter states (relative distance, "touching").
    Derived,
    /// The adapter author's judgement: place names the game lacks, hint phrasing, descriptions.
    Authored,
}

/// Per-field provenance: field name -> source.
pub type Sources = BTreeMap<String, Source>;

/// A game event, emitted during the tick it happened on.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Event {
    pub tick: u64,
    /// Declared in `Hello.event_kinds`.
    pub kind: String,
    /// Span id (e.g. "phase:market", "dialogue:12") grouping related events.
    pub span: Option<String>,
    #[serde(default = "empty_object")]
    pub data: Value,
    /// Provenance of `data` fields (e.g. `{"place": "authored"}`); copied into the trace event.
    #[serde(
        default,
        deserialize_with = "lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pub sources: Option<Sources>,
}

/// One line of a perception's text, with where it comes from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Line {
    pub source: Option<Source>,
    pub text: String,
    /// For `derived` lines: the rule, e.g. "distance = |x_you - x_it|".
    pub rule: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Perception {
    pub tick: u64,
    /// Milliseconds since reset (tick * 1000 / tick_rate).
    pub t_ms: f64,
    pub mode: Mode,
    /// The observation an agent reads. With `lines`, the join of their texts with "\n".
    pub text: String,
    /// `text` split into lines with provenance (optional; `text` stays for compatibility).
    #[serde(
        default,
        deserialize_with = "lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pub lines: Option<Vec<Line>>,
    #[serde(default, deserialize_with = "lenient")]
    pub ui: Ui,
    /// Everything on screen or story-active.
    #[serde(default, deserialize_with = "lenient")]
    pub entities: Vec<Entity>,
    /// Audible now.
    #[serde(default, deserialize_with = "lenient")]
    pub sounds: Vec<Sound>,
    /// Assisted mode only: actions that would have an effect now.
    #[serde(default, deserialize_with = "lenient")]
    pub admissible: Option<Vec<Value>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Ui {
    pub objective: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    pub prompts: Vec<String>,
    pub dialogue: Option<Dialogue>,
    /// Id of the entity (or layout item) the objective points at, if any.
    pub objective_target: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    pub choices: Vec<Choice>,
    pub card: Option<Value>,
    /// Provenance by ui field name (objective, prompts, dialogue, choices, card, objective_target).
    #[serde(
        default,
        deserialize_with = "lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pub sources: Option<Sources>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Dialogue {
    pub speaker: Option<String>,
    pub line: String,
    pub page: u32,
    pub pages: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Choice {
    pub label: String,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Entity {
    pub id: String,
    pub kind: String,
    pub name: Option<String>,
    /// World units.
    pub world: Rect,
    /// Screen pixels; null when off screen.
    pub screen: Option<Rect>,
    pub drawn: bool,
    pub scale: f64,
    pub facing: Option<Facing>,
    /// Visible pose or telegraph (blind), plus internals (assisted).
    pub state: Option<Value>,
    /// The story needs this character in view (checks: it must stay drawn or exit on record).
    pub story_active: Option<bool>,
    /// Provenance of the whole entity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<Source>,
    /// Per-field override of `source` (e.g. `{"name": "authored", "screen": "game"}`).
    #[serde(
        default,
        deserialize_with = "lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pub sources: Option<Sources>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Facing {
    Left,
    Right,
    Up,
    Down,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Sound {
    pub id: String,
    pub kind: SoundKind,
    pub source: String,
    pub position_s: f64,
    pub gain: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SoundKind {
    Music,
    Sfx,
    Ambience,
    Voice,
}

/// `{x, y, w, h}`, top-left origin.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "Box")]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct StateHashResponse {
    pub tick: u64,
    /// Hex digest of a canonical state dump; the core compares it as an opaque string.
    pub hash: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct StateDumpResponse {
    pub tick: u64,
    /// The canonical text `state_hash` digests (line per field, or `key=value` pairs).
    pub dump: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct LayoutResponse {
    pub tick: u64,
    pub camera: Camera,
    #[serde(default, deserialize_with = "lenient")]
    pub items: Vec<LayoutItem>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Camera {
    pub x: f64,
    pub y: f64,
    pub zoom: f64,
    pub w: f64,
    pub h: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct LayoutItem {
    pub id: String,
    pub kind: LayoutKind,
    /// Entity id this item draws, if any.
    pub entity: Option<String>,
    /// Screen pixels, post-origin.
    #[serde(rename = "box")]
    pub rect: Rect,
    pub scale: f64,
    /// Draw order (higher is later).
    pub z: i64,
    pub alpha: f64,
    pub text: Option<String>,
    /// Text items: font size in pixels.
    pub font_size: Option<f64>,
    /// Text items: foreground and background colours, `[r, g, b]` or `[r, g, b, a]` in 0..1.
    pub fg: Option<Vec<f64>>,
    pub bg: Option<Vec<f64>>,
    /// Scenery items: whether the player can stand on or collide with it.
    pub collidable: Option<bool>,
    /// Scenery items: annotated feature ("door", "spawn", "shutter", "stall", "ledge", "solid", "background").
    pub feature: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LayoutKind {
    Sprite,
    Label,
    Prompt,
    Panel,
    Scenery,
}

// ---------------------------------------------------------------- run files

/// One line of `inputs.jsonl`: `buttons` held for `frames` ticks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InputRecord {
    #[serde(default, deserialize_with = "lenient")]
    pub buttons: Vec<String>,
    #[schemars(range(min = 1))]
    pub frames: u32,
}

/// One line of `hashes.jsonl`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct HashRecord {
    pub tick: u64,
    pub hash: String,
}

/// One line of `trace.jsonl`: a header first, then events.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)] // one header per trace; boxing it would touch every reader
pub enum TraceRecord {
    Header(Header),
    Event(TraceEvent),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Header {
    pub protocol: String,
    pub game: String,
    pub game_version: String,
    /// `git rev-parse HEAD` of the game dir, suffixed "-dirty" if uncommitted changes.
    pub git: Option<String>,
    pub seed: u32,
    pub start: String,
    pub settings: Object,
    pub tick_rate: u32,
    pub screen: Screen,
    /// Perception mode of this run.
    pub mode: Mode,
    /// Ticks between periodic hashes.
    pub hash_interval: u64,
    /// The run shows the agent only non-authored content (`--strict`); absent means false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub strict: bool,
    /// RFC 3339 UTC.
    pub created: String,
    /// The adapter's `hello.event_kinds` (with standard mappings), so the trace reads on its own.
    #[serde(default, deserialize_with = "lenient")]
    pub event_kinds: Vec<EventKindDecl>,
    /// The adapter's `hello.hints`, recorded so the run reads on its own.
    #[serde(
        default,
        deserialize_with = "lenient",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub hints: Vec<String>,
    /// `hello.turn_based`; absent means false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub turn_based: bool,
    /// The game code the run is pinned to; absent in runs recorded before pinning (and non-git games).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<Build>,
    /// The core that recorded the run; absent in older runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub core: Option<CoreStamp>,
    /// The AI agent session that created the run (pointer only; see `agent-ingest`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentRef>,
    /// Set on a run made by `gruesight fork`: the run and tick it was cut from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<ParentRef>,
    /// The fact channels shown to the agent (`told`, `experience`). Absent on
    /// runs recorded before channels existed: those show everything and no EXPERIENCE lines.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub facts: Option<Vec<String>>,
    /// The genre profile (`platformer/0`) whose primer and EXPERIENCE lines the run shows; absent = none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// `autoplay --auto-advance`: the button the harness presses through dialogue (a run mode).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_advance: Option<String>,
    /// `new --told-file`: the `told:` hints in `hints` were replaced by this file's lines (an A/B control such as
    /// a deliberately wrong hint). Absent = the adapter's own hints.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub told_override: Option<ToldOverride>,
    // Run settings. Experimental; all absent on runs recorded without
    // a new flag, preset or config. `settings` above is the adapter's reset settings, so these are flat.
    /// Which flights EXPERIENCE shows: the whole run, or only this fork's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub experience_window: Option<Window>,
    /// What the agent may read from, and write to, the notebook.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory: Option<MemorySettings>,
    /// Labels: the models playing and writing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub who: Option<Who>,
    /// The preset the settings were expanded from (a label; the expansion is in the fields).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    /// The run config file copied into the run as `config.toml`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<ConfigRef>,
    /// Settings where a flag differed from the config file.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub overrides: Vec<SettingOverride>,
    /// The disguise: the lexicon copied into the run as `private/lexicon.toml`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lexicon: Option<LexiconRef>,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, clap::ValueEnum,
)]
#[serde(rename_all = "lowercase")]
pub enum Window {
    /// EXPERIENCE uses every flight of the run.
    Run,
    /// Only flights after the fork tick.
    Fork,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, clap::ValueEnum,
)]
#[serde(rename_all = "lowercase")]
pub enum OnOff {
    Off,
    On,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, clap::ValueEnum,
)]
#[serde(rename_all = "kebab-case")]
#[value(rename_all = "kebab-case")]
pub enum MemWrite {
    Off,
    Free,
    ReflectSelf,
    ReflectWriter,
}

/// Which notes a reader is restricted to (notes without the field never match).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NoteFilter {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MemorySettings {
    pub read: OnOff,
    pub write: MemWrite,
    /// Relative to the runs dir when inside it, else absolute; absent = the game's default notebook.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notebook: Option<String>,
    /// NOTES shows at most this many entries.
    pub shown: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<NoteFilter>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Who {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub player_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub writer_model: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ConfigRef {
    /// The config file's name.
    pub file: String,
    /// sha256 (hex) of the config's normalized serialization (not its raw bytes).
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LexiconRef {
    /// The lexicon file's name.
    pub file: String,
    /// sha256 (hex) of the normalized map (sorted entries; no `forbid`, no comments).
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SettingOverride {
    pub field: String,
    pub config: String,
    pub flag: String,
}

/// What `--told-file` replaced the told hints with.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ToldOverride {
    /// sha256 (hex) of the file's bytes.
    pub sha256: String,
    /// How many hints the file supplied.
    pub lines: usize,
}

/// The run a fork was cut from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ParentRef {
    /// The parent's run directory name.
    pub run: String,
    /// The tick the fork holds the parent up to.
    pub tick: u64,
}

/// Which core build made a run: derived data (deltas, projections) depends on core code.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CoreStamp {
    /// CARGO_PKG_VERSION.
    pub version: String,
    /// `git rev-parse HEAD` of the core repo at build time, "-dirty" suffixed if uncommitted changes; absent without git.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha: Option<String>,
}

impl CoreStamp {
    pub fn current() -> CoreStamp {
        CoreStamp {
            version: env!("CARGO_PKG_VERSION").into(),
            sha: Some(env!("GRUESIGHT_CORE_SHA").to_string()).filter(|s| !s.is_empty()),
        }
    }
}

/// Which agent session drives a run. Metadata only: `transcript` is a path, never read.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AgentRef {
    /// "claude-code".
    pub source: String,
    pub session_id: String,
    /// The agent's own transcript file, when it exists on this machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript: Option<String>,
}

/// One line of `<run>/wall.jsonl`: the wall-clock interval of one recorded act.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WallStamp {
    /// Tick before the step (the act event's tick).
    pub tick: u64,
    pub frames: u32,
    /// RFC 3339 UTC, milliseconds.
    pub wall_start: String,
    pub wall_end: String,
    /// The invoking command line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_session: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AgentKind {
    Prompt,
    Reply,
    ModelRequest,
    ModelError,
    ToolCall,
    ToolDecision,
}

/// One line of `<run>/agent.jsonl`: agent telemetry metadata (never prompt, reply or tool output text,
/// except an opt-in truncated `response`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AgentEvent {
    /// Always "agent".
    pub source: String,
    /// "claude-code".
    pub agent: String,
    pub session: String,
    /// The agent's own event sequence number.
    pub seq: u64,
    /// RFC 3339 UTC, milliseconds.
    pub t_wall: String,
    pub kind: AgentKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_creation_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_use_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub success: Option<bool>,
    /// Bash tool calls only: the shell command, truncated to 500 chars.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// Permission decision ("accept"/"reject"); on a tool_call, joined from its tool_decision by tool_use_id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<String>,
    /// Where a permission decision came from (config, user, hook...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision_source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_length: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_length: Option<u64>,
    /// The agent's visible reply, truncated to 2000 chars; only with `agent-ingest --keep-replies`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_code: Option<u64>,
    /// On a tool_call: ticks of the acts (wall.jsonl) that ran inside it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub acts: Vec<u64>,
}

/// Where a run's game code lives: a commit snapshot, or a copy of a dirty tree inside the run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Build {
    /// Full sha of HEAD of the repo containing the adapter workdir.
    pub commit: String,
    /// Git tree hash of `commit`. For a fetched game (`adapter fetch`) this is the pin in `adapter.toml`.
    /// Absent for a dirty tree (`snapshot`) and for runs recorded before it existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tree: Option<String>,
    /// The workdir relative to the repo root ("" or "sub/dir/").
    pub prefix: String,
    /// "snapshot" when the run carries its own copy of a dirty tree (`<run>/snapshot/`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<String>,
    /// Repo paths the snapshot holds: the workdir prefix plus the directories of adapter and
    /// renderer files outside it (e.g. "src/" and "gruesight/"). Empty means just the prefix.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
    /// The adapter argv the run was recorded with; empty in runs recorded before argv pinning
    /// (those use the live gruesight.toml).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub adapter: Vec<String>,
    /// The `prepare` argv at creation. Only meaningful when `adapter` is recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prepare: Option<Vec<String>>,
    /// The renderer config at creation. Only meaningful when `adapter` is recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub renderer: Option<RendererRecord>,
}

/// `[renderer]` as recorded in `Build`: frames and audio argv, and whether it logs to a file.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RendererRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frames: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub log: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TraceEvent {
    pub tick: u64,
    /// floor(tick * 1000 / tick_rate).
    pub t_ms: u64,
    pub kind: EventKind,
    pub span: Option<String>,
    pub data: Value,
    /// Provenance of `data` fields, as the adapter reported it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sources: Option<Sources>,
}

/// Core-reserved kinds, or a game kind declared in `Hello.event_kinds`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum EventKind {
    Core(CoreKind),
    Game(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CoreKind {
    /// An agent step. `tick` = tick before the step; data: `ActData`.
    Act,
    /// An oracle failure (later milestones).
    CheckFailed,
    /// Run closed; data: `RunEndData`.
    RunEnd,
    /// An autoplay policy decision at `tick`; data: `{action, buttons, latency_ms, policy, confidence?, probabilities?, invalid?, invalid_len?, invalid_raw?, error?}`.
    Decision,
    /// An autoplay planner goal at `tick`; data: `{text, summary?, trigger, latency_ms, planner, error?}`.
    Goal,
}

impl CoreKind {
    pub const ALL: [CoreKind; 5] = [
        CoreKind::Act,
        CoreKind::CheckFailed,
        CoreKind::RunEnd,
        CoreKind::Decision,
        CoreKind::Goal,
    ];

    pub fn name(self) -> &'static str {
        match self {
            CoreKind::Act => "act",
            CoreKind::CheckFailed => "check_failed",
            CoreKind::RunEnd => "run_end",
            CoreKind::Decision => "decision",
            CoreKind::Goal => "goal",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RunEndData {
    pub reason: EndReason,
    pub message: Option<String>,
    /// The step that failed (not in inputs.jsonl).
    pub attempted: Option<InputRecord>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EndReason {
    Quit,
    /// The store's `adapter_failed`, under the name the file format has always used. Replay does not
    /// hash-verify the tail of a run that ended this way.
    AdapterError,
    GoalReached,
    Lost,
    TickBudget,
    PlayerStuck,
    StepBudget,
    ClosedByHarness,
    TurnCap,
}
// Readers of `run_end` treat its presence as "closed" whatever the reason; only `adapter_error` has a
// meaning of its own (`Run::replay_inner`).

/// `manifest.json` of an evidence bundle (`<run>/bundles/<from>-<to>/`): everything a judge needs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Manifest {
    /// Run id (the run directory's name).
    pub run: String,
    pub game: String,
    pub game_version: String,
    pub git: Option<String>,
    pub seed: u32,
    pub start: String,
    pub mode: Mode,
    pub tick_rate: u32,
    pub from: u64,
    pub to: u64,
    pub from_s: f64,
    pub to_s: f64,
    /// RFC 3339 UTC.
    pub created: String,
    pub files: Vec<ManifestFile>,
    /// Ticks the perception/layout files (and frames) cover, ascending.
    pub sampled_ticks: Vec<u64>,
    /// Things a judge should know: missing checks.json, a silent video, a clamped range.
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ManifestFile {
    /// Relative to the bundle directory.
    pub path: String,
    pub kind: ManifestKind,
    /// The tick of a frame.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tick: Option<u64>,
    /// The tick range an audio or video file covers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ticks: Option<[u64; 2]>,
    pub bytes: u64,
    pub description: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ManifestKind {
    Trace,
    Perception,
    Layout,
    Checks,
    Frame,
    Audio,
    Video,
}

// ---------------------------------------------------------------- reviews (judge plugins)

/// What a judge plugin writes to `review.json`. List defects before the score; every defect
/// cites a verbatim quote from the run or an `evidence_ref` into the judge input folder.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Review {
    /// Rubric aspect, e.g. "staging-continuity".
    pub aspect: String,
    pub rubric_version: String,
    pub judge: JudgeId,
    /// Run id.
    pub run: String,
    /// Tick range judged, inclusive.
    pub range: [u64; 2],
    #[serde(default, deserialize_with = "lenient")]
    pub defects: Vec<Defect>,
    #[serde(default, deserialize_with = "lenient")]
    pub strengths: Vec<Strength>,
    /// 1..=5 against the rubric's anchors, or "not_assessable" when the evidence can't decide.
    pub score: Score,
    /// One-line verdict, e.g. "prototype: 3 tells".
    pub verdict: Option<String>,
    pub summary: String,
    /// Set by the core when an in-range check failure capped the judge's score at 3.
    pub capped: Option<Cap>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct JudgeId {
    pub name: String,
    pub model: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum Score {
    Value(#[schemars(range(min = 1, max = 5))] u8),
    NotAssessable(NotAssessable),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NotAssessable {
    NotAssessable,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Defect {
    pub description: String,
    /// Verbatim text from the projection or bundle (dialogue, HUD text, trace line).
    pub quote: Option<String>,
    pub tick: Option<u64>,
    /// Path inside the judge input folder, e.g. "bundle/frames/120.png" or "projection.md#scene-2".
    pub evidence_ref: Option<String>,
    pub severity: DefectSeverity,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum DefectSeverity {
    Minor,
    Major,
    Critical,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Strength {
    pub description: String,
    pub quote: Option<String>,
    pub tick: Option<u64>,
    pub evidence_ref: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Cap {
    /// The judge's own score before the cap.
    pub judge_score: u8,
    /// The check failures in range that set the cap.
    pub checks: Vec<String>,
}

impl Review {
    /// Contract rules serde can't express. `text` is the raw review.json (defects before score).
    pub fn validate(&self, text: &str) -> Result<(), String> {
        if let Score::Value(v) = self.score
            && !(1..=5).contains(&v)
        {
            return Err(format!("score {v} is outside 1..=5"));
        }
        if let Some((i, _)) = self
            .defects
            .iter()
            .enumerate()
            .find(|(_, d)| d.quote.is_none() && d.evidence_ref.is_none())
        {
            return Err(format!(
                "defect {} has neither a quote nor an evidence_ref",
                i + 1
            ));
        }
        if let (Some(d), Some(s)) = (text.find("\"defects\""), text.find("\"score\""))
            && d > s
        {
            return Err("list defects before the score".into());
        }
        if self.range[0] > self.range[1] {
            return Err("range is reversed".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn review_rules() {
        let text = r#"{"aspect":"pacing","rubric_version":"1","judge":{"name":"mock"},"run":"r","range":[0,60],
            "defects":[{"description":"d","quote":"Halt!","tick":10,"severity":"major"}],"score":2,"summary":"s"}"#;
        let r: Review = serde_json::from_str(text).unwrap();
        assert_eq!(r.score, Score::Value(2));
        r.validate(text).unwrap();
        let na: Review =
            serde_json::from_str(&text.replace(r#""score":2"#, r#""score":"not_assessable""#))
                .unwrap();
        assert_eq!(na.score, Score::NotAssessable(NotAssessable::NotAssessable));
        assert!(
            r.validate(
                &text
                    .replace(r#""score":2,"summary""#, r#""summary""#)
                    .replace(r#"{"aspect""#, r#"{"score":2,"aspect""#)
            )
            .is_err()
        );
        let bare: Review = serde_json::from_str(&text.replace(r#""quote":"Halt!","#, "")).unwrap();
        assert!(bare.validate(text).unwrap_err().contains("neither a quote"));
        assert!(
            serde_json::from_str::<Review>(&text.replace(r#""score":2"#, r#""score":"great""#))
                .is_err()
        );
    }

    #[test]
    fn request_wire_shape() {
        let r = Request {
            id: 3,
            op: Op::Step {
                buttons: vec!["right".into()],
                frames: 30,
            },
        };
        assert_eq!(
            serde_json::to_value(&r).unwrap(),
            json!({"id":3,"op":"step","buttons":["right"],"frames":30})
        );
        let r = Request {
            id: 1,
            op: Op::Hello,
        };
        assert_eq!(
            serde_json::to_value(&r).unwrap(),
            json!({"id":1,"op":"hello"})
        );
    }

    #[test]
    fn response_envelope() {
        let ok: Response = serde_json::from_str(r#"{"id":2,"ok":{"tick":0}}"#).unwrap();
        assert_eq!(ok.outcome, Outcome::Ok(json!({"tick":0})));
        let err: Response =
            serde_json::from_str(r#"{"error":{"code":"bad_request","message":"x"}}"#).unwrap();
        assert_eq!(err.id, None);
        assert!(matches!(
            err.outcome,
            Outcome::Error(AdapterError {
                code: ErrorCode::BadRequest,
                ..
            })
        ));
    }

    #[test]
    fn event_kind_core_vs_game() {
        let k: EventKind = serde_json::from_str(r#""run_end""#).unwrap();
        assert_eq!(k, EventKind::Core(CoreKind::RunEnd));
        let k: EventKind = serde_json::from_str(r#""coin""#).unwrap();
        assert_eq!(k, EventKind::Game("coin".into()));
        for c in CoreKind::ALL {
            assert_eq!(serde_json::to_value(c).unwrap(), json!(c.name()));
        }
    }

    #[test]
    fn standard_events_parse_by_kind() {
        let e = StandardEvent::parse(
            StandardKind::DialogueLine,
            &json!({"speaker":"Meera","line":"Hi","page":1}),
        )
        .unwrap();
        assert_eq!(
            e,
            StandardEvent::DialogueLine {
                speaker: Some("Meera".into()),
                line: "Hi".into(),
                page: Some(1),
                pages: None
            }
        );
        let bad = |d| StandardEvent::parse(StandardKind::DialogueLine, &d).is_err();
        assert!(bad(json!({"line":"x","page":0})));
        assert!(bad(json!({"line":"x","page":1,"pages":0})));
        assert!(bad(json!({"line":"x","page":3,"pages":2})));
        assert!(bad(json!({"line":"x","page":"1"})));
        assert!(!bad(json!({"line":"x","page":2,"pages":2})));
        assert!(!bad(json!({"line":"x","pages":2})));
        assert!(
            StandardEvent::parse(StandardKind::Scene, &json!({"phase":"open"})).is_err(),
            "scene needs place"
        );
        assert!(
            StandardEvent::parse(
                StandardKind::MusicCue,
                &json!({"track":"t","action":"pause"})
            )
            .is_err()
        );
        // every kind has a variant: minimal data with all required fields
        let minimal = json!({"place":"p","actor":"a","line":"l","picked":"x","text":"t","challenge":"c","track":"t","action":"start","name":"n"});
        for k in StandardKind::ALL {
            StandardEvent::parse(k, &minimal).unwrap_or_else(|e| panic!("{k:?}: {e}"));
        }
    }

    #[test]
    fn lua_style_optionals_and_lists() {
        // nil fields dropped, empty lists omitted
        let e: Event = serde_json::from_str(r#"{"tick":5,"kind":"coin"}"#).unwrap();
        assert_eq!(e.span, None);
        assert_eq!(e.data, json!({}));
        assert_eq!(e.sources, None);
        let s: StepResponse = serde_json::from_str(r#"{"tick":5}"#).unwrap();
        assert!(s.events.is_empty());
        // empty Lua tables encoded either way
        let k: EventKindDecl =
            serde_json::from_str(r#"{"kind":"k","description":"d","fields":[]}"#).unwrap();
        assert!(k.fields.is_empty());
        let p: Perception = serde_json::from_str(
            r#"{"tick":1,"t_ms":16.6,"mode":"blind","text":"t","ui":[],"entities":{},"sounds":{}}"#,
        )
        .unwrap();
        assert_eq!(p.ui, Ui::default());
        assert!(p.entities.is_empty());
        let s: StepResponse = serde_json::from_str(r#"{"tick":5,"events":{}}"#).unwrap();
        assert!(s.events.is_empty());
        // non-empty values still have to match
        assert!(serde_json::from_str::<StepResponse>(r#"{"tick":5,"events":{"a":1}}"#).is_err());
        // floats are not integers
        assert!(serde_json::from_str::<StepResponse>(r#"{"tick":5.0}"#).is_err());
    }
}

/// One (observation, goal, action) training pair from `gruesight export-imitation`.
///
/// For an autoplay example, `tick`, `t_s`, `observation` (tick, text, ui), `goal`, `summary`,
/// `deltas`, `actions` and `last_action` are exactly the fields of the policy input the policy was
/// given at that decision (`autoplay/policy-input.json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ImitationExample {
    /// Run directory name.
    pub run: String,
    pub game: String,
    pub tick: u64,
    pub t_s: f64,
    pub source: ImitationSource,
    /// What the agent saw: for autoplay the perception at tick - reaction, for act the one at `tick`.
    pub observation: ImitationObservation,
    /// Who and what produced the example, so data from different builds, policies and cores can be told apart.
    pub provenance: ExampleProvenance,
    /// Autoplay: the goal in force at `tick` ("" when no planner has spoken); act: null.
    pub goal: Option<String>,
    /// Autoplay: the planner's running summary ("" when none); act: null.
    pub summary: Option<String>,
    /// Autoplay: the policy's own answer, an entry of `actions` (`keep` stays `keep`; an invalid
    /// answer is recorded as `keep`, with `invalid` set). Act: the buttons joined "+" ("none" if empty).
    pub action: String,
    /// The buttons actually held for the interval or act (`keep` resolved to the last applied action).
    #[serde(default)]
    pub buttons: Vec<String>,
    /// The autoplay action enum (combos mode).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actions: Option<Vec<String>>,
    /// Buttons mode: the allowed buttons (the policy input's `buttons`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed_buttons: Option<Vec<String>>,
    /// Buttons mode: the set held during the previous interval (the policy input's `held`; empty for an invocation's first decision).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held_before: Option<Vec<String>>,
    /// Buttons mode: the held set the policy chose for the interval (same as `buttons`; `action` is it joined "+").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held: Option<Vec<String>>,
    /// Autoplay: the rolling observation deltas the policy was given, oldest first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deltas: Option<Vec<Value>>,
    /// Autoplay: the action applied by the previous decision of the same autoplay invocation (`none` for its first).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_action: Option<String>,
    /// The policy's own confidence in `action`, 0..=1, when it gave one (autoplay).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f64>,
    /// The policy's probabilities (autoplay), when it gave a valid vector. Combos: over the allowed actions, and `confidence` is
    /// `probabilities[action]`. Buttons: `p_hold` per allowed button, and `confidence` is the MIN over buttons of p(chosen answer).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probabilities: Option<std::collections::BTreeMap<String, f64>>,
    /// The policy's answer was invalid (or errored) and `keep` was applied instead; only with `--include-invalid`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub invalid: bool,
    /// Frames of the act (act runs only).
    pub frames: Option<u32>,
    /// Game event kinds in the following interval (the decision interval, or the act's frames).
    pub outcome: Vec<String>,
    /// The challenge bracket this example falls in, with its result; null outside any bracket
    /// (or when the adapter maps no `attempt`/`success`/`fail` events).
    pub challenge: Option<ChallengeContext>,
    /// Autoplay: the genre primer (tagged `profile`) the policy input carried; absent without a profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub primer: Option<String>,
}

/// The challenge bracket (attempt -> success/fail, as in the gameplay projection's "Decisions per
/// challenge") enclosing an example, and how it turned out.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ChallengeContext {
    pub name: String,
    /// Tick the bracket opened at.
    pub start_tick: u64,
    /// The bracket opened at a `fail` with no `attempt` seen for that challenge.
    pub inferred: bool,
    pub result: ChallengeResult,
    /// Tick of the `success`/`fail` (or replacing `attempt`) that closed it; absent when unresolved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_tick: Option<u64>,
    /// How many times the same challenge was bracketed again later in the run. For a `fail` this is
    /// the fail-then-retry count.
    pub retries: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ChallengeResult {
    /// Closed by the challenge's `success`.
    Success,
    /// Closed by a `fail`.
    Fail,
    /// Replaced by a new `attempt` with no `success`/`fail` in between.
    Superseded,
    /// Still open at the end of the run.
    Unresolved,
}

/// Where an exported example comes from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ExampleProvenance {
    /// Autoplay: the policy plugin's name (from the `decision` event).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<String>,
    /// Autoplay: the policy's `model` setting (from `autoplay/config.json`); absent for runs whose
    /// config predates it, and for plugins without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The game commit the run is pinned to (`header.build.commit`); absent on unpinned runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_commit: Option<String>,
    /// The core that recorded the run (`header.core`); absent on runs recorded before it existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub core: Option<CoreStamp>,
    /// The perception mode of `observation` (the export's `--mode`, else the run's own).
    pub mode: Mode,
    /// The observation is strict-filtered.
    pub strict: bool,
    /// The fact channels on for this observation (`told`, `experience`); absent on legacy runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub facts: Option<Vec<String>>,
    pub seed: u32,
    pub start: String,
    /// Set on forked runs: the run and tick they were cut from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<ParentRef>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ImitationSource {
    Autoplay,
    Act,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ImitationObservation {
    /// Tick the observation was taken at.
    pub tick: u64,
    pub text: String,
    pub ui: Ui,
    /// The perception's lines with their provenance (`source`, `rule`), strict-filtered on strict
    /// runs, so training can drop authored text. Absent when the adapter reports no `lines`.
    /// `text` is their join.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lines: Option<Vec<Line>>,
}
