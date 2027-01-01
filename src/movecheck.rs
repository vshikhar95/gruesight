//! `<game>/move-checks.json`: short known-good inputs and the tick and state hash they must end on.
//! `lint` replays each one through this binary's own `new` and `act`, in a scratch runs folder.

use crate::config::Game;
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use std::path::Path;
use std::process::Command;

pub const FILE: &str = "move-checks.json";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Checks {
    checks: Vec<MoveCheck>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MoveCheck {
    name: String,
    /// Default: the adapter's first start.
    start: Option<String>,
    #[serde(default)]
    seed: u32,
    /// `act` command lines, in order.
    steps: Vec<String>,
    tick: u64,
    hash: String,
}

pub struct Report {
    pub total: usize,
    /// One line per failed check.
    pub problems: Vec<String>,
}

/// Run this binary as an operator would; the caller's workspace, role and presets do not apply.
fn cli(args: &[&std::ffi::OsStr]) -> Result<String> {
    let mut c = Command::new(std::env::current_exe()?);
    c.args(args);
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("GRUESIGHT_") && k != "GRUESIGHT_CACHE" {
            c.env_remove(k);
        }
    }
    let o = c.output().context("running gruesight")?;
    ensure!(
        o.status.success(),
        "gruesight {} failed: {}{}",
        args[0].to_string_lossy(),
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr).trim()
    );
    Ok(String::from_utf8_lossy(&o.stdout).into_owned())
}

fn replay(scratch: &Path, m: &MoveCheck) -> Result<()> {
    ensure!(!m.steps.is_empty(), "no steps");
    let seed = m.seed.to_string();
    let mut args: Vec<&std::ffi::OsStr> = [
        "new".as_ref(),
        scratch.as_os_str(),
        "--allow-dirty".as_ref(),
        "--seed".as_ref(),
        seed.as_ref(),
    ]
    .into();
    if let Some(s) = &m.start {
        args.extend::<[&std::ffi::OsStr; 2]>(["--start".as_ref(), s.as_ref()]);
    }
    let made = cli(&args)?;
    let run = made
        .lines()
        .find_map(|l| l.strip_prefix("run "))
        .context("`new` printed no run line")?
        .to_string();
    let act = |line: &str| {
        cli(&[
            "act".as_ref(),
            "--game".as_ref(),
            scratch.as_os_str(),
            run.as_ref(),
            line.as_ref(),
        ])
    };
    for step in &m.steps {
        act(step)?;
    }
    let said = act("hash")?;
    let (tick, hash) = said
        .lines()
        .find_map(|l| l.strip_prefix("hash ")?.split_once(' '))
        .context("`act hash` printed no hash line")?;
    if tick.parse::<u64>()? != m.tick || hash != m.hash {
        bail!(
            "ended at tick {tick} hash {hash}, expected tick {} hash {}",
            m.tick,
            m.hash
        );
    }
    Ok(())
}

/// `None` when the game ships no move checks.
pub fn run(game: &Game) -> Result<Option<Report>> {
    let path = game.dir.join(FILE);
    if !path.exists() {
        return Ok(None);
    }
    let text =
        std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    let checks = serde_json::from_str::<Checks>(&text)
        .with_context(|| format!("parsing {}", path.display()))?
        .checks;
    ensure!(!checks.is_empty(), "{} holds no checks", path.display());

    // A config of our own pointing at the game's code, so the check runs leave nothing in the game's runs folder.
    let scratch = tempfile::tempdir()?;
    let toml_path =
        crate::config::config_path(&game.dir).unwrap_or_else(|| game.dir.join(crate::config::FILE));
    let mut cfg: toml::Table = toml::from_str(&std::fs::read_to_string(&toml_path)?)?;
    let workdir = game.live_workdir().canonicalize()?;
    cfg.insert(
        "workdir".into(),
        workdir
            .to_str()
            .context("the game path must be UTF-8")?
            .into(),
    );
    cfg.insert("runs_dir".into(), "runs".into());
    std::fs::write(
        scratch.path().join(crate::config::FILE),
        toml::to_string(&cfg)?,
    )?;

    let problems = checks
        .iter()
        .filter_map(|m| {
            replay(scratch.path(), m)
                .err()
                .map(|e| format!("{}: {e:#}", m.name))
        })
        .collect();
    Ok(Some(Report {
        total: checks.len(),
        problems,
    }))
}
