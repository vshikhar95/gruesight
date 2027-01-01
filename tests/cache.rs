//! Snapshot extras: adapter-path checks, `prepare`, hardlinks between snapshots, `cache list|prune`.

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_gruesight");

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn head(dir: &Path) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["rev-parse", "HEAD"])
        .output()
        .unwrap();
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

/// Committed repo with the mock adapter, the given toml and extra `.gitignore` lines; (game dir, cache dir).
fn repo(name: &str, toml: &str, ignore: &str) -> (PathBuf, PathBuf) {
    let base = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    if base.exists() {
        let _ = Command::new("chmod")
            .args(["-R", "u+w"])
            .arg(&base)
            .status();
    }
    let _ = fs::remove_dir_all(&base);
    let dir = base.join("game");
    fs::create_dir_all(&dir).unwrap();
    fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/mock_adapter.py"),
        dir.join("adapter.py"),
    )
    .unwrap();
    fs::write(dir.join("gruesight.toml"), toml).unwrap();
    fs::write(dir.join(".gitignore"), format!("runs/\n{ignore}")).unwrap();
    fs::write(dir.join("data.txt"), "unchanged").unwrap();
    git(&dir, &["init", "-q"]);
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-q", "-m", "init"]);
    (dir, base.join("cache"))
}

const BASIC: &str = "adapter = [\"python3\", \"adapter.py\"]\nhash_interval = 30\n";

fn pt(cache: &Path, args: &[&str]) -> Output {
    Command::new(BIN)
        .args(args)
        .env("GRUESIGHT_CACHE", cache)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap()
}

fn ok(cache: &Path, args: &[&str]) -> (String, String) {
    let out = pt(cache, args);
    assert!(
        out.status.success(),
        "{args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    (
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

fn new_run(cache: &Path, dir: &Path) -> (String, String) {
    ok(cache, &["new", dir.to_str().unwrap()])
}

#[test]
fn adapter_path_missing_from_the_snapshot_is_an_error() {
    let toml = "adapter = [\"python3\", \"adapter.py\", \"gen/x.lua\"]\nhash_interval = 30\n";
    let (dir, cache) = repo("cache_missing", toml, "gen/\n");
    fs::create_dir(dir.join("gen")).unwrap();
    fs::write(dir.join("gen/x.lua"), "").unwrap(); // ignored: in the tree, not in the commit
    let out = pt(&cache, &["new", dir.to_str().unwrap()]);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("gen/x.lua")
            && err.contains("not in the pinned snapshot")
            && err.contains("check-ignore"),
        "{err}"
    );
}

#[test]
fn ignored_file_beside_the_adapter_warns() {
    let (dir, cache) = repo("cache_warn", BASIC, "local.cfg\n");
    fs::write(dir.join("local.cfg"), "x").unwrap();
    let (_, err) = new_run(&cache, &dir);
    assert!(
        err.contains("warning") && err.contains("local.cfg"),
        "{err}"
    );
    assert!(!err.contains("runs"), "the runs dir is not noise: {err}");
}

#[test]
fn sibling_games_and_root_keep_separate_snapshots_at_one_commit() {
    let (root, cache) = repo("cache_siblings", BASIC, "");
    for name in ["first", "second"] {
        let sub = root.join(name);
        fs::create_dir(&sub).unwrap();
        fs::copy(root.join("adapter.py"), sub.join("adapter.py")).unwrap();
        fs::write(sub.join("gruesight.toml"), BASIC).unwrap();
    }
    git(&root, &["add", "first", "second"]);
    git(&root, &["commit", "-qm", "sibling games"]);
    // Simulate an older release that cached only the first game's subtree under the bare SHA.
    let old = cache.join("game").join(head(&root)).join("first");
    fs::create_dir_all(&old).unwrap();
    fs::copy(root.join("adapter.py"), old.join("adapter.py")).unwrap();
    for game in [root.join("first"), root.join("second"), root.clone()] {
        let (output, _) = new_run(&cache, &game);
        let run = output.lines().next().unwrap().strip_prefix("run ").unwrap();
        ok(&cache, &["act", run, "hold right 2"]);
        ok(&cache, &["replay", run]);
    }
}

fn cache_children(cache: &Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(cache.join("game"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

#[test]
fn prepare_runs_once_per_snapshot_and_its_command_is_part_of_the_key() {
    let toml = |c: &str| {
        format!(
            "adapter = [\"python3\", \"adapter.py\"]\nhash_interval = 30\nprepare = [\"python3\", \"-c\", \"{c}\"]\n"
        )
    };
    let (dir, cache) = repo(
        "cache_prepare",
        &toml("open('generated.txt','w').write('x')"),
        "generated.txt\n",
    );
    new_run(&cache, &dir);
    let snap = cache_children(&cache);
    assert_eq!(snap.len(), 1);
    assert!(
        snap[0].starts_with(&head(&dir)) && snap[0].len() == 40 + 9,
        "{snap:?}"
    );
    let root = cache.join("game").join(&snap[0]);
    assert_eq!(fs::read_to_string(root.join("generated.txt")).unwrap(), "x");
    assert!(root.join(".gruesight-prepared").is_file());
    assert!(fs::metadata(&root).unwrap().permissions().readonly());

    // same prepare: reuse; different prepare (committed config change, same game files): new dir
    new_run(&cache, &dir);
    assert_eq!(cache_children(&cache).len(), 1);
    fs::write(
        dir.join("gruesight.toml"),
        toml("open('generated.txt','w').write('y')"),
    )
    .unwrap();
    git(&dir, &["commit", "-q", "-am", "prepare y"]);
    new_run(&cache, &dir);
    assert_eq!(cache_children(&cache).len(), 2);
}

#[test]
fn failing_prepare_leaves_no_snapshot_and_shows_output() {
    let toml = "adapter = [\"python3\", \"adapter.py\"]\nprepare = [\"python3\", \"-c\", \"import sys; print('boom-tail'); sys.exit(3)\"]\n";
    let (dir, cache) = repo("cache_prepare_fail", toml, "");
    let out = pt(&cache, &["new", dir.to_str().unwrap()]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("boom-tail"));
    assert!(cache_children(&cache).is_empty());
}

#[test]
fn prepare_marks_allow_dirty_snapshots_too() {
    let toml = "adapter = [\"python3\", \"adapter.py\"]\nprepare = [\"python3\", \"-c\", \"open('generated.txt','w').write('x')\"]\n";
    let (dir, cache) = repo("cache_prepare_dirty", toml, "generated.txt\n");
    fs::write(dir.join("data.txt"), "edited").unwrap();
    let (out, _) = ok(&cache, &["new", dir.to_str().unwrap(), "--allow-dirty"]);
    let run = out
        .lines()
        .next()
        .unwrap()
        .strip_prefix("run ")
        .unwrap()
        .to_string();
    let snap = Path::new(&run).join("snapshot");
    assert!(snap.join("generated.txt").is_file() && snap.join(".gruesight-prepared").is_file());
}

#[test]
fn unchanged_files_are_hardlinked_and_cache_list_and_prune_work() {
    let (dir, cache) = repo("cache_links", BASIC, "");
    new_run(&cache, &dir);
    let first = head(&dir);
    fs::write(dir.join("extra.txt"), "new file").unwrap();
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-q", "-m", "second"]);
    let second = head(&dir);
    new_run(&cache, &dir);

    let (a, b) = (
        cache.join("game").join(&first),
        cache.join("game").join(&second),
    );
    let (ma, mb) = (
        fs::metadata(a.join("data.txt")).unwrap(),
        fs::metadata(b.join("data.txt")).unwrap(),
    );
    assert_eq!(ma.ino(), mb.ino());
    assert!(mb.nlink() > 1);
    assert_ne!(
        fs::metadata(a.join(".gruesight-last-used")).unwrap().ino(),
        fs::metadata(b.join(".gruesight-last-used")).unwrap().ino()
    );
    assert!(b.join("extra.txt").is_file() && !a.join("extra.txt").exists());

    let (list, _) = ok(&cache, &["cache", "list"]);
    assert!(
        list.contains(&first[..10]) && list.contains(&second[..10]) && list.contains("2 snapshots"),
        "{list}"
    );

    // make the first snapshot the least recently used, then prune
    new_run(&cache, &dir);
    let (out, _) = ok(&cache, &["cache", "prune", "--keep", "1", "--dry-run"]);
    assert!(out.contains(&first) && !out.contains(&second), "{out}");
    assert!(a.exists());
    ok(&cache, &["cache", "prune", "--keep", "1"]);
    assert!(!a.exists() && b.exists());
    // the survivor's shared files are still readable
    assert_eq!(fs::read_to_string(b.join("data.txt")).unwrap(), "unchanged");
}
