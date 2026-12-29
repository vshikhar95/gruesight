//! `playtrace doctor`: what this machine has and lacks for each thing playtrace does, with the command that fixes each gap.
//! It only looks: it creates no database, starts no player and never prints a key. A missing optional part is not a failure.

use crate::store;
use anyhow::{Result, ensure};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

const OLLAMA: &str = "http://localhost:11434";

#[derive(clap::Args)]
pub struct DoctorArgs {
    /// Print one JSON object: `{"ok", "checks": [{"group", "name", "status", "detail", "fix"}]}`.
    #[arg(long)]
    json: bool,
}

#[derive(Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Status {
    Ok,
    /// Not there, and only some uses need it.
    Missing,
    /// Not there or broken, and the group cannot work without it.
    Failed,
}

#[derive(Serialize)]
struct Check {
    group: &'static str,
    name: &'static str,
    status: Status,
    detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    fix: Option<String>,
}

const PLAY: &str = "Play and record runs";
const EXPERIMENTS: &str = "Run experiments";
const PLAYERS: &str = "AI players (one is enough)";
const GAMES: &str = "Games (only those you want)";

/// `Ok(detail)` when it is there, else `(status, detail, fix)`.
type Found = Result<String, (Status, String, String)>;

fn missing(detail: impl Into<String>, fix: impl Into<String>) -> Found {
    Err((Status::Missing, detail.into(), fix.into()))
}

fn failed(detail: impl Into<String>, fix: impl Into<String>) -> Found {
    Err((Status::Failed, detail.into(), fix.into()))
}

pub fn run(a: &DoctorArgs) -> Result<()> {
    let checks = checks();
    let failures = checks.iter().filter(|c| c.status == Status::Failed).count();
    if a.json {
        println!("{}", serde_json::to_string_pretty(&serde_json::json!({"ok": failures == 0, "checks": checks}))?);
    } else {
        print!("{}", text(&checks));
    }
    ensure!(failures == 0, "{failures} required part{} missing or broken: see `fix` above", if failures == 1 { " is" } else { "s are" });
    Ok(())
}

fn text(checks: &[Check]) -> String {
    let mut out = String::new();
    let mut group = "";
    for c in checks {
        if c.group != group {
            out += &format!("{}{}\n", if group.is_empty() { "" } else { "\n" }, c.group);
            group = c.group;
        }
        let mark = match c.status {
            Status::Ok => "ok",
            Status::Missing => "-",
            Status::Failed => "FAIL",
        };
        out += &format!("  {mark:<5}{:<20}{}\n", c.name, c.detail);
        if let Some(fix) = &c.fix {
            out += &format!("  {:<25}fix: {fix}\n", "");
        }
    }
    out
}

fn checks() -> Vec<Check> {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let clone = clone_root();
    let mut out = Vec::new();
    let mut add = |group, name, found: Found| {
        let (status, detail, fix) = match found {
            Ok(detail) => (Status::Ok, detail, None),
            Err((status, detail, fix)) => (status, detail, Some(fix)),
        };
        out.push(Check { group, name, status, detail, fix });
    };

    add(PLAY, "playtrace", Ok(env!("CARGO_PKG_VERSION").into()));
    add(PLAY, "git", on_path("git").map_or_else(|| failed("not found", install("git", "git")), |p| Ok(p.display().to_string())));
    add(PLAY, "workspace", workspace());

    match &clone {
        Some(root) => {
            add(EXPERIMENTS, "clone", Ok(root.display().to_string()));
            add(EXPERIMENTS, "python", python(root));
            add(EXPERIMENTS, "trace collector", {
                let p = root.join("tools/otelcol/otelcol");
                if is_program(&p) { Ok(p.display().to_string()) } else { missing("not installed; only experiments with Claude players need it", format!("put the `otelcol` 0.165.0 release binary at {} (README, \"Agent traces\")", p.display())) }
            });
        }
        None => add(EXPERIMENTS, "clone", missing("not inside a clone of the playtrace repository, which holds the experiment scripts", "git clone https://github.com/vshikhar95/playtrace, and run this inside it")),
    }

    add(PLAYERS, "claude", on_path("claude").map_or_else(|| missing("not found", "install Claude Code, then run `claude` once to sign in"), |p| Ok(format!("{} (sign-in not checked)", p.display()))));
    add(PLAYERS, "codex", match on_path("codex") {
        None => missing("not found", "install the Codex CLI, then run `codex login`"),
        Some(_) if !home.join(".codex/auth.json").exists() => missing("installed, not signed in (no ~/.codex/auth.json)", "codex login"),
        Some(p) => Ok(format!("{}, signed in", p.display())),
    });
    add(PLAYERS, "openrouter", if std::env::var_os("OPENROUTER_API_KEY").is_some_and(|v| !v.is_empty()) { Ok("OPENROUTER_API_KEY is set (not tried)".into()) } else { missing("OPENROUTER_API_KEY is not set", "export OPENROUTER_API_KEY; models ending in `:free` cost nothing") });
    add(PLAYERS, "ollama", ollama());

    let sdl = install("pkg-config sdl2 sdl2_image", "pkg-config libsdl2-dev libsdl2-image-dev");
    add(GAMES, "sdlpop", needs(&["cc"], &["sdl2", "SDL2_image"], &sdl));
    add(GAMES, "mari0", needs(&["luajit"], &[], &install("luajit", "luajit zlib1g-dev")));
    add(GAMES, "hawkthorne", needs(&["luajit", "python3"], &[], &install("luajit python3", "luajit python3")));
    add(GAMES, "nxengine", {
        let libs = install("cmake pkg-config sdl2 sdl2_image sdl2_mixer libpng jpeg", "build-essential cmake pkg-config libsdl2-dev libsdl2-image-dev libsdl2-mixer-dev libpng-dev libjpeg-dev");
        let data = std::env::var_os("NXENGINE_DATA").map_or_else(|| home.join(".local/share/nxengine-data"), PathBuf::from);
        needs(&["cmake", "c++"], &["sdl2", "SDL2_image", "SDL2_mixer", "libpng"], &libs).and_then(|d| {
            if data.join("data/stage.dat").exists() { Ok(d) } else { missing(format!("no Cave Story data at {}", data.display()), "set NXENGINE_DATA to the folder that holds data/stage.dat (adapters/README.md)") }
        })
    });
    add(GAMES, "JavaScript games", needs(&["node"], &[], &install("node", "nodejs")));
    out
}

/// The clone of this repository that the current folder, or else this binary, is in.
fn clone_root() -> Option<PathBuf> {
    [std::env::current_dir().ok(), std::env::current_exe().ok()]
        .into_iter()
        .flatten()
        .find_map(|p| p.ancestors().find(|a| a.join("scripts/stage_c/relay.sh").is_file()).map(Path::to_path_buf))
}

/// Read-only: a workspace with no database is reported, not made.
fn workspace() -> Found {
    if std::env::var_os("PLAYTRACE_WORKSPACE").is_none_or(|v| v.is_empty()) {
        return missing("PLAYTRACE_WORKSPACE is not set: a single run is kept in its game's runs folder, an experiment needs the variable", "export PLAYTRACE_WORKSPACE=~/playtrace-ws");
    }
    let dir = match store::workspace_for(Path::new("")) {
        Ok(d) => d,
        Err(e) => return failed(format!("{e:#}"), "set PLAYTRACE_WORKSPACE to another folder"),
    };
    if !dir.join(store::DB_FILE).exists() {
        return missing(format!("{} has no database yet", dir.display()), "playtrace workspace init");
    }
    match store::open_ro(&dir) {
        Ok(_) => Ok(format!("{}, schema version {}", dir.display(), store::SCHEMA_VERSION)),
        Err(e) => failed(format!("{}: {e:#}", dir.display()), "follow the message, or set PLAYTRACE_WORKSPACE to another folder"),
    }
}

/// The interpreter the relay uses (`PY`, else the clone's `.venv`) with what its start gate asks for.
fn python(root: &Path) -> Found {
    const PROBE: &str = "import sqlite3,sys\ntry: import pytest\nexcept ImportError: sys.exit('no pytest')\n\
        if sys.version_info < (3, 11): sys.exit('Python is older than 3.11')\n\
        if sqlite3.sqlite_version_info < (3, 51, 3): sys.exit('its SQLite ' + sqlite3.sqlite_version + ' is older than 3.51.3')\n\
        print('Python', sys.version.split()[0] + ', SQLite', sqlite3.sqlite_version + ', pytest', pytest.__version__)";
    let set = std::env::var_os("PY").filter(|v| !v.is_empty()).map(PathBuf::from);
    let py = set.clone().unwrap_or_else(|| root.join(".venv/bin/python"));
    let fix = match (set, on_path("uv")) {
        (Some(_), _) => "unset PY to use the clone's own .venv, or point it at another Python",
        (None, Some(_)) => "make venv",
        (None, None) => "install uv (https://docs.astral.sh/uv/), then run `make venv`",
    };
    match Command::new(&py).args(["-I", "-c", PROBE]).stdin(Stdio::null()).output() {
        Err(_) => failed(format!("{} does not run", py.display()), fix),
        Ok(o) if !o.status.success() => failed(format!("{}: {}", py.display(), String::from_utf8_lossy(&o.stderr).lines().last().unwrap_or("failed")), fix),
        Ok(o) => Ok(String::from_utf8_lossy(&o.stdout).trim().to_owned()),
    }
}

fn ollama() -> Found {
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(2))).proxy(None).build().into();
    let models = agent.get(format!("{OLLAMA}/api/tags")).call().ok().and_then(|mut r| r.body_mut().read_json::<serde_json::Value>().ok()).and_then(|v| v["models"].as_array().map(Vec::len));
    match models {
        None => missing(format!("no server at {OLLAMA}"), "install Ollama (https://ollama.com) and start it"),
        Some(0) => missing("running, with no model", "ollama pull qwen3-coder:30b, or another model that can call tools"),
        Some(n) => Ok(format!("running, {n} model{}", if n == 1 { "" } else { "s" })),
    }
}

/// Programs on the PATH and libraries `pkg-config` knows; `fix` installs all of them.
fn needs(programs: &[&str], libs: &[&str], fix: &str) -> Found {
    let mut absent: Vec<&str> = programs.iter().copied().filter(|p| on_path(p).is_none()).collect();
    if !libs.is_empty() && on_path("pkg-config").is_none() {
        absent.push("pkg-config");
    } else {
        absent.extend(libs.iter().filter(|l| !Command::new("pkg-config").args(["--exists", l]).stdin(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success())));
    }
    if absent.is_empty() { Ok("ready to build or play".into()) } else { missing(format!("needs {}", absent.join(", ")), fix) }
}

fn install(brew: &str, apt: &str) -> String {
    if cfg!(target_os = "macos") { format!("brew install {brew}") } else { format!("sudo apt-get install -y {apt} (Ubuntu names)") }
}

fn on_path(program: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(program)).find(|p| is_program(p))
}

fn is_program(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    p.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}
