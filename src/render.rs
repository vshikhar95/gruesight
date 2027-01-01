//! Renderer plugins: the game's own frames and audio commands, run as subprocesses that write
//! into the run directory (see `[renderer]` in PROTOCOL.md).

use crate::config::Game;
use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Run a renderer command. `{workdir}` in its argv becomes the absolute workdir. With
/// `[renderer] log = true`, `--log <file>` is appended and a last line containing FAILED fails.
fn invoke(
    game: &Game,
    run: &Path,
    what: &str,
    argv: &Option<Vec<String>>,
    args: &[String],
) -> Result<()> {
    let Some(argv) = argv else {
        bail!(
            "no {what} renderer: add `[renderer] {what} = [...]` to {}",
            game.dir.join(crate::config::FILE).display()
        )
    };
    let workdir = std::path::absolute(game.workdir())?;
    let argv: Vec<String> = argv
        .iter()
        .map(|a| a.replace("{workdir}", &workdir.display().to_string()))
        .collect();
    let (prog, pre) = argv.split_first().context("empty renderer command")?;
    let mut args = args.to_vec();
    let log = game
        .cfg
        .renderer()
        .log
        .then(|| run.join(format!("{what}-render.log")));
    if let Some(log) = &log {
        let _ = std::fs::remove_file(log);
        args.extend(["--log".to_string(), log.display().to_string()]);
    }
    let out = Command::new(prog)
        .args(pre)
        .args(&args)
        .current_dir(&workdir)
        .output()
        .with_context(|| format!("running {what} renderer {argv:?}"))?;
    let tail = |s: &str| {
        s.lines()
            .rev()
            .take(5)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<Vec<_>>()
            .join("\n")
    };
    let logged = log
        .as_ref()
        .map(|l| std::fs::read_to_string(l).unwrap_or_default())
        .unwrap_or_default();
    let last = logged
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("");
    if !out.status.success() || last.contains("FAILED") {
        bail!(
            "{what} renderer failed ({}):\n{}\n{}\n{}",
            out.status,
            tail(&String::from_utf8_lossy(&out.stdout)),
            tail(&String::from_utf8_lossy(&out.stderr)),
            tail(&logged)
        );
    }
    Ok(())
}

/// Render `ticks` (sorted, unique) to `<run>/private/frames/<tick>.png`; with `sheet`, also `sheet.png` there.
/// The renderer contract is unchanged (it writes `<run>/frames/`); the core moves the new files under
/// `private/`, which no player role reads (spec 0, 1.9). Frames rendered before stay readable in `<run>/frames/`.
pub fn frames(game: &Game, run: &Path, ticks: &[u64], sheet: bool) -> Result<Vec<PathBuf>> {
    if let Some(role) = crate::settings::role()
        && !crate::notebook::Origin::of(&std::path::absolute(run)?)?.closed
    {
        return Err(crate::settings::NotInRole(format!(
            "rendering frames of an open run is refused under GRUESIGHT_ROLE={role}"
        ))
        .into());
    }
    draw(game, run, ticks, sheet)
}

/// The picture a player of a `sees = "picture"` run is shown: the screen at `tick`, the run's own present. Only `gruesight play` calls it.
pub(crate) fn screen(game: &Game, run: &Path, tick: u64) -> Result<PathBuf> {
    let at = std::path::absolute(run)?
        .join("private")
        .join("frames")
        .join(format!("{tick}.png"));
    if !at.is_file() {
        draw(game, run, &[tick], false)?;
    }
    Ok(at)
}

fn draw(game: &Game, run: &Path, ticks: &[u64], sheet: bool) -> Result<Vec<PathBuf>> {
    let run = std::path::absolute(run)?;
    let spec = ticks
        .iter()
        .map(u64::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let mut args = vec![run.display().to_string(), spec];
    if sheet {
        args.push("--sheet".into());
    }
    invoke(game, &run, "frames", &game.cfg.renderer().frames, &args)?;
    let (from, to) = (run.join("frames"), run.join("private").join("frames"));
    std::fs::create_dir_all(&to)?;
    let names: Vec<String> = ticks
        .iter()
        .map(|t| format!("{t}.png"))
        .chain(sheet.then(|| "sheet.png".to_string()))
        .collect();
    for n in &names {
        if !from.join(n).is_file() {
            bail!(
                "frames renderer exited OK but did not write {}",
                from.join(n).display()
            );
        }
        std::fs::rename(from.join(n), to.join(n))?;
    }
    let _ = std::fs::remove_dir(&from); // only if now empty
    Ok(ticks.iter().map(|t| to.join(format!("{t}.png"))).collect())
}

/// Render the audio of ticks from..to to `<run>/audio/<from>-<to>.wav`.
pub fn audio(game: &Game, run: &Path, from: u64, to: u64) -> Result<PathBuf> {
    let run = std::path::absolute(run)?;
    invoke(
        game,
        &run,
        "audio",
        &game.cfg.renderer().audio,
        &[run.display().to_string(), format!("{from}-{to}")],
    )?;
    let path = run.join("audio").join(format!("{from}-{to}.wav"));
    if !path.is_file() {
        bail!(
            "audio renderer exited OK but did not write {}",
            path.display()
        );
    }
    Ok(path)
}
