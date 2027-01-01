//! Pin a run to the game commit it was created on: a read-only snapshot of the commit in a
//! cache, or (for `--allow-dirty`) a copy of the working tree inside the run directory.
//! Note: gitignored, LFS, and generated files are omitted from snapshots; a game that needs them
//! must commit them, use `--allow-dirty`, or generate them with a `prepare` command.

use crate::config::Game;
use crate::protocol::{Build, RendererRecord};
use anyhow::{Context, Result, bail};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime};

const SNAPSHOT: &str = "snapshot";
/// Written into a snapshot root once `prepare` has run there.
const PREPARED: &str = ".gruesight-prepared";
/// Touched whenever a snapshot is used; its mtime is the snapshot's "last used".
const LAST_USED: &str = ".gruesight-last-used";
const FULL_ROOT: &str = ".gruesight-full-root";
const SCRIPT_EXTS: [&str; 7] = [".lua", ".py", ".js", ".mjs", ".cjs", ".sh", ".rb"];

fn git(dir: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .context("running git")?;
    if !out.status.success() {
        bail!(
            "git {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(out.stdout)
}

fn git_s(dir: &Path, args: &[&str]) -> Result<String> {
    Ok(String::from_utf8_lossy(&git(dir, args)?)
        .trim_end_matches('\n')
        .to_string())
}

/// Short HEAD of the repo holding `dir`, for messages.
pub fn head_short(dir: &Path) -> String {
    git_s(dir, &["rev-parse", "--short", "HEAD"]).unwrap_or_else(|_| "unknown".into())
}

/// A workdir in a git repo (and not gitignored: scratch dirs inside an unrelated repo are not games).
fn repo_root(workdir: &Path) -> Option<PathBuf> {
    if !workdir.is_dir() {
        return None;
    }
    let root = git_s(workdir, &["rev-parse", "--show-toplevel"]).ok()?;
    let ignored = Command::new("git")
        .arg("-C")
        .arg(workdir)
        .args(["check-ignore", "-q", "."])
        .status()
        .ok()?
        .success();
    (!ignored).then(|| PathBuf::from(root))
}

fn cache_dir() -> Result<PathBuf> {
    let env = |k: &str| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    if let Some(c) = env("GRUESIGHT_CACHE") {
        return Ok(c);
    }
    if let Some(c) = env("XDG_CACHE_HOME") {
        return Ok(c.join("gruesight"));
    }
    Ok(env("HOME")
        .context("no GRUESIGHT_CACHE, XDG_CACHE_HOME or HOME for the snapshot cache")?
        .join(".cache/gruesight"))
}

/// `<cache>/<repo dir name>`: all snapshots of one repo. The repo name stands in for the game
/// name, which is only known after the adapter is up; the commit makes the path unique anyway.
fn repo_cache(root: &Path) -> Result<PathBuf> {
    let name: String = root
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let name: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || "-_.".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    Ok(cache_dir()?.join(if name.is_empty() { "game".into() } else { name }))
}

/// `<commit>`, or `<commit>-<8 hex of fnv(prepare)>` so changing `prepare` re-extracts.
/// Extra snapshot paths (beyond the workdir) are part of the key too.
fn snapshot_name(commit: &str, prepare: Option<&[String]>, extra: &[String]) -> String {
    if prepare.is_none() && extra.is_empty() {
        return commit.to_string();
    }
    let key = format!(
        "{}\u{1}{}",
        prepare.map(|p| p.join("\0")).unwrap_or_default(),
        extra.join("\0")
    );
    let mut h: u64 = 0xcbf29ce484222325; // FNV-1a: stable across Rust versions, unlike DefaultHasher
    for b in key.bytes() {
        h = (h ^ b as u64).wrapping_mul(0x100000001b3);
    }
    format!("{commit}-{:08x}", h >> 32)
}

/// The snapshot's repo paths: `paths`, or just the prefix for runs recorded before `paths` existed.
fn snap_paths(prefix: &str, paths: &[String]) -> Vec<String> {
    if paths.is_empty() {
        vec![prefix.to_string()]
    } else {
        paths.to_vec()
    }
}

/// Repo-relative directories of argv files that live outside the workdir prefix.
fn argv_dirs(prefix: &str, argv: &[&str]) -> Vec<String> {
    use std::path::Component;
    let mut out: Vec<String> = vec![];
    for a in argv {
        let mut parts: Vec<String> = vec![];
        for c in Path::new(prefix)
            .join(a)
            .parent()
            .unwrap_or(Path::new(""))
            .components()
        {
            match c {
                Component::Normal(s) => parts.push(s.to_string_lossy().into_owned()),
                Component::ParentDir if parts.pop().is_some() => {}
                Component::CurDir => {}
                _ => {
                    parts.clear();
                    parts.push("..".into()); // escapes the repo: can't be snapshotted
                    break;
                }
            }
        }
        let dir = if parts.is_empty() {
            String::new()
        } else {
            format!("{}/", parts.join("/"))
        };
        if parts.first().is_some_and(|p| p == "..") || dir.starts_with(prefix) || out.contains(&dir)
        {
            continue;
        }
        out.push(dir);
    }
    out
}

fn touch(snapshot: &Path) {
    if let Ok(f) = std::fs::File::open(snapshot.join(LAST_USED)) {
        let _ = f.set_modified(SystemTime::now());
    }
}

/// Run `prepare` with cwd = `workdir`; on failure the error carries the output tail.
fn run_prepare(prepare: &[String], workdir: &Path) -> Result<()> {
    let out = Command::new(&prepare[0])
        .args(&prepare[1..])
        .current_dir(workdir)
        .output()
        .with_context(|| format!("running prepare {:?}", prepare))?;
    if !out.status.success() {
        let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
        text.push_str(&String::from_utf8_lossy(&out.stderr));
        let tail: Vec<&str> = text.lines().rev().take(20).collect();
        bail!(
            "prepare {:?} failed ({}):\n{}",
            prepare,
            out.status,
            tail.into_iter().rev().collect::<Vec<_>>().join("\n")
        );
    }
    Ok(())
}

/// Extract `commit` (just the workdir subtree `prefix`) into the cache (no-op if present) and return its path.
fn cached(
    root: &Path,
    commit: &str,
    prefix: &str,
    paths: &[String],
    prepare: Option<&[String]>,
) -> Result<PathBuf> {
    let parent = repo_cache(root)?;
    let extra: Vec<String> = paths
        .iter()
        .filter(|p| p.as_str() != prefix)
        .cloned()
        .collect();
    let legacy = parent.join(snapshot_name(commit, prepare, &extra));
    // Older extracts keyed only on commit, prepare and extra paths. Two sibling games (or
    // a root game after a subtree) could silently pick up the wrong prepared files.
    let key = serde_json::to_vec(&(prefix, paths, prepare))?;
    let scoped = parent.join(format!("{commit}-scope-{}", crate::notebook::sha_hex(&key)));
    let dest = if prefix.is_empty()
        && !scoped.exists()
        && (!legacy.exists() || legacy.join(FULL_ROOT).is_file())
    {
        legacy.clone()
    } else {
        scoped
    };
    if dest.exists() {
        touch(&dest);
        return Ok(dest);
    }
    if let Err(e) = git(root, &["cat-file", "-e", &format!("{commit}^{{commit}}")]) {
        // An old cache can be the only surviving copy of a recorded build. Preserve that
        // replay path when its workdir exists; replay still verifies events and hashes.
        if legacy.join(prefix).is_dir() {
            touch(&legacy);
            return Ok(legacy);
        }
        return Err(e).with_context(|| {
            format!(
                "commit {commit} no longer exists in {}; this run cannot be replayed",
                root.display()
            )
        });
    }
    std::fs::create_dir_all(&parent)?;
    let tmp = parent.join(format!(
        ".{}.tmp{}",
        dest.file_name().unwrap().to_string_lossy(),
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir(&tmp)?;
    let made = extract(root, commit, prefix, paths, prepare, &parent, &tmp);
    if let Err(e) = made {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(e);
    }
    match std::fs::rename(&tmp, &dest) {
        Ok(()) => readonly(&dest)?,
        Err(_) if dest.exists() => std::fs::remove_dir_all(&tmp)?, // lost a race; theirs is identical
        Err(e) => return Err(e).with_context(|| format!("creating {}", dest.display())),
    }
    touch(&dest);
    Ok(dest)
}

fn extract(
    root: &Path,
    commit: &str,
    prefix: &str,
    paths: &[String],
    prepare: Option<&[String]>,
    repo_cache: &Path,
    tmp: &Path,
) -> Result<()> {
    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(root)
        .args(["archive", "--format=tar", commit]);
    if !paths.iter().any(|p| p.is_empty()) {
        cmd.arg("--").args(paths); // the workdir subtree plus adapter dirs outside it, not the whole repo
    }
    let mut archive = cmd
        .stdout(Stdio::piped())
        .spawn()
        .context("running git archive")?;
    let tar = Command::new("tar")
        .arg("-x")
        .arg("-C")
        .arg(tmp)
        .stdin(Stdio::from(archive.stdout.take().unwrap()))
        .status()
        .context("running tar")?;
    if !archive.wait()?.success() || !tar.success() {
        bail!("extracting commit {commit} of {} failed", root.display());
    }
    if let Some(p) = prepare {
        run_prepare(p, &tmp.join(prefix))?; // runs at the temp path, so prepared outputs must not embed absolute paths
        std::fs::write(tmp.join(PREPARED), "")?;
    }
    std::fs::write(tmp.join(LAST_USED), "")?;
    if prefix.is_empty() {
        std::fs::write(tmp.join(FULL_ROOT), "")?;
    }
    if let Some(other) = most_recent_snapshot(repo_cache, tmp) {
        hardlink_unchanged(&other, tmp, Path::new(""))?;
    }
    Ok(())
}

/// The most recently used finished snapshot in `repo_cache` other than `skip`.
fn most_recent_snapshot(repo_cache: &Path, skip: &Path) -> Option<PathBuf> {
    snapshots(repo_cache)
        .into_iter()
        .filter(|(p, _)| p != skip)
        .max_by_key(|(_, t)| *t)
        .map(|(p, _)| p)
}

/// Finished snapshot dirs of one repo cache with their last-used time.
fn snapshots(repo_cache: &Path) -> Vec<(PathBuf, SystemTime)> {
    let Ok(rd) = std::fs::read_dir(repo_cache) else {
        return vec![];
    };
    rd.flatten()
        .filter(|e| !e.file_name().to_string_lossy().starts_with('.') && e.path().is_dir())
        .map(|e| {
            let p = e.path();
            let t = std::fs::metadata(p.join(LAST_USED))
                .or_else(|_| std::fs::metadata(&p))
                .and_then(|m| m.modified())
                .unwrap_or(SystemTime::UNIX_EPOCH);
            (p, t)
        })
        .collect()
}

/// Replace files of `new` that are byte-identical (same mode) to the same path under `old` with hard links.
/// Safe because finished snapshots are read-only.
fn hardlink_unchanged(old: &Path, new: &Path, rel: &Path) -> Result<()> {
    for e in std::fs::read_dir(new.join(rel))? {
        let e = e?;
        let name = e.file_name();
        let s = name.to_string_lossy();
        if rel.as_os_str().is_empty()
            && (s.starts_with(".gruesight-") || s.starts_with(".playtrace-"))
        {
            continue; // per-snapshot markers
        }
        let r = rel.join(&name);
        let (np, op) = (new.join(&r), old.join(&r));
        let md = e.metadata()?; // symlink metadata: DirEntry does not follow
        if md.is_dir() {
            hardlink_unchanged(old, new, &r)?;
        } else if md.is_file() {
            let Ok(om) = std::fs::symlink_metadata(&op) else {
                continue;
            };
            if om.is_file()
                && om.len() == md.len()
                && om.mode() & 0o7777 & !0o222 == md.mode() & 0o7777 & !0o222
                && om.ino() != md.ino()
                && std::fs::read(&np)? == std::fs::read(&op)?
            {
                std::fs::remove_file(&np)?;
                std::fs::hard_link(&op, &np)?;
            }
        }
    }
    Ok(())
}

fn readonly(p: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let md = std::fs::symlink_metadata(p)?;
    if md.is_dir() {
        for e in std::fs::read_dir(p)? {
            readonly(&e?.path())?;
        }
    }
    if !md.is_symlink() {
        std::fs::set_permissions(
            p,
            PermissionsExt::from_mode(md.permissions().mode() & !0o222),
        )?;
    }
    Ok(())
}

fn writable(p: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let Ok(md) = std::fs::symlink_metadata(p) else {
        return;
    };
    if md.is_symlink() {
        return;
    }
    let _ = std::fs::set_permissions(
        p,
        PermissionsExt::from_mode(md.permissions().mode() | 0o200),
    );
    if md.is_dir()
        && let Ok(rd) = std::fs::read_dir(p)
    {
        rd.flatten().for_each(|e| writable(&e.path()));
    }
}

/// What `Run::create` needs to pin: decided before the adapter starts.
pub struct Plan {
    root: PathBuf,
    commit: String,
    prefix: String,
    /// Dirty tree: the files to copy into the run.
    files: Option<Vec<PathBuf>>,
    prepare: Option<Vec<String>>,
    /// Adapter and renderer argv, for the "is it in the snapshot" check.
    argv: Vec<String>,
    /// Recorded into `Build` so a pinned run keeps the command lines it was made with.
    adapter: Vec<String>,
    renderer: Option<RendererRecord>,
    /// Repo paths to snapshot (prefix + adapter dirs outside it).
    paths: Vec<String>,
    live: PathBuf,
    runs_dir: PathBuf,
}

/// `None` (with a stderr note) when the workdir is not in a git repo; an error when the tree is
/// dirty and `allow_dirty` is off.
pub fn plan(workdir: &Path, allow_dirty: bool, game: &Game) -> Result<Option<Plan>> {
    let Some(root) = repo_root(workdir) else {
        crate::lexicon::warn(&format!(
            "note: {} is not in a git repo; the run is not pinned to a commit",
            workdir.display()
        ));
        return Ok(None);
    };
    let commit =
        git_s(&root, &["rev-parse", "HEAD"]).context("the game repo has no commits to pin to")?;
    let prefix = git_s(workdir, &["rev-parse", "--show-prefix"])?;
    let mut changed: Vec<String> = String::from_utf8_lossy(&git(
        &root,
        &["status", "--porcelain", "--untracked-files=no"],
    )?)
    .lines()
    .map(|l| l.get(3..).unwrap_or(l).to_string())
    .collect();
    changed.extend(
        String::from_utf8_lossy(&git(&root, &["ls-files", "-o", "--exclude-standard"])?)
            .lines()
            .map(String::from),
    );
    let files = if changed.is_empty() {
        None
    } else if allow_dirty {
        let raw = git(&root, &["ls-files", "-co", "--exclude-standard", "-z"])?;
        Some(
            raw.split(|b| *b == 0)
                .filter(|s| !s.is_empty())
                .map(|s| PathBuf::from(String::from_utf8_lossy(s).into_owned()))
                .collect(),
        )
    } else {
        let more = if changed.len() > 10 {
            format!(" (and {} more)", changed.len() - 10)
        } else {
            String::new()
        };
        bail!(
            "the game tree has uncommitted changes, so a run cannot be pinned to a commit: {}{more}\ncommit them, or pass --allow-dirty to snapshot the working tree into the run",
            changed
                .iter()
                .take(10)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        );
    };
    let r = game.cfg.renderer();
    let argv: Vec<String> = game
        .cfg
        .adapter
        .iter()
        .chain(r.frames.iter().flatten())
        .chain(r.audio.iter().flatten())
        .cloned()
        .collect();
    let mut plan = Plan {
        root,
        commit,
        prefix,
        files,
        prepare: game.cfg.prepare.clone(),
        argv,
        adapter: game.cfg.adapter.clone(),
        renderer: (r.frames.is_some() || r.audio.is_some() || r.log).then(|| RendererRecord {
            frames: r.frames.clone(),
            audio: r.audio.clone(),
            log: r.log,
        }),
        paths: vec![],
        live: workdir.to_path_buf(),
        runs_dir: game.dir.join(&game.cfg.runs_dir),
    };
    let outside = argv_dirs(&plan.prefix, &plan.paths().collect::<Vec<_>>());
    plan.paths = if outside.is_empty() {
        vec![]
    } else {
        std::iter::once(plan.prefix.clone())
            .chain(outside)
            .collect()
    };
    Ok(Some(plan))
}

impl Plan {
    /// Make the snapshot (in the cache, or inside `run_dir`); returns the build record and the pinned workdir.
    pub fn materialize(&self, run_dir: &Path) -> Result<(Build, PathBuf)> {
        let prepare = self.prepare.as_deref();
        let (snapshot, root) = match &self.files {
            None => (
                None,
                cached(
                    &self.root,
                    &self.commit,
                    &self.prefix,
                    &snap_paths(&self.prefix, &self.paths),
                    prepare,
                )?,
            ),
            Some(files) => {
                let dest = run_dir.join(SNAPSHOT);
                let keep = snap_paths(&self.prefix, &self.paths);
                let mine: Vec<PathBuf> = files
                    .iter()
                    .filter(|f| keep.iter().any(|p| f.starts_with(p)))
                    .cloned()
                    .collect();
                copy_tree(&self.root, &dest, &mine)?;
                if let Some(p) = prepare {
                    run_prepare(p, &dest.join(&self.prefix))?;
                    std::fs::write(dest.join(PREPARED), "")?;
                }
                (Some(SNAPSHOT.to_string()), dest)
            }
        };
        let tree = if snapshot.is_none() {
            git_s(
                &self.root,
                &["rev-parse", &format!("{}^{{tree}}", self.commit)],
            )
            .ok()
        } else {
            None
        };
        let build = Build {
            commit: self.commit.clone(),
            tree,
            prefix: self.prefix.clone(),
            snapshot,
            paths: self.paths.clone(),
            adapter: self.adapter.clone(),
            prepare: self.prepare.clone(),
            renderer: self.renderer.clone(),
        };
        let workdir = root.join(&build.prefix);
        self.check_argv(&workdir)?;
        self.warn_ignored();
        Ok((build, workdir))
    }

    /// Argv elements that name a file in the live workdir must exist in the snapshot too.
    fn paths(&self) -> impl Iterator<Item = &str> {
        self.argv.iter().map(String::as_str).filter(|a| {
            let p = Path::new(a);
            !a.starts_with('-')
                && p.is_relative()
                && (a.contains('/') || SCRIPT_EXTS.iter().any(|e| a.ends_with(e)))
                && self.live.join(p).exists()
        })
    }

    fn check_argv(&self, snap_workdir: &Path) -> Result<()> {
        for a in self.paths() {
            if std::fs::symlink_metadata(snap_workdir.join(a)).is_err() {
                bail!(
                    "{a} is in the working tree but not in the pinned snapshot of {}: is it gitignored or uncommitted? (see `git check-ignore -v {a}`); commit it{}",
                    &self.commit[..self.commit.len().min(10)],
                    if self.prepare.is_some() {
                        ", or make your `prepare` command generate it"
                    } else {
                        " or add a `prepare` step"
                    }
                );
            }
        }
        Ok(())
    }

    /// Warn about git-ignored files beside the adapter: they will not be in any snapshot.
    fn warn_ignored(&self) {
        let mut dirs: Vec<String> = self
            .paths()
            .map(|a| {
                Path::new(a)
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .map_or(".".into(), |p| p.to_string_lossy().into_owned())
            })
            .collect();
        dirs.sort();
        dirs.dedup();
        if dirs.is_empty() {
            return;
        }
        let mut args = vec![
            "ls-files",
            "-o",
            "-i",
            "--exclude-standard",
            "--directory",
            "--",
        ];
        args.extend(dirs.iter().map(String::as_str));
        let Ok(out) = git(&self.live, &args) else {
            return;
        };
        let found: Vec<String> = String::from_utf8_lossy(&out)
            .lines()
            .filter(|l| !self.live.join(l).starts_with(&self.runs_dir))
            .map(String::from)
            .collect();
        if !found.is_empty() {
            let more = if found.len() > 10 {
                format!(" (and {} more)", found.len() - 10)
            } else {
                String::new()
            };
            crate::lexicon::warn(&format!(
                "warning: these ignored files exist next to the adapter but won't be in snapshots: {}{more}; commit them or add a `prepare` step",
                found
                    .iter()
                    .take(10)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    }
}

fn copy_tree(from: &Path, to: &Path, files: &[PathBuf]) -> Result<()> {
    for f in files {
        let (src, dst) = (from.join(f), to.join(f));
        let Ok(md) = std::fs::symlink_metadata(&src) else {
            continue;
        }; // tracked but deleted
        std::fs::create_dir_all(dst.parent().unwrap())?;
        if md.is_symlink() {
            std::os::unix::fs::symlink(std::fs::read_link(&src)?, &dst)?;
        } else if md.is_file() {
            std::fs::copy(&src, &dst).with_context(|| format!("copying {}", src.display()))?; // keeps the mode, executable bit included
        } // else a submodule: not copied
    }
    std::fs::create_dir_all(to)?;
    Ok(())
}

/// Copy a directory tree (files keep their mode, symlinks stay symlinks).
pub fn copy_dir(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let (src, dst) = (e.path(), to.join(e.file_name()));
        let ty = e.file_type()?;
        if ty.is_symlink() {
            std::os::unix::fs::symlink(std::fs::read_link(&src)?, &dst)?;
        } else if ty.is_dir() {
            copy_dir(&src, &dst)?;
        } else {
            std::fs::copy(&src, &dst).with_context(|| format!("copying {}", src.display()))?;
        }
    }
    Ok(())
}

/// The root a run's code lives in, from its header's build record; creates the cache entry if missing.
/// Read the game config (`gruesight.toml` or legacy `playtrace.toml`) stored at `commit` in the game repo, if any.
pub fn config_at_commit(game_dir: &Path, commit: &str) -> Option<String> {
    let repo = repo_root(game_dir)?;
    let rel = game_dir
        .canonicalize()
        .ok()
        .and_then(|g| {
            repo.canonicalize()
                .ok()
                .and_then(|r| g.strip_prefix(r).ok().map(PathBuf::from))
        })
        .unwrap_or_default();
    for name in [crate::config::FILE, crate::config::LEGACY_FILE] {
        let spec_path = if rel.as_os_str().is_empty() {
            name.to_string()
        } else {
            format!("{}/{name}", rel.to_string_lossy())
        };
        let out = Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(["show", &format!("{commit}:{spec_path}")])
            .output()
            .ok()?;
        if out.status.success() {
            return String::from_utf8(out.stdout).ok();
        }
    }
    None
}

pub fn resolve(
    run_dir: &Path,
    live_workdir: &Path,
    build: &Build,
    prepare: Option<&[String]>,
) -> Result<PathBuf> {
    let root = match &build.snapshot {
        Some(s) => run_dir.join(s),
        None => {
            let repo = repo_root(live_workdir).with_context(|| {
                format!(
                    "run is pinned to commit {} but {} is not in a git repo",
                    build.commit,
                    live_workdir.display()
                )
            })?;
            cached(
                &repo,
                &build.commit,
                &build.prefix,
                &snap_paths(&build.prefix, &build.paths),
                prepare,
            )?
        }
    };
    Ok(root.join(&build.prefix))
}

#[derive(clap::Subcommand)]
pub enum CacheCmd {
    /// List cached snapshots: commit, size on disk (hardlinked bytes counted once), age, last used.
    List,
    /// Remove the least recently used snapshots (default: keep the 3 most recent per repo).
    Prune {
        /// Snapshots to keep per repo (default 3 unless --older-than is given alone).
        #[arg(long)]
        keep: Option<usize>,
        /// Also (or instead) remove snapshots unused for more than this many days.
        #[arg(long)]
        older_than: Option<u64>,
        /// Print what would be removed; remove nothing.
        #[arg(long)]
        dry_run: bool,
    },
}

/// Disk bytes of `p`, counting each inode once across `seen`.
fn disk_size(p: &Path, seen: &mut std::collections::HashSet<(u64, u64)>) -> u64 {
    let Ok(md) = std::fs::symlink_metadata(p) else {
        return 0;
    };
    let mut n = if seen.insert((md.dev(), md.ino())) {
        md.blocks() * 512
    } else {
        0
    };
    if md.is_dir()
        && let Ok(rd) = std::fs::read_dir(p)
    {
        n += rd
            .flatten()
            .map(|e| disk_size(&e.path(), seen))
            .sum::<u64>();
    }
    n
}

fn human(n: u64) -> String {
    let mut v = n as f64;
    for u in ["B", "K", "M", "G"] {
        if v < 1024.0 || u == "G" {
            return if u == "B" {
                format!("{n}B")
            } else {
                format!("{v:.1}{u}")
            };
        }
        v /= 1024.0;
    }
    unreachable!()
}

fn age(t: SystemTime) -> String {
    let secs = SystemTime::now()
        .duration_since(t)
        .unwrap_or_default()
        .as_secs();
    humantime::format_duration(Duration::from_secs(if secs >= 60 {
        secs / 60 * 60
    } else {
        secs
    }))
    .to_string()
    .split(' ')
    .take(2)
    .collect::<Vec<_>>()
    .join(" ")
}

/// Every repo cache dir under the cache root, with its snapshots (most recently used first).
type RepoSnapshots = (String, Vec<(PathBuf, SystemTime)>);

fn all_snapshots() -> Result<Vec<RepoSnapshots>> {
    let root = cache_dir()?;
    let mut repos: Vec<RepoSnapshots> = std::fs::read_dir(&root)
        .map(|rd| {
            rd.flatten()
                .filter(|e| e.path().is_dir())
                .map(|e| {
                    (
                        e.file_name().to_string_lossy().into_owned(),
                        snapshots(&e.path()),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    repos.sort_by(|a, b| a.0.cmp(&b.0));
    for (_, s) in &mut repos {
        s.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    }
    Ok(repos)
}

pub fn cache(cmd: CacheCmd) -> Result<()> {
    let repos = all_snapshots()?;
    match cmd {
        CacheCmd::List => {
            let mut seen = std::collections::HashSet::new();
            let mut total = 0;
            for (repo, snaps) in &repos {
                for (p, t) in snaps {
                    let name = p.file_name().unwrap().to_string_lossy();
                    let mut own = std::collections::HashSet::new();
                    let size = disk_size(p, &mut own);
                    total += disk_size(p, &mut seen);
                    let commit = name.split('-').next().unwrap_or(&name);
                    let prepared = if p.join(PREPARED).exists() {
                        " prepared"
                    } else {
                        ""
                    };
                    println!(
                        "{repo}/{name}\tcommit {}\t{}\tlast used {} ago{prepared}",
                        &commit[..commit.len().min(10)],
                        human(size),
                        age(*t)
                    );
                }
            }
            println!(
                "{} snapshots, {} on disk in {}",
                repos.iter().map(|r| r.1.len()).sum::<usize>(),
                human(total),
                cache_dir()?.display()
            );
        }
        CacheCmd::Prune {
            keep,
            older_than,
            dry_run,
        } => {
            let keep = keep.or(if older_than.is_some() { None } else { Some(3) });
            let limit = older_than.map(|d| Duration::from_secs(d * 86400));
            for (repo, snaps) in &repos {
                for (i, (p, t)) in snaps.iter().enumerate() {
                    let old = limit.is_some_and(|l| {
                        SystemTime::now().duration_since(*t).unwrap_or_default() > l
                    });
                    if keep.is_some_and(|k| i >= k) || old {
                        println!(
                            "{}remove {repo}/{}",
                            if dry_run { "would " } else { "" },
                            p.file_name().unwrap().to_string_lossy()
                        );
                        if !dry_run {
                            writable(p);
                            std::fs::remove_dir_all(p)
                                .with_context(|| format!("removing {}", p.display()))?;
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn argv_dirs_outside_the_workdir() {
        assert_eq!(
            super::argv_dirs("src/", &["../gruesight/adapter.lua"]),
            ["gruesight/"]
        );
        assert!(
            super::argv_dirs("", &["tools/gruesight/adapter.lua"]).is_empty(),
            "inside the workdir"
        );
        assert!(
            super::argv_dirs("src/", &["lib/x.lua"]).is_empty(),
            "inside the workdir"
        );
        assert!(
            super::argv_dirs("", &["../../elsewhere/x.lua"]).is_empty(),
            "outside the repo: not snapshotable"
        );
    }

    #[test]
    fn hardlink_unchanged_skips_gruesight_and_legacy_playtrace_markers() {
        use std::os::unix::fs::MetadataExt;
        let d = tempfile::tempdir().unwrap();
        let (old, new) = (d.path().join("old"), d.path().join("new"));
        std::fs::create_dir_all(&old).unwrap();
        std::fs::create_dir_all(&new).unwrap();
        for name in ["same.txt", ".gruesight-prepared", ".playtrace-prepared"] {
            std::fs::write(old.join(name), "x").unwrap();
            std::fs::write(new.join(name), "x").unwrap();
        }
        super::hardlink_unchanged(&old, &new, std::path::Path::new("")).unwrap();
        let ino = |p: std::path::PathBuf| std::fs::metadata(p).unwrap().ino();
        assert_eq!(ino(old.join("same.txt")), ino(new.join("same.txt")));
        assert_ne!(
            ino(old.join(".gruesight-prepared")),
            ino(new.join(".gruesight-prepared"))
        );
        assert_ne!(
            ino(old.join(".playtrace-prepared")),
            ino(new.join(".playtrace-prepared"))
        );
    }
}
