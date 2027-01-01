//! A game's `gruesight.toml` (format documented in PROTOCOL.md).

use crate::protocol::Object;
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::path::{Path, PathBuf};

pub const FILE: &str = "gruesight.toml";
/// Legacy config name accepted read-only so historical pinned commits replay unchanged.
pub const LEGACY_FILE: &str = "playtrace.toml";

/// Resolve a game's config file: `gruesight.toml`, falling back to legacy `playtrace.toml`.
pub fn config_path(dir: &Path) -> Option<PathBuf> {
    let cur = dir.join(FILE);
    if cur.is_file() {
        return Some(cur);
    }
    let old = dir.join(LEGACY_FILE);
    old.is_file().then_some(old)
}

pub fn has_config(dir: &Path) -> bool {
    config_path(dir).is_some()
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Adapter argv (no shell).
    pub adapter: Vec<String>,
    /// Run once per pinned snapshot, right after extraction (cwd = snapshot workdir), e.g. to
    /// generate gitignored build artifacts. Argv, no shell.
    pub prepare: Option<Vec<String>>,
    /// Renderer plugins: `[renderer] frames = [...]`, `audio = [...]` (a bare array means frames).
    pub renderer: Option<RendererConfig>,
    #[serde(default = "dot")]
    pub workdir: PathBuf,
    #[serde(default = "runs")]
    pub runs_dir: PathBuf,
    #[serde(default = "sixty")]
    pub hash_interval: u64,
    /// The genre profile (`platformer/0`) whose primer is shown. Absent: inferred from the adapter declaring
    /// the flight kinds; `"none"` turns it off. Recorded in each run's header.
    pub profile: Option<String>,
    #[serde(default)]
    pub settings: Object,
    #[serde(default)]
    pub checks: CheckConfig,
    /// `[autoplay]`: per-game defaults for `gruesight autoplay` (command-line flags win).
    #[serde(default)]
    pub autoplay: AutoplayConfig,
    /// `[judges.<name>]`: judge plugins for `gruesight judge`.
    #[serde(default)]
    pub judges: std::collections::BTreeMap<String, JudgeConfig>,
    /// `[policies.<name>]`: autoplay policy plugins (`model` becomes GRUESIGHT_MODEL).
    #[serde(default)]
    pub policies: std::collections::BTreeMap<String, JudgeConfig>,
    /// `[planners.<name>]`: autoplay planner plugins.
    #[serde(default)]
    pub planners: std::collections::BTreeMap<String, JudgeConfig>,
}

/// `[autoplay]`: decision cadence for this game, as durations (`"0.1s"`, `"100ms"`, bare seconds).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AutoplayConfig {
    #[serde(deserialize_with = "secs")]
    pub interval: Option<f64>,
    #[serde(deserialize_with = "secs")]
    pub reaction: Option<f64>,
}

fn secs<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
    use serde::de::Error;
    Option::<String>::deserialize(d)?
        .map(|s| crate::autoplay::parse_secs(&s).map_err(D::Error::custom))
        .transpose()
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JudgeConfig {
    /// Invoked as `cmd... <input-dir> <review.json path>`; must write the review there.
    pub cmd: Vec<String>,
    /// Recorded in the review and passed as GRUESIGHT_JUDGE_MODEL.
    pub model: Option<String>,
}

/// `[checks]`: thresholds for `gruesight check` (defaults in the core).
#[derive(Debug, Clone, serde::Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CheckConfig {
    /// Sample perceive/layout every N ticks (plus at every event tick).
    pub sample_every: u64,
    /// Teleport: max world-unit move of an entity between consecutive samples.
    pub teleport_px: f64,
    /// Game event kinds that excuse a jump (standard scene/fail/retry always do).
    pub teleport_exempt: Vec<String>,
    /// Entrances: how close (px) to a screen edge counts as entering from it.
    pub edge_px: f64,
    /// Entrances: accept an in-place appearance when `actor_enter.from` explains it (a non-edge phrase, e.g. "the ceiling hatch").
    pub entrances_trust_from: bool,
    /// Overlap: the top fraction of a sprite that counts as its face.
    pub face_fraction: f64,
    /// Contrast: minimum WCAG contrast ratio for text.
    pub contrast_min: f64,
    /// Proportions: allowed (max - min) / median of a character's drawn height.
    pub height_tolerance: f64,
    /// Proportions: required height ratios between named characters or kinds.
    pub ratios: Vec<Ratio>,
    /// Dead walk: max distance the player covers with no standard event.
    pub dead_walk_px: f64,
    /// Stuck: seconds with the player in one position bucket, the same scene and no standard event.
    pub stuck_s: f64,
    pub stuck_bucket_px: f64,
    /// HUD words: design-note words that must not show in the HUD (whole words, any case).
    pub hud_words: Vec<String>,
    /// HUD words: key names; a prompt made only of these says which key but not what it does.
    pub key_names: Vec<String>,
    /// HUD panels: most panels allowed on screen at once.
    pub max_hud_panels: usize,
    /// Provenance: how far (px) a game-sourced screen box may differ from its drawn sprite.
    pub provenance_px: f64,
}

#[derive(Debug, Clone, serde::Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ratio {
    /// Entity name or kind.
    pub a: String,
    pub b: String,
    /// Allowed range of height(a) / height(b).
    pub min: f64,
    pub max: f64,
}

impl Default for CheckConfig {
    fn default() -> Self {
        CheckConfig {
            sample_every: 10,
            teleport_px: 160.0,
            teleport_exempt: vec!["cut".into(), "respawn".into(), "handoff".into()],
            edge_px: 24.0,
            entrances_trust_from: true,
            face_fraction: 1.0 / 3.0,
            contrast_min: 4.5,
            height_tolerance: 0.25,
            ratios: vec![],
            dead_walk_px: 2400.0,
            stuck_s: 30.0,
            stuck_bucket_px: 96.0,
            hud_words: [
                "optional",
                "todo",
                "tbd",
                "placeholder",
                "lorem",
                "fixme",
                "debug",
                "wip",
                "temp",
            ]
            .map(String::from)
            .into(),
            key_names: [
                "enter", "return", "space", "esc", "escape", "tab", "shift", "ctrl", "alt", "up",
                "down", "left", "right", "x", "z", "c", "v", "a", "s", "d", "w", "e", "q", "f",
                "j", "k", "l", "arrows", "mouse", "click", "lmb", "rmb",
            ]
            .map(String::from)
            .into(),
            max_hud_panels: 2,
            provenance_px: 4.0,
        }
    }
}

fn dot() -> PathBuf {
    ".".into()
}
fn runs() -> PathBuf {
    "runs".into()
}
fn sixty() -> u64 {
    60
}

/// `renderer = [...]` (frames only, the M1 form) or a `[renderer]` table.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum RendererConfig {
    Frames(Vec<String>),
    Table(Renderer),
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Renderer {
    /// Invoked as `frames... <run-dir> <spec> [--sheet]`; writes `<run-dir>/frames/<tick>.png`.
    pub frames: Option<Vec<String>>,
    /// Invoked as `audio... <run-dir> <from>-<to>`; writes `<run-dir>/audio/<from>-<to>.wav`.
    pub audio: Option<Vec<String>>,
    /// Pass `--log <file>` and judge the outcome by its last line (`FAILED` = failure), for
    /// launchers that lose stdout and the exit status (e.g. `open -W -g -n -a love --args`).
    #[serde(default)]
    pub log: bool,
}

impl Config {
    pub fn renderer(&self) -> Renderer {
        match &self.renderer {
            None => Renderer::default(),
            Some(RendererConfig::Frames(f)) => Renderer {
                frames: Some(f.clone()),
                audio: None,
                log: false,
            },
            Some(RendererConfig::Table(t)) => t.clone(),
        }
    }
}

/// A `--plugins` file: only the three plugin tables, same format as in gruesight.toml.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct PluginFile {
    #[serde(default)]
    judges: std::collections::BTreeMap<String, JudgeConfig>,
    #[serde(default)]
    policies: std::collections::BTreeMap<String, JudgeConfig>,
    #[serde(default)]
    planners: std::collections::BTreeMap<String, JudgeConfig>,
}

pub const PLUGINS_ENV: &str = "GRUESIGHT_PLUGINS";

/// `--plugins` if given, else env GRUESIGHT_PLUGINS (when non-empty).
pub fn plugins_path(flag: Option<&Path>) -> Option<PathBuf> {
    flag.map(Path::to_path_buf).or_else(|| {
        std::env::var_os(PLUGINS_ENV)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    })
}

fn merge_into(
    kind: &str,
    dst: &mut std::collections::BTreeMap<String, JudgeConfig>,
    src: std::collections::BTreeMap<String, JudgeConfig>,
    base: &Path,
    file: &Path,
) -> Result<()> {
    for (name, mut jc) in src {
        if dst.contains_key(&name) {
            bail!(
                "[{kind}.{name}] is defined in both the game's gruesight.toml and {}",
                file.display()
            );
        }
        // A cmd element naming an existing file relative to the plugin file's directory becomes absolute.
        for el in &mut jc.cmd {
            let p = base.join(&*el);
            if Path::new(el.as_str()).is_relative() && p.is_file() {
                *el = p.to_string_lossy().into_owned();
            }
        }
        dst.insert(name, jc);
    }
    Ok(())
}

pub struct Game {
    pub dir: PathBuf,
    pub cfg: Config,
    /// Snapshot workdir of the run this game was resolved for (see `for_run`).
    pub pinned: Option<PathBuf>,
}

impl Game {
    pub fn load(dir: &Path) -> Result<Game> {
        let path = config_path(dir).unwrap_or_else(|| dir.join(FILE));
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("reading {}", path.display()))?;
        let cfg: Config =
            toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
        if cfg.adapter.is_empty() {
            bail!("{}: adapter must name a command", path.display());
        }
        if cfg.prepare.as_ref().is_some_and(|c| c.is_empty()) {
            bail!("{}: prepare must name a command", path.display());
        }
        let r = cfg.renderer();
        if r.frames.as_ref().is_some_and(|c| c.is_empty())
            || r.audio.as_ref().is_some_and(|c| c.is_empty())
        {
            bail!("{}: renderer commands must not be empty", path.display());
        }
        if cfg.hash_interval == 0 {
            bail!("{}: hash_interval must be >= 1", path.display());
        }
        Ok(Game {
            dir: dir.to_path_buf(),
            cfg,
            pinned: None,
        })
    }

    /// Merge the policies/planners/judges of a `--plugins` file (or env GRUESIGHT_PLUGINS) into
    /// this game's. A name defined in both is an error. Relative `cmd` elements that name a file
    /// next to the plugin file (or below its directory) are made absolute, so the file works from any cwd.
    pub fn with_plugins(mut self, flag: Option<&Path>) -> Result<Game> {
        let Some(path) = plugins_path(flag) else {
            return Ok(self);
        };
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("reading plugins file {}", path.display()))?;
        let f: PluginFile = toml::from_str(&text)
            .with_context(|| format!("parsing plugins file {}", path.display()))?;
        let abs = std::path::absolute(&path)?;
        let base = abs.parent().unwrap_or(Path::new("/"));
        merge_into("policies", &mut self.cfg.policies, f.policies, base, &path)?;
        merge_into("planners", &mut self.cfg.planners, f.planners, base, &path)?;
        merge_into("judges", &mut self.cfg.judges, f.judges, base, &path)?;
        Ok(self)
    }

    /// `--game` if given, else the nearer of `<run>/..` and `<run>/../..` (the default
    /// `<game>/runs/<id>` layout) holding gruesight.toml. The search stops there so a stray gruesight.toml higher up never runs.
    /// The game's workdir is the run's pinned snapshot when its header has a `build`.
    pub fn for_run(run_dir: &Path, game: Option<&Path>) -> Result<Game> {
        let mut g = Game::for_run_live(run_dir, game)?;
        let first = std::fs::read_to_string(run_dir.join(crate::run::TRACE))
            .ok()
            .and_then(|t| t.lines().next().map(String::from));
        if let Some(crate::protocol::TraceRecord::Header(h)) =
            first.and_then(|l| serde_json::from_str(&l).ok())
        {
            match h.build {
                Some(b) => {
                    if b.adapter.is_empty() {
                        // Older pinned run recorded before `build.adapter` existed: recover its adapter/prepare/renderer
                        // from the pinned commit's (or snapshot's) own config so a later rename does not break replay.
                        let old_text = match &b.snapshot {
                            Some(s) => config_path(&run_dir.join(s))
                                .and_then(|p| std::fs::read_to_string(p).ok()),
                            None => crate::pin::config_at_commit(&g.dir, &b.commit),
                        };
                        if let Some(old_cfg) = old_text
                            .as_deref()
                            .and_then(|t| toml::from_str::<Config>(t).ok())
                        {
                            g.cfg.adapter = old_cfg.adapter;
                            g.cfg.prepare = old_cfg.prepare;
                            g.cfg.renderer = old_cfg.renderer;
                        }
                    } else {
                        g.use_recorded_argv(&b);
                    }
                    g.pinned = Some(crate::pin::resolve(
                        run_dir,
                        &g.workdir(),
                        &b,
                        g.cfg.prepare.as_deref(),
                    )?);
                }
                None => crate::lexicon::warn("note: run is not pinned to a commit"),
            }
        }
        Ok(g)
    }

    /// A run that recorded its argv runs with those, not whatever gruesight.toml says now.
    /// Runs from before argv pinning have none and keep the live config.
    fn use_recorded_argv(&mut self, b: &crate::protocol::Build) {
        if b.adapter.is_empty() {
            return;
        }
        self.cfg.adapter = b.adapter.clone();
        self.cfg.prepare = b.prepare.clone();
        self.cfg.renderer = b.renderer.clone().map(|r| {
            RendererConfig::Table(Renderer {
                frames: r.frames,
                audio: r.audio,
                log: r.log,
            })
        });
    }

    /// `for_run` without pinning: the live working tree.
    pub fn for_run_live(run_dir: &Path, game: Option<&Path>) -> Result<Game> {
        if let Some(g) = game {
            return Game::load(g);
        }
        let abs = std::path::absolute(run_dir)?;
        match abs.ancestors().skip(1).take(2).find(|d| has_config(d)) {
            Some(d) => Game::load(d),
            None => bail!(
                "no {FILE} one or two levels above {}; pass --game <dir>",
                run_dir.display()
            ),
        }
    }

    /// The live workdir (what a new run is pinned from); see `workdir` for the pinned one.
    pub fn live_workdir(&self) -> PathBuf {
        self.dir.join(&self.cfg.workdir)
    }

    pub fn workdir(&self) -> PathBuf {
        self.pinned.clone().unwrap_or_else(|| self.live_workdir())
    }

    pub fn runs_dir(&self) -> PathBuf {
        self.dir.join(&self.cfg.runs_dir)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_path_prefers_gruesight_toml_and_falls_back_to_playtrace_toml() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(config_path(d.path()), None);
        let old = d.path().join(LEGACY_FILE);
        std::fs::write(&old, "adapter = [\"true\"]\n").unwrap();
        assert_eq!(config_path(d.path()), Some(old));
        assert!(Game::load(d.path()).is_ok());

        let cur = d.path().join(FILE);
        std::fs::write(&cur, "adapter = [\"true\"]\n").unwrap();
        assert_eq!(config_path(d.path()), Some(cur));
    }
}
