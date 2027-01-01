//! `gruesight adapter fetch <game>`: upstream at a pinned commit, plus our add-on files from
//! `adapters/<game>/` and the SDK from `sdk/`, committed on top so the usual build pinning applies.
//! The commit has a fixed author and date, so the same manifest gives the same hashes everywhere.

use crate::adapter::Adapter;
use crate::config::Game;
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const MANIFEST: &str = "adapter.toml";

#[derive(clap::Subcommand)]
pub enum AdapterCmd {
    /// Clone the game at the pinned upstream commit, add our overlay and SDK files, check the tree hash, build.
    Fetch(Fetch),
    /// Check the recorded tree hash of every adapter (or one) without downloading game files or building. Needs the network.
    Check(Check),
}

#[derive(clap::Args)]
pub struct Fetch {
    /// A folder name under `adapters/`.
    game: String,
    /// Where to put the game (default `games/<game>`). Must not exist unless it already holds this build.
    #[arg(long)]
    out: Option<PathBuf>,
    /// The `adapters` folder (default: `adapters` here or in a parent folder).
    #[arg(long)]
    adapters: Option<PathBuf>,
    /// Clone from this URL or local repo instead of the manifest's `upstream`; the commit and tree checks still apply.
    #[arg(long)]
    upstream: Option<String>,
    /// For adapter authors: write the new tree hash into the manifest instead of checking it.
    #[arg(long)]
    repin: bool,
}

#[derive(clap::Args)]
pub struct Check {
    /// A folder name under `adapters/` (default: every one).
    game: Option<String>,
    /// The `adapters` folder (default: `adapters` here or in a parent folder).
    #[arg(long)]
    adapters: Option<PathBuf>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    /// Upstream game repository.
    upstream: String,
    /// Full sha of the upstream commit.
    commit: String,
    /// Git tree hash of upstream plus overlay plus SDK files: the build pin.
    tree: String,
    /// Files or folders copied from `sdk/<key>` to `<value>` in the game.
    #[serde(default)]
    sdk: BTreeMap<String, String>,
    /// What the machine must have; no part of the build, so the tree hash does not cover it.
    needs: Option<Needs>,
}

/// `[needs]`: what a machine must have to build and play the game. `gruesight doctor` checks it.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Needs {
    /// Programs on the PATH.
    #[serde(default)]
    pub programs: Vec<String>,
    /// Libraries, by the name `pkg-config` knows.
    #[serde(default)]
    pub libraries: Vec<String>,
    /// Homebrew packages that provide all of it.
    pub brew: Option<String>,
    /// The same for Ubuntu.
    pub apt: Option<String>,
    pub data: Option<Data>,
}

/// Game data that the user supplies.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Data {
    /// The environment variable that names its folder.
    pub env: String,
    /// The folder when the variable is not set; `~/` is the home folder.
    pub default: String,
    /// A file in that folder that shows the data is there.
    pub file: String,
}

/// Every adapter in the `adapters` folder, by name, with what its manifest says it needs.
pub fn needs(adapters: &Path) -> Vec<(String, Result<Option<Needs>>)> {
    let mut all: Vec<_> = std::fs::read_dir(adapters)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().join(MANIFEST).is_file())
        .map(|e| {
            (
                e.file_name().to_string_lossy().into_owned(),
                manifest(&e.path()).map(|(m, ..)| m.needs),
            )
        })
        .collect();
    all.sort_by(|a, b| a.0.cmp(&b.0));
    all
}

/// Copied next to the game but left out of the commit: tests of the build, not part of it.
const UNPINNED: [&str; 1] = [crate::movecheck::FILE];

/// Git with no user or system configuration, so hooks, signing, line endings and global ignores cannot change a hash.
fn git(dir: &Path, args: &[&str]) -> Command {
    let mut c = Command::new("git");
    c.arg("-C").arg(dir).args(args);
    for k in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_COMMON_DIR",
    ] {
        c.env_remove(k);
    }
    c
}

fn sealed(mut c: Command) -> Command {
    c.env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_ATTR_NOSYSTEM", "1");
    for who in ["AUTHOR", "COMMITTER"] {
        c.env(format!("GIT_{who}_NAME"), "gruesight")
            .env(format!("GIT_{who}_EMAIL"), "gruesight@localhost")
            .env(format!("GIT_{who}_DATE"), "2000-01-01T00:00:00+0000");
    }
    c
}

fn out(mut c: Command) -> Result<String> {
    let o = c.output().context("running git")?;
    ensure!(
        o.status.success(),
        "{c:?} failed:\n{}",
        String::from_utf8_lossy(&o.stderr).trim()
    );
    Ok(String::from_utf8_lossy(&o.stdout).trim().to_string())
}

/// Files under `from` (a file or a folder) as (source, path relative to `from`); hidden entries and caches are skipped.
fn files(from: &Path, rel: &Path, list: &mut Vec<(PathBuf, PathBuf)>) -> Result<()> {
    let here = if rel.as_os_str().is_empty() {
        from.to_path_buf()
    } else {
        from.join(rel)
    };
    let md =
        std::fs::symlink_metadata(&here).with_context(|| format!("reading {}", here.display()))?;
    ensure!(
        !md.is_symlink(),
        "{}: symlinks are not copied into a game",
        here.display()
    );
    if !md.is_dir() {
        list.push((here, rel.to_path_buf()));
        return Ok(());
    }
    for e in std::fs::read_dir(&here)? {
        let name = e?.file_name();
        let n = name.to_string_lossy();
        if !n.starts_with('.') && n != "__pycache__" && n != "runs" {
            files(from, &rel.join(&name), list)?;
        }
    }
    Ok(())
}

fn find_adapters(game: &str) -> Result<PathBuf> {
    let cwd = std::env::current_dir()?;
    cwd.ancestors()
        .map(|d| d.join("adapters"))
        .find(|d| d.join(game).join(MANIFEST).is_file())
        .with_context(|| {
            format!("no adapters/{game}/{MANIFEST} here or in a parent folder; pass --adapters DIR")
        })
}

fn check_name(game: &str) -> Result<()> {
    ensure!(
        !game.is_empty()
            && game
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'),
        "bad game name {game:?}"
    );
    Ok(())
}

/// The manifest of the adapter in `overlay`, with its path and text.
fn manifest(overlay: &Path) -> Result<(Manifest, PathBuf, String)> {
    let path = overlay.join(MANIFEST);
    let text =
        std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    let m: Manifest =
        toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
    ensure!(
        m.commit.len() >= 40 && m.commit.chars().all(|c| c.is_ascii_hexdigit()),
        "{}: commit must be a full sha",
        path.display()
    );
    Ok((m, path, text))
}

/// Copy the add-on files into the repo at `tree` and commit them; returns the combined tree hash.
/// The index must hold the upstream commit; its files need not be checked out.
fn combine(tree: &Path, overlay: &Path, sdk_root: &Path, m: &Manifest) -> Result<String> {
    let mut list = vec![];
    files(overlay, Path::new(""), &mut list)?;
    list.retain(|(_, rel)| rel != Path::new(MANIFEST));
    ensure!(
        !list.is_empty(),
        "{} holds no files to add",
        overlay.display()
    );
    for (from, to) in &m.sdk {
        let mut found = vec![];
        files(&sdk_root.join(from), Path::new(""), &mut found)?;
        ensure!(!found.is_empty(), "sdk/{from} holds no files");
        list.extend(found.into_iter().map(|(src, rel)| {
            (
                src,
                if rel.as_os_str().is_empty() {
                    PathBuf::from(to)
                } else {
                    Path::new(to).join(rel)
                },
            )
        }));
    }
    let index = out(sealed(git(tree, &["ls-files", "-z"])))?;
    let upstream: std::collections::HashSet<&Path> = index.split('\0').map(Path::new).collect();
    let mut pinned = vec![];
    for (src, rel) in &list {
        let dst = tree.join(rel);
        ensure!(
            std::fs::symlink_metadata(&dst).is_err()
                && !rel
                    .ancestors()
                    .any(|p| p != Path::new("") && upstream.contains(p)),
            "{}: already exists upstream or is added twice; adapters only add files",
            rel.display()
        );
        std::fs::create_dir_all(dst.parent().context("destination has no parent")?)?;
        std::fs::copy(src, &dst).with_context(|| format!("copying {}", src.display()))?;
        if !UNPINNED.iter().any(|u| rel == Path::new(u)) {
            pinned.push(rel.to_str().context("file names must be UTF-8")?);
        }
    }
    // Runs live inside the game folder; upstream's .gitignore is not ours to edit.
    std::fs::create_dir_all(tree.join(".git/info"))?;
    std::fs::write(
        tree.join(".git/info/exclude"),
        format!("runs/\n__pycache__/\n{}\n", UNPINNED.join("\n")),
    )?;
    let mut add = vec!["-c", "core.autocrlf=false", "add", "-f", "--"];
    add.extend(pinned);
    out(sealed(git(tree, &add)))?;
    out(sealed(git(
        tree,
        &[
            "commit",
            "-q",
            "--no-verify",
            "--no-gpg-sign",
            "-m",
            "gruesight overlay",
        ],
    )))?;
    out(sealed(git(tree, &["rev-parse", "HEAD^{tree}"])))
}

fn fetch(a: Fetch) -> Result<()> {
    check_name(&a.game)?;
    let adapters = match &a.adapters {
        Some(d) => d.clone(),
        None => find_adapters(&a.game)?,
    };
    let adapters = adapters
        .canonicalize()
        .with_context(|| format!("reading {}", adapters.display()))?;
    let overlay = adapters.join(&a.game);
    let (m, manifest, text) = manifest(&overlay)?;
    let sdk_root = adapters
        .parent()
        .context("the adapters folder has no parent")?
        .join("sdk");
    let dest = std::env::current_dir()?.join(
        a.out
            .clone()
            .unwrap_or_else(|| Path::new("games").join(&a.game)),
    );

    if dest.exists() {
        // Idempotent for the same build; never overwrite a folder that may hold runs.
        let have = out(sealed(git(&dest, &["rev-parse", "HEAD^{tree}"]))).ok();
        if a.repin
            || have.as_deref() != Some(m.tree.as_str())
            || !out(sealed(git(&dest, &["status", "--porcelain"])))?.is_empty()
        {
            bail!(
                "{} exists and is not a clean fetch of this build (it may hold runs): move it away or pass --out DIR",
                dest.display()
            );
        }
        println!("already fetched: {}", dest.display());
    } else {
        let parent = dest.parent().context("--out has no parent folder")?;
        std::fs::create_dir_all(parent)?;
        let tmp = tempfile::Builder::new()
            .prefix(".fetch-")
            .tempdir_in(parent)?; // removed on any failure
        let tree = tmp.path();
        let url = a.upstream.as_deref().unwrap_or(&m.upstream);
        out(sealed(git(tree, &["init", "-q"])))?;
        println!("fetching {url} at {}", &m.commit[..10]);
        out(git(
            tree,
            &["fetch", "-q", "--depth", "1", "--", url, &m.commit],
        ))?; // the user's git config applies here: proxies, credentials
        out(sealed(git(
            tree,
            &[
                "-c",
                "core.autocrlf=false",
                "checkout",
                "-q",
                "--detach",
                &m.commit,
            ],
        )))?;
        let got = combine(tree, &overlay, &sdk_root, &m)?;
        if a.repin {
            let line = text
                .lines()
                .find(|l| l.trim_start().starts_with("tree"))
                .context("the manifest has no tree line")?;
            std::fs::write(
                &manifest,
                text.replacen(line, &format!("tree = \"{got}\""), 1),
            )?;
            println!("repinned {}: tree {got}", manifest.display());
        } else {
            ensure!(
                got == m.tree,
                "build pin mismatch for {}: the combined tree is {got}, {} says {}\nthe overlay or SDK files changed; if that is intended, run again with --repin",
                a.game,
                manifest.display(),
                m.tree
            );
        }
        // `tempdir` makes the folder private (0700); give the game folder ordinary permissions.
        std::fs::set_permissions(tree, std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
        std::fs::rename(tmp.keep(), &dest)
            .with_context(|| format!("moving the game to {}", dest.display()))?;
        println!("pinned tree {got}");
    }

    // Build: adapters build on first start, so one `hello` both builds and proves the adapter runs.
    let game = Game::load(&dest)?;
    println!("building and starting the adapter");
    let (adapter, hello) =
        Adapter::spawn(&game.cfg.adapter, &game.live_workdir()).with_context(|| {
            format!(
                "the game was fetched to {} but its adapter did not start",
                dest.display()
            )
        })?;
    adapter.quit()?;
    println!(
        "ready: {} ({} {})\ncheck it with: gruesight lint {}",
        dest.display(),
        hello.game,
        hello.game_version,
        dest.display()
    );
    Ok(())
}

/// The combined tree hash of one adapter, from upstream's file list alone.
fn combined_tree(overlay: &Path, sdk_root: &Path, m: &Manifest) -> Result<String> {
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path();
    out(sealed(git(dir, &["init", "-q"])))?;
    // A partial clone: git gets the names and hashes of upstream's files and, only if it needs one (.gitattributes), a file's content.
    out(sealed(git(dir, &["remote", "add", "origin", &m.upstream])))?;
    out(git(
        dir,
        &[
            "fetch",
            "-q",
            "--depth",
            "1",
            "--filter=blob:none",
            "origin",
            &m.commit,
        ],
    ))?;
    out(sealed(git(
        dir,
        &["update-ref", "--no-deref", "HEAD", &m.commit],
    )))?;
    out(sealed(git(dir, &["read-tree", &m.commit])))?;
    combine(dir, overlay, sdk_root, m)
}

fn check(a: Check) -> Result<()> {
    let adapters = match (&a.adapters, &a.game) {
        (Some(d), _) => d.clone(),
        (None, Some(g)) => find_adapters(g)?,
        (None, None) => std::env::current_dir()?
            .ancestors()
            .map(|d| d.join("adapters"))
            .find(|d| d.is_dir())
            .context("no adapters folder here or in a parent folder; pass --adapters DIR")?,
    };
    let adapters = adapters
        .canonicalize()
        .with_context(|| format!("reading {}", adapters.display()))?;
    let sdk_root = adapters
        .parent()
        .context("the adapters folder has no parent")?
        .join("sdk");
    let mut games = match a.game {
        Some(g) => vec![g],
        None => std::fs::read_dir(&adapters)?
            .flatten()
            .filter(|e| e.path().join(MANIFEST).is_file())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect(),
    };
    games.sort();
    ensure!(
        !games.is_empty(),
        "{} holds no adapters",
        adapters.display()
    );
    let mut bad = 0;
    for g in &games {
        check_name(g)?;
        let overlay = adapters.join(g);
        let tree = manifest(&overlay)
            .and_then(|(m, ..)| Ok((combined_tree(&overlay, &sdk_root, &m)?, m.tree)));
        match tree {
            Ok((got, want)) if got == want => println!("ok: {g} {got}"),
            Ok((got, want)) => {
                bad += 1;
                println!(
                    "STALE: {g}: the files make {got}, {MANIFEST} says {want}\n  if the change is intended: gruesight adapter fetch {g} --repin --out <new folder>, then gruesight lint <new folder>"
                );
            }
            Err(e) => {
                bad += 1;
                println!("ERROR: {g}: {e:#}");
            }
        }
    }
    ensure!(
        bad == 0,
        "{bad} of {} adapters failed the build pin check",
        games.len()
    );
    Ok(())
}

pub fn run(cmd: AdapterCmd) -> Result<()> {
    match cmd {
        AdapterCmd::Fetch(a) => fetch(a),
        AdapterCmd::Check(a) => check(a),
    }
}
