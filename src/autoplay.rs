//! `playtrace autoplay`: a fixed-cadence decision loop in game time. A policy plugin picks one
//! action from a closed enum every interval (seeing the observation from `reaction` ago); an
//! optional planner plugin sets the goal. The world is frozen while plugins run.

use crate::check::{center, player};
use crate::command::{TapSpec, tap_loop};
use crate::config::{Game, JudgeConfig};
use crate::experience;
use crate::facts::{self, Facts, View};
use crate::notebook::{self, Notes};
use crate::protocol::*;
use crate::provenance;
use crate::run::Run;
use anyhow::{Context, Result, bail};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;
use std::process::Command;
use std::time::Instant;

/// Consecutive failures of one plugin kind before the loop gives up.
const MAX_FAILS: u32 = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Trigger {
    Scene,
    Objective,
    Stuck,
}

/// What a policy decides each interval.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, clap::ValueEnum)]
pub enum Space {
    /// One yes/no "hold this button for the next interval?" per allowed button (the game controller).
    #[default]
    Buttons,
    /// One action from the closed enum: `none`, `keep`, each button and combos up to `--combo`.
    Combos,
}

impl Space {
    pub fn name(self) -> &'static str {
        match self {
            Space::Buttons => "buttons",
            Space::Combos => "combos",
        }
    }
}

pub struct Opts {
    pub space: Space,
    /// Buttons of `hello.buttons` the policy may not hold (buttons mode).
    pub exclude_buttons: Vec<String>,
    /// Keep `start`, `select`, `pause` and `menu` in the buttons-mode allowed list (masked by default).
    pub allow_menu_buttons: bool,
    pub policy: String,
    pub planner: Option<String>,
    pub interval_s: f64,
    pub reaction_s: f64,
    pub window: usize,
    pub summarize_at: usize,
    pub planner_on: Vec<Trigger>,
    pub planner_every_s: f64,
    pub planner_min_gap_s: f64,
    pub max_time_s: f64,
    pub combo: usize,
    pub strict: bool,
    /// Keep the text of an invalid policy reply in the trace (default: only its length).
    pub keep_invalid_raw: bool,
    /// `--facts` for this invocation (default: the run's recorded channels).
    pub facts: Option<Facts>,
    /// `--notes`: whether the planner (and the policy) are shown the notebook.
    pub notes: Notes,
    /// `--notebook PATH`: the arm namespace (default `<runs_dir>/notebook.jsonl`).
    pub notebook: Option<std::path::PathBuf>,
    /// `--auto-advance BUTTON` (or `auto`): the harness presses through dialogue instead of the policy.
    pub auto_advance: Option<String>,
}

/// The button `--auto-advance` presses: the one named, or for `auto` the first of confirm, interact, jump,
/// shoot that the game has.
pub fn resolve_advance_button(spec: &str, buttons: &[String]) -> Result<String> {
    if spec != "auto" {
        if !buttons.iter().any(|b| b == spec) {
            bail!("--auto-advance {spec:?} is not one of the game's buttons {buttons:?}");
        }
        return Ok(spec.to_string());
    }
    ["confirm", "interact", "jump", "shoot"]
        .iter()
        .find(|c| buttons.iter().any(|b| b == *c))
        .map(|c| c.to_string())
        .with_context(|| format!("--auto-advance cannot pick a button among {buttons:?}; name one"))
}

/// "0.25s", "250ms", "5s" or bare seconds.
pub fn parse_secs(s: &str) -> Result<f64, String> {
    let (num, scale) = match s.strip_suffix("ms") {
        Some(n) => (n, 0.001),
        None => (s.strip_suffix('s').unwrap_or(s), 1.0),
    };
    match num.trim().parse::<f64>() {
        Ok(v) if v >= 0.0 && v.is_finite() => Ok(v * scale),
        _ => Err(format!(
            "expected a duration like 0.25s, 250ms or 5 (seconds), got {s:?}"
        )),
    }
}

/// The configured plugins, looked up before any run is created.
pub fn plugins(game: &Game, o: &Opts) -> Result<(JudgeConfig, Option<JudgeConfig>)> {
    let find =
        |kind: &str, map: &BTreeMap<String, JudgeConfig>, name: &str| -> Result<JudgeConfig> {
            let jc = map.get(name).with_context(|| {
                format!(
                    "no [{kind}.{name}] in playtrace.toml (have: {:?})",
                    map.keys().collect::<Vec<_>>()
                )
            })?;
            if jc.cmd.is_empty() {
                bail!("[{kind}.{name}]: cmd must name a command");
            }
            Ok(jc.clone())
        };
    let policy = find("policies", &game.cfg.policies, &o.policy)?;
    let planner = o
        .planner
        .as_deref()
        .map(|n| find("planners", &game.cfg.planners, n))
        .transpose()?;
    if o.interval_s <= 0.0 || o.max_time_s <= 0.0 || o.combo == 0 {
        bail!("--interval and --max-time must be > 0 and --combo >= 1");
    }
    Ok((policy, planner))
}

/// "none", "keep", each button, then every combination of 2..=combo buttons in `hello.buttons`
/// order joined with "+".
pub fn action_space(buttons: &[String], combo: usize) -> Vec<String> {
    let mut out = vec!["none".to_string(), "keep".to_string()];
    let mut level: Vec<(usize, String)> = buttons
        .iter()
        .enumerate()
        .map(|(i, b)| (i, b.clone()))
        .collect();
    for k in 1..=combo.min(buttons.len()) {
        out.extend(level.iter().map(|(_, s)| s.clone()));
        if k < combo {
            level = level
                .iter()
                .flat_map(|(i, s)| {
                    buttons
                        .iter()
                        .enumerate()
                        .skip(i + 1)
                        .map(move |(j, b)| (j, format!("{s}+{b}")))
                })
                .collect();
        }
    }
    out
}

#[derive(Default)]
struct Stats {
    decisions: u32,
    invalid: u32,
    policy_errors: u32,
    policy_ms: u64,
    planner_calls: BTreeMap<String, u32>,
    planner_errors: u32,
    planner_ms: u64,
    /// `--auto-advance`: harness presses and the game ticks they covered.
    advance_presses: u32,
    advance_ticks: u64,
}

/// Run a plugin: `cmd... <input> <output>` in the run dir. Returns the raw output text.
fn call(dir: &Path, jc: &JudgeConfig, stem: &str, input: &Value) -> (Result<String, String>, u64) {
    let (inp, out) = (
        dir.join("autoplay").join(format!("{stem}-input.json")),
        dir.join("autoplay").join(format!("{stem}-output.json")),
    );
    let t0 = Instant::now();
    let run = || -> Result<String> {
        std::fs::write(&inp, serde_json::to_string_pretty(input)?)?;
        let _ = std::fs::remove_file(&out);
        let mut cmd = Command::new(&jc.cmd[0]);
        cmd.args(&jc.cmd[1..]).arg(&inp).arg(&out).current_dir(dir);
        if let Some(m) = &jc.model {
            cmd.env("PLAYTRACE_MODEL", m);
        }
        let o = cmd
            .output()
            .with_context(|| format!("running {:?}", jc.cmd[0]))?;
        if !o.status.success() {
            bail!(
                "{} ({}): {}",
                jc.cmd[0],
                o.status,
                String::from_utf8_lossy(&o.stderr)
                    .trim()
                    .chars()
                    .take(300)
                    .collect::<String>()
            );
        }
        std::fs::read_to_string(&out)
            .with_context(|| format!("plugin exited 0 but wrote no {}", out.display()))
    };
    let r = run().map_err(|e| format!("{e:#}"));
    (r, t0.elapsed().as_millis() as u64)
}

/// The plugin's command with its script kept in the run (`autoplay/plugins/<sha>-<name>`), named in place of its path: what a plugin asks its model is made from the
/// recorded state by this code, so the run can answer "what was the model asked" when the plugin has changed. Only scripts are copied, never another file the command names.
fn keep_plugin(dir: &Path, jc: &JudgeConfig) -> Result<Vec<String>> {
    jc.cmd
        .iter()
        .map(|arg| {
            let p = dir.join(arg); // where the plugin runs
            if !p.is_file()
                || !matches!(
                    p.extension().and_then(|e| e.to_str()),
                    Some("py" | "js" | "mjs" | "ts" | "sh" | "rb")
                )
            {
                return Ok(arg.clone());
            }
            let bytes = std::fs::read(&p).with_context(|| p.display().to_string())?;
            let name = format!(
                "plugins/{}-{}",
                &crate::notebook::sha_hex(&bytes)[..12],
                p.file_name().unwrap_or_default().to_string_lossy()
            );
            let to = dir.join("autoplay").join(&name);
            std::fs::create_dir_all(dir.join("autoplay/plugins"))?;
            std::fs::write(&to, &bytes).with_context(|| to.display().to_string())?;
            Ok(name)
        })
        .collect()
}

/// Append one plugin reply to `autoplay/turns.jsonl`, the record the model turns are stored from (`crate::turns`). A plugin may
/// add `usage` to its output: `{model, input_tokens, output_tokens, cost_usd}`, each optional and as its provider reported it.
/// A call that returned nothing is no turn: its error is on the decision or goal. An
/// unusable reply is recorded without its text, since it may hold the model's reasoning.
fn record_turn(
    dir: &Path,
    role: &str,
    tick: u64,
    jc: &JudgeConfig,
    ms: u64,
    raw: &Result<String, String>,
    usable: bool,
) -> Result<()> {
    let Ok(raw) = raw else { return Ok(()) };
    let mut v: Value = serde_json::from_str(raw).unwrap_or_default();
    let usage = v
        .as_object_mut()
        .and_then(|m| m.remove("usage"))
        .unwrap_or_default();
    let mut line = json!({"role": role, "tick": tick, "t_wall": humantime::format_rfc3339_millis(std::time::SystemTime::now()).to_string(), "model_requested": jc.model, "latency_ms": ms, "usage": usage});
    if usable {
        line["reply"] = json!(v.to_string());
    }
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("autoplay/turns.jsonl"))?;
    writeln!(f, "{line}")?;
    Ok(())
}

fn lines_of(p: &Perception) -> Vec<String> {
    match &p.lines {
        Some(l) => l.iter().map(|l| l.text.clone()).collect(),
        None => p.text.split('\n').map(String::from).collect(),
    }
}

fn name_of(e: &Entity) -> String {
    e.name.clone().unwrap_or_else(|| e.id.clone())
}

/// Buttons masked by default in buttons mode: a policy that opens a pause menu can get stuck in it.
/// `confirm` and `interact` are never masked (dialogue needs them).
const MENU_BUTTONS: [&str; 4] = ["start", "select", "pause", "menu"];
const DPAD: [&str; 4] = ["up", "down", "left", "right"];

/// The buttons the policy decides on: `hello.buttons` minus `--exclude-buttons` and (unless allowed) the menu buttons,
/// in `hello.buttons` order.
pub fn allowed_buttons(
    all: &[String],
    exclude: &[String],
    allow_menu: bool,
) -> Result<Vec<String>> {
    if let Some(x) = exclude.iter().find(|x| !all.contains(x)) {
        bail!("--exclude-buttons: {x:?} is not one of the game's buttons {all:?}");
    }
    let masked =
        |b: &String| exclude.contains(b) || (!allow_menu && MENU_BUTTONS.contains(&b.as_str()));
    let out: Vec<String> = all.iter().filter(|b| !masked(b)).cloned().collect();
    if out.is_empty() {
        bail!("--exclude-buttons leaves no button to decide on");
    }
    Ok(out)
}

/// `{"hold": {button: bool}}` with exactly the allowed buttons (a missing or unknown key, or a non-bool, is invalid):
/// the held set in `allowed` order.
fn parse_hold(v: &Value, allowed: &[String]) -> Option<Vec<String>> {
    let m = v.get("hold")?.as_object()?;
    if m.len() != allowed.len() {
        return None;
    }
    let mut out = vec![];
    for b in allowed {
        if m.get(b)?.as_bool()? {
            out.push(b.clone());
        }
    }
    Some(out)
}

/// Opposite directions cancel: left+right both dropped, up+down both dropped (games resolve them differently).
pub fn cancel_opposites(held: &[String]) -> Vec<String> {
    let has = |b: &str| held.iter().any(|h| h == b);
    held.iter()
        .filter(|h| {
            !matches!(
                (
                    h.as_str(),
                    has("left") && has("right"),
                    has("up") && has("down")
                ),
                ("left" | "right", true, _) | ("up" | "down", _, true)
            )
        })
        .cloned()
        .collect()
}

/// After an invalid or failed answer only the d-pad buttons of the last hold carry on; jump, attack etc. are released.
pub fn dpad_only(held: &[String], allowed: &[String]) -> Vec<String> {
    held.iter()
        .filter(|b| DPAD.contains(&b.as_str()) && allowed.contains(b))
        .cloned()
        .collect()
}

/// `{button: p_hold}` over exactly the allowed buttons, each a finite number in 0..=1.
fn valid_hold_probabilities(p: &Value, allowed: &[String]) -> Option<BTreeMap<String, f64>> {
    let m = p.as_object()?;
    if m.len() != allowed.len() {
        return None;
    }
    allowed
        .iter()
        .map(|b| {
            Some((
                b.clone(),
                m.get(b)?.as_f64().filter(|x| (0.0..=1.0).contains(x))?,
            ))
        })
        .collect()
}

/// MIN over buttons of p(chosen answer): p_hold if held, else 1 - p_hold. It flags the least certain
/// button and, unlike the product, does not shrink with the number of buttons; the full vector is
/// stored so the product or entropy can be derived later.
pub fn hold_confidence(probs: &BTreeMap<String, f64>, held: &[String]) -> f64 {
    probs
        .iter()
        .map(|(b, p)| if held.contains(b) { *p } else { 1.0 - p })
        .fold(1.0, f64::min)
}

/// An object of finite numbers in 0..=1 keyed by allowed actions, summing to 1 +/- 0.05.
fn valid_probabilities(p: &Value, actions: &[String]) -> Option<BTreeMap<String, f64>> {
    let m = p.as_object()?;
    let mut out = BTreeMap::new();
    for (k, v) in m {
        let x = v.as_f64().filter(|x| (0.0..=1.0).contains(x))?;
        if !actions.contains(k) {
            return None;
        }
        out.insert(k.clone(), x);
    }
    ((out.values().sum::<f64>() - 1.0).abs() <= 0.05).then_some(out)
}

pub(crate) fn short(s: &str, n: usize) -> String {
    if s.chars().count() > n {
        s.chars().take(n - 3).collect::<String>() + "..."
    } else {
        s.to_string()
    }
}

/// What changed between two observations plus the game events in between, compactly.
pub(crate) fn delta(prev: &Perception, cur: &Perception, events: Vec<String>) -> Value {
    let mut d = Map::new();
    d.insert("tick".into(), json!(cur.tick));
    let (a, b) = (lines_of(prev), lines_of(cur));
    let added: Vec<&String> = b.iter().filter(|l| !a.contains(l)).collect();
    let removed: Vec<&String> = a.iter().filter(|l| !b.contains(l)).collect();
    if !added.is_empty() || !removed.is_empty() {
        d.insert("lines".into(), json!({"added": added, "removed": removed}));
    }
    let names = |p: &Perception| p.entities.iter().map(name_of).collect::<BTreeSet<_>>();
    let (pn, cn) = (names(prev), names(cur));
    let appeared: Vec<&String> = cn.difference(&pn).collect();
    let gone: Vec<&String> = pn.difference(&cn).collect();
    let moved: Vec<String> = cur
        .entities
        .iter()
        .filter_map(|e| {
            let before = prev.entities.iter().find(|p| p.id == e.id)?;
            let ((x0, y0), (x1, y1)) =
                (center(before.screen.as_ref()?), center(e.screen.as_ref()?));
            let (dx, dy) = (x1 - x0, y1 - y0);
            if dx.hypot(dy) <= 8.0 {
                return None;
            }
            let (dir, n) = if dx.abs() >= dy.abs() {
                (if dx < 0.0 { "left" } else { "right" }, dx.abs())
            } else {
                (if dy < 0.0 { "up" } else { "down" }, dy.abs())
            };
            Some(format!("{} moved {dir} {}px", name_of(e), n.round()))
        })
        .collect();
    if !appeared.is_empty() || !gone.is_empty() || !moved.is_empty() {
        d.insert(
            "entities".into(),
            json!({"appeared": appeared, "disappeared": gone, "moved": moved}),
        );
    }
    let mut ui = vec![];
    if prev.ui.objective != cur.ui.objective {
        ui.push(format!(
            "objective: {}",
            cur.ui.objective.as_deref().unwrap_or("(none)")
        ));
    }
    if prev.ui.dialogue != cur.ui.dialogue {
        ui.push(match &cur.ui.dialogue {
            Some(dl) => format!(
                "dialogue: {}{}",
                dl.speaker
                    .as_ref()
                    .map(|s| format!("{s}: "))
                    .unwrap_or_default(),
                dl.line
            ),
            None => "dialogue closed".into(),
        });
    }
    ui.extend(
        cur.ui
            .prompts
            .iter()
            .filter(|p| !prev.ui.prompts.contains(p))
            .map(|p| format!("prompt: {p}")),
    );
    ui.extend(
        prev.ui
            .prompts
            .iter()
            .filter(|p| !cur.ui.prompts.contains(p))
            .map(|p| format!("prompt gone: {p}")),
    );
    if !ui.is_empty() {
        d.insert("ui".into(), json!(ui));
    }
    if !events.is_empty() {
        d.insert("events".into(), json!(events));
    }
    Value::Object(d)
}

/// The policy's observation: told and strict filtering applied, then the EXPERIENCE lines (part of `text`).
pub(crate) fn observation(p: &Perception, v: &View, exp: &[String]) -> Value {
    json!({"tick": p.tick, "text": provenance::view_text(p, v, exp), "ui": provenance::seen(p, v).ui})
}

/// One game event as the delta lists it: "kind data", strict-filtered, at most 100 chars.
pub(crate) fn event_note(
    kind: &str,
    data: &Value,
    sources: &Option<Sources>,
    strict: bool,
) -> String {
    let data = if strict {
        provenance::strict_data(data, sources)
    } else {
        data.clone()
    };
    short(&format!("{kind} {data}"), 100)
}

/// The action-space part of a policy input.
pub(crate) enum PolicyActions<'a> {
    Combos {
        actions: &'a [String],
        last_action: &'a str,
    },
    /// `buttons`: the allowed list; `held`: the set held during the previous interval.
    Buttons {
        buttons: &'a [String],
        held: &'a [String],
    },
}

/// What the policy is given at one decision. The one place this shape is built: `autoplay` calls
/// it live, `export-imitation` calls it again from replayed state, so an exported example carries
/// exactly what the policy saw. `obs` is the (stale) observation, `deltas` the kept window.
#[allow(clippy::too_many_arguments)]
pub(crate) fn policy_input<'a>(
    tick: u64,
    hz: u64,
    goal: &str,
    summary: &str,
    deltas: impl IntoIterator<Item = &'a Value>,
    obs: &Perception,
    view: &View,
    exp: &[String],
    extras: &Extras,
    space: PolicyActions,
) -> Value {
    let mut v = json!({
        "tick": tick, "t_s": tick as f64 / hz as f64, "goal": goal, "summary": summary, "deltas": deltas.into_iter().collect::<Vec<_>>(),
        "observation": observation(obs, view, exp),
    });
    if let Some(p) = extras.primer {
        v["primer"] = json!({"src": facts::PRIMER_TAG, "text": p});
    }
    if let Some(n) = extras.notes {
        v["notes"] = json!(n);
    }
    match space {
        PolicyActions::Combos {
            actions,
            last_action,
        } => {
            v["actions"] = json!(actions);
            v["last_action"] = json!(last_action);
        }
        // ponytail: no analog axes. If an adapter ever declares axes, ask for them with the systemone `score` type then.
        PolicyActions::Buttons { buttons, held } => {
            v["buttons"] = json!(buttons);
            v["held"] = json!(held);
        }
    }
    v
}

/// What a policy input carries besides the observation: the genre primer (tagged `profile`) and the NOTES block.
#[derive(Default)]
pub(crate) struct Extras<'a> {
    pub primer: Option<&'a str>,
    pub notes: Option<&'a str>,
}

/// Whether the game reports a dialogue or cutscene in progress: a dialogue box on screen, or the last
/// `controls` event said locked. A pending choice is not "open": the policy or planner decides it.
fn dialogue_open(run: &mut Run, p: &Perception) -> bool {
    if !p.ui.choices.is_empty() {
        return false;
    }
    p.ui.dialogue.is_some() || controls_locked(&run.dir)
}

/// The last `controls` event of the trace says locked (games without such a kind are never locked).
fn controls_locked(dir: &Path) -> bool {
    let Ok(t) = std::fs::read_to_string(dir.join(crate::run::TRACE)) else {
        return false;
    };
    t.lines()
        .rev()
        .filter(|l| l.contains("\"kind\":\"controls\""))
        .find_map(|l| serde_json::from_str::<Value>(l).ok())
        .is_some_and(|v| v["data"]["locked"] == json!(true))
}

/// Most presses in one `--auto-advance` stretch before the policy gets a turn anyway (a dialogue that
/// never closes must not hang the run).
const MAX_ADVANCE_PRESSES: u32 = 300;
/// And in one autoplay invocation.
const MAX_ADVANCE_TOTAL: u32 = 3000;

/// `--auto-advance`: press `button` with the paced `tap` rule while dialogue is open, one press at a time,
/// stopping at a choice or when the dialogue closes. The presses are harness steps (tagged in the trace),
/// not decisions. Returns the presses made.
fn advance(run: &mut Run, button: &str) -> Result<u32> {
    let wait = (10.0 * f64::from(run.header.tick_rate)) as u32;
    let mut presses = 0;
    // a game that reports its controls ends the stretch the moment they come back, even mid-wait for a page
    let unlock = crate::command::Until::parse("controls[locked=false]", &run.hello).ok();
    run.harness = true;
    let res = (|| -> Result<()> {
        while presses < MAX_ADVANCE_PRESSES {
            let p = run.perceive()?;
            if !dialogue_open(run, &p) {
                break;
            }
            let out = tap_loop(
                run,
                &TapSpec {
                    button,
                    until: unlock.as_ref(),
                    max: 1,
                    press: 1,
                    release: 1,
                    paced: true,
                    wait,
                },
            )?;
            presses += out.taps;
            if out.hit.is_some() || run.closed {
                break; // a choice event: the policy picks (or a step spent the budget: nothing more runs)
            }
        }
        Ok(())
    })();
    run.harness = false;
    res.map(|()| presses)
}

pub fn run(run: &mut Run, game: &Game, o: &Opts) -> Result<()> {
    // Each step autoplay makes is its own step in the run store; its `decision` and `goal` rows ride with the next one.
    run.autocommit = true;
    let (policy_jc, planner_jc) = plugins(game, o)?;
    let (stuck_s, stuck_px) = (
        game.cfg.checks.stuck_s,
        game.cfg.checks.stuck_bucket_px.max(1.0),
    );
    let wall = Instant::now();
    let hz = u64::from(run.header.tick_rate);
    let ticks = |s: f64| (s * hz as f64).round() as u64;
    let interval = ticks(o.interval_s).max(1);
    let reaction = ticks(o.reaction_s).min(interval - 1);
    let max_ticks = ticks(o.max_time_s);
    let every = ticks(o.planner_every_s);
    let min_gap = ticks(o.planner_min_gap_s);
    let dir = std::path::absolute(&run.dir)?;
    std::fs::create_dir_all(dir.join("autoplay"))?;
    let buttons_mode = o.space == Space::Buttons;
    let allowed = if buttons_mode {
        allowed_buttons(&run.hello.buttons, &o.exclude_buttons, o.allow_menu_buttons)?
    } else {
        run.hello.buttons.clone()
    };
    let actions = if buttons_mode {
        vec![]
    } else {
        action_space(&run.hello.buttons, o.combo)
    };
    let std_kinds: BTreeMap<String, StandardKind> = run
        .hello
        .event_kinds
        .iter()
        .filter_map(|k| k.standard.map(|s| (k.kind.clone(), s)))
        .collect();
    // what the agent sees: the invocation's `--facts`, else the run's recorded channels (hints are `told:` tagged or authored)
    // a `--told-file` run keeps its told lines off when `--facts` overrides the channels (as `View::of_run` does)
    let facts = o.facts.map_or_else(
        || Facts::of(&run.header),
        |f| Facts {
            told_lines: run.header.told_override.is_none(),
            ..f
        },
    );
    let view = View::new(o.strict, facts);
    let hints: Vec<String> = facts::visible_hints(facts::run_hints(&run.header, &run.hello), &view)
        .into_iter()
        .cloned()
        .collect();
    let primer = facts::primer(&run.header);
    let advance_button = o
        .auto_advance
        .as_deref()
        .map(|b| resolve_advance_button(b, &run.hello.buttons))
        .transpose()?;
    let reader = o.notes.on().then(|| {
        notebook::Reader::new(
            notebook::path_for(game, o.notebook.as_deref()),
            game.runs_dir(),
            &run.header,
        )
        .strict(o.strict)
    });

    let mut start = run.tick;
    let mut st = Stats::default();
    let mut advance_skip: Option<u64> = None; // a tick where auto-advance gave up: the policy gets this turn

    // One pass of 'inv is one invocation segment. Auto-advance ends a segment like a resume would: the
    // stretch's presses are not decisions, so goal, window and held buttons start afresh after it.
    'inv: loop {
        let seg = Segment {
            interval,
            reaction,
            advance: advance_button.as_deref(),
            facts,
        };
        // the notebook as it stands now, frozen for this segment (planner appends show from the next one)
        let notes_meta = reader.as_ref().map(|r| r.snapshot(&dir)).transpose()?;
        let notes_block: Option<String> = match (&reader, &notes_meta) {
            (Some(r), Some((n, sha))) => notebook::snapshot_lines(&dir, sha, *n)
                .and_then(|l| r.block(&l))
                .map(crate::player_text::PlayerText::into_string),
            _ => None,
        };
        write_config(
            &dir,
            run.tick,
            o,
            &seg,
            &actions,
            &allowed,
            &policy_jc,
            planner_jc.as_ref(),
            notes_meta.as_ref().map(|(n, s)| (*n, s.as_str())),
        )?;
        let notes_tag = |on: bool| {
            notes_meta
                .as_ref()
                .filter(|_| on)
                .map(|(n, sha)| json!({"n": n, "sha256": sha}))
        };

        let (mut goal, mut summary) = (String::new(), String::new());
        let mut window: VecDeque<Value> = VecDeque::new();
        let mut recent: VecDeque<Value> = VecDeque::new();
        let mut held: Vec<String> = vec![]; // the buttons applied last interval (empty at the start of a segment)
        let mut pending: Vec<String> = vec![];
        let (mut scene_seen, mut objective_seen, mut std_since_check) = (false, false, false);
        let mut planner_at: Option<(u64, Option<String>)> = None; // (tick, ui.objective) of the last planner call
        let mut review_at = None;
        let mut stuck: Option<((i64, i64), u64)> = None;
        let mut chars_since_summary = 0usize;
        let (mut policy_fails, mut planner_fails) = (0u32, 0u32);
        let mut obs = run.perceive()?; // the first decision has no older observation
        let mut obs_exp = experience::lines(&dir, &run.header, facts, run.tick)?;

        while run.tick - start < max_ticks {
            let t = run.tick;
            if let Some(button) = advance_button.as_deref()
                && advance_skip != Some(t)
                && st.advance_presses < MAX_ADVANCE_TOTAL
            {
                let p = run.perceive()?;
                if dialogue_open(run, &p) {
                    let n = advance(run, button)?;
                    st.advance_presses += n;
                    st.advance_ticks += run.tick - t;
                    if run.closed {
                        break 'inv; // a press spent the step budget
                    }
                    start += run.tick - t; // the stretch is not played time
                    if run.tick == t {
                        advance_skip = Some(t); // nothing moved: let the policy try
                    }
                    continue 'inv;
                }
            }
            if policy_fails >= MAX_FAILS || planner_fails >= MAX_FAILS {
                print_stats(run, &st, start, wall);
                let (what, n) = if policy_fails >= MAX_FAILS {
                    ("policy", policy_fails)
                } else {
                    ("planner", planner_fails)
                };
                bail!(
                    "autoplay aborted at tick {t}: {n} consecutive {what} failures (see the last error in the trace)"
                );
            }
            if let (Some(pjc), Some(pname)) = (&planner_jc, o.planner.as_deref()) {
                let fresh = run.perceive()?;
                let objective_changed = planner_at
                    .as_ref()
                    .is_some_and(|(_, old)| *old != fresh.ui.objective);
                // Stuck: the player stays in one bucket with no standard event for stuck_s game seconds.
                let fv = provenance::seen(&fresh, &view);
                let mut stuck_fired = false;
                match (player(&fv.entities), &fv.ui.dialogue) {
                    (Some(p), None) => {
                        let (cx, cy) = center(&p.world);
                        let bucket = (
                            (cx / stuck_px).floor() as i64,
                            (cy / stuck_px).floor() as i64,
                        );
                        let since = match stuck {
                            Some((b, t0)) if b == bucket && !std_since_check => t0,
                            _ => t,
                        };
                        stuck_fired = (t - since) as f64 / hz as f64 > stuck_s;
                        stuck = Some((bucket, if stuck_fired { t } else { since }));
                    }
                    _ => stuck = None,
                }
                std_since_check = false;
                let on = |tr: Trigger| o.planner_on.contains(&tr);
                let gap_passed = planner_at.as_ref().is_none_or(|(pt, _)| t - pt >= min_gap);
                let trigger = if planner_at.is_none() {
                    Some("start")
                } else if on(Trigger::Scene) && scene_seen {
                    Some("scene")
                } else if on(Trigger::Objective) && (objective_seen || objective_changed) {
                    Some("objective")
                } else if on(Trigger::Stuck) && stuck_fired {
                    Some("stuck")
                } else if review_at.is_some_and(|due| t >= due) {
                    Some("requested")
                } else if !gap_passed {
                    None // `summarize` and `every` wait out --planner-min-gap
                } else if chars_since_summary / 4 > o.summarize_at {
                    Some("summarize")
                } else if every > 0 && planner_at.as_ref().is_some_and(|(pt, _)| t - pt >= every) {
                    Some("every")
                } else {
                    None
                };
                if let Some(trigger) = trigger {
                    let fresh_exp = experience::lines(&dir, &run.header, facts, t)?;
                    let mut input = json!({
                        "tick": t, "t_s": t as f64 / hz as f64, "trigger": trigger, "goal": goal, "summary": summary,
                        "observation": observation(&fresh, &view, &fresh_exp), "deltas": window, "recent_decisions": recent, "hints": hints,
                    });
                    if let Some(n) = &notes_block {
                        input["notes"] = json!(n);
                    }
                    let (res, ms) = call(&dir, pjc, "planner", &input);
                    let parsed = res.clone().and_then(|raw| {
                        let v: Value = serde_json::from_str(&raw)
                            .map_err(|e| format!("planner output is not JSON: {e}"))?;
                        let g = v["goal"]
                            .as_str()
                            .ok_or("planner output has no string `goal`")?
                            .to_string();
                        let count = |key: &str| -> Result<Option<u64>, String> {
                            v.get(key)
                                .filter(|x| !x.is_null())
                                .map(|x| {
                                    x.as_u64().ok_or_else(|| {
                                        format!("planner {key} must be a non-negative integer")
                                    })
                                })
                                .transpose()
                        };
                        let after = count("review_after_ticks")?;
                        if after == Some(0) {
                            return Err("planner review_after_ticks must be positive".into());
                        }
                        Ok((
                            g,
                            v["summary"].as_str().map(String::from),
                            v["note"].as_str().map(String::from),
                            after,
                            count("controller_instructions")?,
                        ))
                    });
                    record_turn(&dir, "planner", t, pjc, ms, &res, parsed.is_ok())?;
                    review_at = None;
                    let mut data = json!({"trigger": trigger, "latency_ms": ms, "planner": pname});
                    match parsed {
                        Ok((g, s, note, after, instructions)) => {
                            if let Some(n) = after {
                                data["review_after_ticks"] = json!(n);
                                review_at = Some(t.saturating_add(n));
                            }
                            if let Some(n) = instructions {
                                data["controller_instructions"] = json!(n);
                            }
                            goal = g;
                            if let Some(s) = s {
                                summary = s;
                            }
                            planner_fails = 0;
                            if !summary.is_empty() {
                                data["summary"] = json!(summary);
                            }
                            // The planner may append a note at its summary points, only with notes on and only
                            // at its own choice. It goes to the game notebook; this segment's snapshot stays as is.
                            if let (Some(r), Some(text)) =
                                (&reader, note.filter(|n| !n.trim().is_empty()))
                            {
                                match crate::player_text::read_knobs_or_default(&dir, None)
                                    .and_then(|k| {
                                        notebook::build_entry(
                                            &dir,
                                            &text,
                                            "planner",
                                            None,
                                            k.note_limit,
                                            None,
                                        )
                                    })
                                    .and_then(|e| notebook::append_for(&dir, None, &r.path, &e))
                                {
                                    Ok(_) => data["note"] = json!(true),
                                    Err(e) => eprintln!("warning: planner note not written: {e:#}"),
                                }
                            }
                        }
                        Err(e) => {
                            planner_fails += 1;
                            st.planner_errors += 1;
                            data["error"] = json!(e);
                        }
                    }
                    data["text"] = json!(goal);
                    if let Some(n) = notes_tag(true) {
                        data["notes"] = n;
                    }
                    run.record_core(CoreKind::Goal, data)?;
                    *st.planner_calls.entry(trigger.to_string()).or_default() += 1;
                    st.planner_ms += ms;
                    planner_at = Some((t, fresh.ui.objective.clone()));
                    (scene_seen, objective_seen, chars_since_summary) = (false, false, 0);
                }
            }

            // The policy sees the observation from T - reaction (the first decision: from T).
            let last_action = joined(&held);
            let pa = if buttons_mode {
                PolicyActions::Buttons {
                    buttons: &allowed,
                    held: &held,
                }
            } else {
                PolicyActions::Combos {
                    actions: &actions,
                    last_action: &last_action,
                }
            };
            let policy_notes = if o.notes == Notes::Both {
                notes_block.as_deref()
            } else {
                None
            };
            let extras = Extras {
                primer,
                notes: policy_notes,
            };
            let input = policy_input(
                t, hz, &goal, &summary, &window, &obs, &view, &obs_exp, &extras, pa,
            );
            let (res, ms) = call(&dir, &policy_jc, "policy", &input);
            let mut data = json!({"latency_ms": ms, "policy": o.policy});
            if let Some(n) = notes_tag(o.notes == Notes::Both) {
                data["notes"] = n;
            }
            let mut chosen = "keep".to_string();
            let mut next_held = held.clone();
            let mut failed = true;
            match &res {
                Ok(raw) => {
                    let v = serde_json::from_str::<Value>(raw).ok();
                    // Optional `confidence` in 0..=1; anything else is ignored with a warning and never invalidates the action.
                    if let Some(c) = v
                        .as_ref()
                        .and_then(|v| v.get("confidence"))
                        .filter(|c| !c.is_null())
                    {
                        match c.as_f64().filter(|c| (0.0..=1.0).contains(c)) {
                            Some(c) => data["confidence"] = json!(c),
                            None => eprintln!(
                                "warning: policy {} at tick {t}: confidence {c} is not a number in 0..=1; ignored",
                                o.policy
                            ),
                        }
                    }
                    let raw_probs = v
                        .as_ref()
                        .and_then(|v| v.get("probabilities"))
                        .filter(|p| !p.is_null());
                    let ok = if buttons_mode {
                        let probs = raw_probs.and_then(|p| {
                            let ok = valid_hold_probabilities(p, &allowed);
                            if ok.is_none() {
                                eprintln!("warning: policy {} at tick {t}: probabilities {p} must hold every allowed button as a number in 0..=1 (p_hold) and nothing else; ignored", o.policy);
                            }
                            ok
                        });
                        v.as_ref()
                            .and_then(|v| parse_hold(v, &allowed))
                            .inspect(|h| {
                                // With a valid vector the confidence is the least certain button's p(chosen answer).
                                if let Some(p) = probs {
                                    data["confidence"] = json!(hold_confidence(&p, h));
                                    data["probabilities"] = json!(p);
                                }
                                data["hold"] = json!(
                                    allowed
                                        .iter()
                                        .map(|b| (b.clone(), h.contains(b)))
                                        .collect::<BTreeMap<_, _>>()
                                );
                                next_held = cancel_opposites(h);
                                chosen = joined(&next_held);
                            })
                            .is_some()
                    } else {
                        let probs = raw_probs.and_then(|p| {
                            let ok = valid_probabilities(p, &actions);
                            if ok.is_none() {
                                eprintln!("warning: policy {} at tick {t}: probabilities {p} are not numbers in 0..=1 over allowed actions summing to 1 +/- 0.05; ignored", o.policy);
                            }
                            ok
                        });
                        match v.and_then(|v| v["action"].as_str().map(String::from)) {
                            Some(a) if actions.contains(&a) => {
                                // With a vector, the recorded confidence is the probability of the applied action.
                                if let Some(p) = probs {
                                    data["confidence"] = p.get(&a).map_or(json!(0.0), |x| json!(x));
                                    data["probabilities"] = json!(p);
                                }
                                next_held = match a.as_str() {
                                    "keep" => held.clone(),
                                    "none" => vec![],
                                    _ => a.split('+').map(String::from).collect(),
                                };
                                chosen = a;
                                true
                            }
                            _ => false,
                        }
                    };
                    failed = !ok;
                    if failed {
                        st.invalid += 1;
                        // The raw reply may hold the model's reasoning: keep its length, and the text only on request.
                        data["invalid"] = json!(true);
                        data["invalid_len"] = json!(raw.trim().chars().count());
                        if o.keep_invalid_raw {
                            data["invalid_raw"] = json!(short(raw.trim(), 500));
                        }
                    }
                }
                Err(e) => {
                    st.policy_errors += 1;
                    data["error"] = json!(e);
                }
            }
            record_turn(&dir, "policy", t, &policy_jc, ms, &res, !failed)?;
            policy_fails = if failed { policy_fails + 1 } else { 0 };
            if buttons_mode {
                if failed {
                    next_held = dpad_only(&held, &allowed); // an invalid or failed answer keeps only the d-pad holds
                }
                chosen = joined(&next_held);
                data["held"] = json!(next_held); // applied (cancelled) set; `hold` is the policy's raw answer
            }
            let buttons = next_held.clone();
            data["action"] = json!(chosen);
            data["buttons"] = json!(buttons);
            run.record_core(CoreKind::Decision, data)?;
            st.decisions += 1;
            st.policy_ms += ms;
            recent.push_back(json!({"tick": t, "action": joined(&next_held)}));
            if recent.len() > 20 {
                recent.pop_front();
            }
            held = next_held;

            // Act: step to the observation point, perceive it (next decision's stale view), step the rest.
            let mut events = std::mem::take(&mut pending);
            let mut note = |evs: &[Event], into: &mut Vec<String>| {
                for e in evs {
                    // the flight events feed EXPERIENCE; they are not progress and would repeat that line
                    if facts::is_experience_kind(&e.kind) {
                        continue;
                    }
                    into.push(event_note(&e.kind, &e.data, &e.sources, o.strict));
                    if let Some(k) = std_kinds.get(&e.kind) {
                        std_since_check = true;
                        scene_seen |= *k == StandardKind::Scene;
                        objective_seen |= *k == StandardKind::Objective;
                    }
                }
            };
            let evs = run.step(&buttons, (interval - reaction) as u32, None)?;
            if run.closed {
                break 'inv; // this step spent the step budget: the run is closed and committed
            }
            note(&evs, &mut events);
            let next = run.perceive()?;
            let next_exp = experience::lines(&dir, &run.header, facts, run.tick)?;
            let d = delta(
                &provenance::seen(&obs, &view),
                &provenance::seen(&next, &view),
                events,
            );
            chars_since_summary += d.to_string().len();
            window.push_back(d);
            if window.len() > o.window {
                window.pop_front();
            }
            if reaction > 0 {
                let evs = run.step(&buttons, reaction as u32, None)?;
                if run.closed {
                    break 'inv;
                }
                note(&evs, &mut pending);
            }
            (obs, obs_exp) = (next, next_exp);
        }
        break;
    }
    print_stats(run, &st, start, wall);
    if run.closed {
        let why = match run
            .store_ref()
            .and_then(|(c, id)| crate::store::runs::read_run(c, id).ok().flatten())
            .and_then(|r| r.end_reason)
        {
            Some(crate::store::runs::EndReason::GoalReached) => "the goal",
            Some(crate::store::runs::EndReason::Lost) => "the losing event",
            Some(crate::store::runs::EndReason::TickBudget) => "the tick budget",
            _ => "the step budget",
        };
        println!("{why} ended the run at tick {}", run.tick);
    }
    Ok(())
}

/// "none" or the buttons joined with "+".
pub(crate) fn joined(b: &[String]) -> String {
    if b.is_empty() {
        "none".to_string()
    } else {
        b.join("+")
    }
}

/// What one segment records beyond the plugin options.
struct Segment<'a> {
    interval: u64,
    reaction: u64,
    advance: Option<&'a str>,
    facts: Facts,
}

/// `<run>/autoplay/config.json`: one segment per autoplay invocation (a resume appends; so does the end of
/// an `--auto-advance` stretch), so `export-imitation` can recover the reaction and action enum each
/// decision was made under.
#[allow(clippy::too_many_arguments)]
fn write_config(
    dir: &Path,
    from_tick: u64,
    o: &Opts,
    seg: &Segment,
    actions: &[String],
    allowed: &[String],
    policy: &JudgeConfig,
    planner: Option<&JudgeConfig>,
    notes: Option<(usize, &str)>,
) -> Result<()> {
    let path = dir.join("autoplay").join(CONFIG);
    let mut segments = match std::fs::read_to_string(&path)
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
    {
        Some(Value::Object(m)) => m
            .get("segments")
            .and_then(|s| s.as_array().cloned())
            .unwrap_or_default(),
        _ => vec![],
    };
    // Segments without `action_space` (older runs) are combos.
    let mut s = json!({
        "from_tick": from_tick, "interval_ticks": seg.interval, "reaction_ticks": seg.reaction, "action_space": o.space.name(), "buttons": allowed,
        "combo": o.combo, "strict": o.strict, "actions": actions, "window": o.window, "policy": o.policy, "model": policy.model, "policy_cmd": keep_plugin(dir, policy)?,
        "facts": seg.facts.names(), "experience_renderer": crate::experience::RENDERER,
    });
    if let Some(b) = seg.advance {
        s["auto_advance"] = json!(b);
    }
    if let Some(p) = planner {
        s["planner"] = json!({"name": o.planner, "model": p.model, "cmd": keep_plugin(dir, p)?, "on": o.planner_on, "every_s": o.planner_every_s,
            "min_gap_s": o.planner_min_gap_s, "summarize_at": o.summarize_at});
    }
    if o.notes.on() {
        s["notes"] = json!(o.notes);
    }
    if let Some((n, sha)) = notes {
        s["notes_snapshot"] = json!({"n": n, "sha256": sha});
    }
    segments.push(s);
    std::fs::write(
        &path,
        serde_json::to_string_pretty(&json!({"segments": segments}))?,
    )?;
    Ok(())
}

pub const CONFIG: &str = "config.json";

fn print_stats(run: &Run, st: &Stats, start: u64, wall: Instant) {
    let hz = f64::from(run.header.tick_rate);
    let mean = |ms: u64, n: u32| if n == 0 { 0 } else { ms / u64::from(n) };
    let calls: u32 = st.planner_calls.values().sum();
    let by: Vec<String> = st
        .planner_calls
        .iter()
        .map(|(k, v)| format!("{k} {v}"))
        .collect();
    println!(
        "autoplay: {} decisions ({} invalid, {} policy errors); game time {:.2} s (ticks {start}..{})",
        st.decisions,
        st.invalid,
        st.policy_errors,
        (run.tick - start) as f64 / hz,
        run.tick
    );
    println!(
        "policy: mean latency {} ms",
        mean(st.policy_ms, st.decisions)
    );
    println!(
        "planner: {calls} calls ({}), {} errors, mean latency {} ms",
        by.join(", "),
        st.planner_errors,
        mean(st.planner_ms, calls)
    );
    if st.advance_presses > 0 {
        println!(
            "auto-advance: {} harness presses over {:.1} s of game time (not decisions)",
            st.advance_presses,
            st.advance_ticks as f64 / hz
        );
    }
    println!("wall time {:.1} s", wall.elapsed().as_secs_f64());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations() {
        assert_eq!(parse_secs("0.25s"), Ok(0.25));
        assert_eq!(parse_secs("250ms"), Ok(0.25));
        assert_eq!(parse_secs("5"), Ok(5.0));
        assert!(parse_secs("fast").is_err());
    }

    #[test]
    fn buttons_helpers() {
        let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let all = v(&[
            "up", "down", "left", "right", "jump", "start", "select", "pause", "menu", "confirm",
            "interact",
        ]);
        assert_eq!(
            allowed_buttons(&all, &[], false).unwrap(),
            v(&["up", "down", "left", "right", "jump", "confirm", "interact"])
        );
        assert_eq!(
            allowed_buttons(&all, &v(&["jump"]), true).unwrap().len(),
            10
        );
        assert_eq!(
            allowed_buttons(&all, &v(&["jump", "up"]), false)
                .unwrap()
                .len(),
            5
        );
        assert!(allowed_buttons(&all, &v(&["fly"]), false).is_err());
        assert!(allowed_buttons(&v(&["start"]), &[], false).is_err());
        assert_eq!(
            cancel_opposites(&v(&["left", "right", "jump"])),
            v(&["jump"])
        );
        assert_eq!(cancel_opposites(&v(&["up", "down", "left"])), v(&["left"]));
        assert_eq!(
            cancel_opposites(&v(&["up", "down", "left", "right"])),
            Vec::<String>::new()
        );
        assert_eq!(
            cancel_opposites(&v(&["left", "jump"])),
            v(&["left", "jump"])
        );
        assert_eq!(
            dpad_only(&v(&["right", "jump", "up"]), &v(&["right", "jump"])),
            v(&["right"])
        );
    }

    #[test]
    fn hold_confidence_is_the_min_over_buttons() {
        let p: BTreeMap<String, f64> = [("a", 0.9), ("b", 0.2), ("c", 0.6)]
            .map(|(k, v)| (k.to_string(), v))
            .into();
        // a held (0.9), b not (0.8), c held (0.6)
        assert!((hold_confidence(&p, &["a".into(), "c".into()]) - 0.6).abs() < 1e-12);
        // c not held: 0.4
        assert!((hold_confidence(&p, &["a".into()]) - 0.4).abs() < 1e-12);
    }

    #[test]
    fn action_enum() {
        let b: Vec<String> = ["left", "right", "jump"].map(String::from).into();
        assert_eq!(
            action_space(&b, 1),
            ["none", "keep", "left", "right", "jump"]
        );
        assert_eq!(
            action_space(&b, 2),
            [
                "none",
                "keep",
                "left",
                "right",
                "jump",
                "left+right",
                "left+jump",
                "right+jump"
            ]
        );
        assert_eq!(action_space(&b, 3).len(), 2 + 3 + 3 + 1);
    }
}
