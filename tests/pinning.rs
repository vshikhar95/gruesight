//! Runs are pinned to the game commit they were created on.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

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

/// A committed git repo holding the mock adapter; returns (game dir, cache dir).
fn repo(name: &str) -> (PathBuf, PathBuf) {
    let base = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    if base.exists() {
        // snapshots are read-only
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
    fs::write(
        dir.join("gruesight.toml"),
        "adapter = [\"python3\", \"adapter.py\"]\nhash_interval = 30\n",
    )
    .unwrap();
    fs::write(dir.join(".gitignore"), "runs/\n").unwrap();
    git(&dir, &["init", "-q"]);
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-q", "-m", "init"]);
    (dir, base.join("cache"))
}

fn pt(cache: &Path, args: &[&str]) -> Output {
    let mut child = Command::new(BIN)
        .args(args)
        .env("GRUESIGHT_CACHE", cache)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"").unwrap();
    child.wait_with_output().unwrap()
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

fn fails(cache: &Path, args: &[&str]) -> (String, String) {
    let out = pt(cache, args);
    assert_eq!(out.status.code(), Some(1), "{args:?}");
    (
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

fn new_run(cache: &Path, dir: &Path, extra: &[&str]) -> String {
    let mut args = vec!["new", dir.to_str().unwrap()];
    args.extend(extra);
    let (out, _) = ok(cache, &args);
    out.lines()
        .next()
        .unwrap()
        .strip_prefix("run ")
        .unwrap()
        .to_string()
}

fn header(run: &str) -> serde_json::Value {
    let t = fs::read_to_string(Path::new(run).join("trace.jsonl")).unwrap();
    serde_json::from_str(t.lines().next().unwrap()).unwrap()
}

fn edit_adapter(dir: &Path, from: &str, to: &str) {
    let p = dir.join("adapter.py");
    let s = fs::read_to_string(&p).unwrap();
    assert!(s.contains(from));
    fs::write(p, s.replace(from, to)).unwrap();
}

#[test]
fn clean_commit_is_pinned_in_a_read_only_cache_and_survives_later_commits() {
    let (dir, cache) = repo("pin_clean");
    let run = new_run(&cache, &dir, &["--seed", "3"]);
    let commit = head(&dir);
    let h = header(&run);
    assert_eq!(h["build"]["commit"], commit.as_str());
    assert_eq!(h["build"]["prefix"], "");
    assert!(h["build"].get("snapshot").is_none());
    let snap = cache.join("game").join(&commit);
    let adapter = snap.join("adapter.py");
    assert!(adapter.is_file());
    assert!(fs::metadata(&adapter).unwrap().permissions().readonly());
    assert!(fs::metadata(&snap).unwrap().permissions().readonly());

    ok(&cache, &["act", &run, "hold", "right", "40"]);

    // a later commit changes behaviour; the run keeps replaying on its own commit
    edit_adapter(&dir, "\"span\": \"level\"", "\"span\": \"lvl\"");
    git(&dir, &["commit", "-q", "-am", "rename span"]);
    ok(&cache, &["act", &run, "hold", "right", "40"]);
    let (out, err) = ok(&cache, &["replay", &run]);
    assert!(out.starts_with("ok: replayed"), "{out}");
    assert!(!err.contains("warning"), "{err}");

    let (out, _) = fails(&cache, &["replay", &run, "--against-head"]);
    assert!(out.starts_with("REGRESSION: the run recorded at "), "{out}");
    assert!(out.contains(&commit), "{out}");
}

#[test]
fn against_head_passes_when_nothing_changed() {
    let (dir, cache) = repo("pin_head_ok");
    let run = new_run(&cache, &dir, &[]);
    ok(&cache, &["act", &run, "hold", "right", "40"]);
    let (out, _) = ok(&cache, &["replay", &run, "--against-head"]);
    assert!(out.starts_with("ok (against HEAD "), "{out}");
}

#[test]
fn dirty_tree_is_refused_unless_allowed_then_snapshotted_in_the_run() {
    let (dir, cache) = repo("pin_dirty");
    edit_adapter(&dir, "\"span\": \"level\"", "\"span\": \"lvl\"");
    let out = pt(&cache, &["new", dir.to_str().unwrap()]);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("adapter.py") && err.contains("--allow-dirty"),
        "{err}"
    );
    assert!(
        !dir.join("runs").exists() || fs::read_dir(dir.join("runs")).unwrap().next().is_none(),
        "no half-made run left behind"
    );

    let run = new_run(&cache, &dir, &["--allow-dirty"]);
    let h = header(&run);
    assert_eq!(h["build"]["snapshot"], "snapshot");
    assert_eq!(h["build"]["commit"], head(&dir).as_str());
    let snap = fs::read_to_string(Path::new(&run).join("snapshot/adapter.py")).unwrap();
    assert!(snap.contains("\"span\": \"lvl\""));
    ok(&cache, &["act", &run, "hold", "right", "40"]);

    // revert the live edit: the run still replays on its own copy
    git(&dir, &["checkout", "adapter.py"]);
    let (out, err) = ok(&cache, &["replay", &run]);
    assert!(out.starts_with("ok: replayed"), "{out}");
    assert!(!err.contains("warning"), "{err}");
}

#[test]
fn untracked_file_counts_as_dirty() {
    let (dir, cache) = repo("pin_untracked");
    fs::write(dir.join("new_asset.txt"), "x").unwrap();
    let out = pt(&cache, &["new", dir.to_str().unwrap()]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("new_asset.txt"));
    let run = new_run(&cache, &dir, &["--allow-dirty"]);
    assert!(Path::new(&run).join("snapshot/new_asset.txt").is_file());
}

#[test]
fn pinned_run_keeps_its_recorded_adapter_prepare_and_renderer_argv() {
    let (dir, cache) = repo("pin_argv");
    fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/mock_renderer.py"),
        dir.join("render.py"),
    )
    .unwrap();
    let toml = "adapter = [\"python3\", \"adapter.py\"]\nhash_interval = 30\nprepare = [\"true\"]\n\n[renderer]\nframes = [\"python3\", \"render.py\", \"--frames\"]\n";
    fs::write(dir.join("gruesight.toml"), toml).unwrap();
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-q", "-m", "renderer"]);
    let run = new_run(&cache, &dir, &[]);
    ok(&cache, &["act", &run, "hold", "right", "40"]);
    let b = &header(&run)["build"];
    assert_eq!(b["adapter"], serde_json::json!(["python3", "adapter.py"]));
    assert_eq!(b["prepare"], serde_json::json!(["true"]));
    assert_eq!(
        b["renderer"]["frames"],
        serde_json::json!(["python3", "render.py", "--frames"])
    );

    // break all three in the live config (uncommitted): the old run must not notice
    let broken = "adapter = [\"false\"]\nhash_interval = 30\nprepare = [\"false\"]\n\n[renderer]\nframes = [\"python3\", \"render.py\", \"--broken\"]\n";
    fs::write(dir.join("gruesight.toml"), broken).unwrap();
    let (out, _) = ok(&cache, &["replay", &run]);
    assert!(out.starts_with("ok: replayed"), "{out}");
    ok(&cache, &["act", &run, "hold", "right", "20"]);
    // the renderer ran with the recorded `--frames`, not the live `--broken` (which writes nothing)
    ok(&cache, &["bundle", &run, "0-30", "--frames-every", "10"]);
    assert!(Path::new(&run).join("private/frames/10.png").is_file());
}

#[test]
fn header_carries_protocol_one_and_core_stamp_and_old_headers_still_replay() {
    let (dir, cache) = repo("pin_stamp");
    let run = new_run(&cache, &dir, &[]);
    ok(&cache, &["act", &run, "hold", "right", "40"]);
    let h = header(&run);
    assert_eq!(h["protocol"], "gruesight/1");
    assert_eq!(h["core"]["version"], env!("CARGO_PKG_VERSION"));
    let sha = h["core"]["sha"]
        .as_str()
        .expect("tests run from a git checkout of the core");
    assert!(
        sha.len() >= 40 && sha[..40].bytes().all(|b| b.is_ascii_hexdigit()),
        "{sha}"
    );

    // a run recorded before the freeze: protocol/0 and no core stamp
    let trace = Path::new(&run).join("trace.jsonl");
    let text = fs::read_to_string(&trace).unwrap();
    let (first, rest) = text.split_once('\n').unwrap();
    let mut old: serde_json::Value = serde_json::from_str(first).unwrap();
    old["protocol"] = "playtrace/0".into();
    old.as_object_mut().unwrap().remove("core");
    fs::write(&trace, format!("{old}\n{rest}")).unwrap();
    let (out, _) = ok(&cache, &["replay", &run]);
    assert!(out.starts_with("ok: replayed"), "{out}");
    ok(&cache, &["act", &run, "hold", "right", "10"]);
}

#[test]
fn old_pinned_run_without_recorded_argv_uses_its_commits_playtrace_toml_after_rename() {
    let (dir, cache) = repo("pin_legacy_rename");
    // Move the initial commit onto legacy playtrace.toml + playtrace_adapter.py
    let mock = fs::read_to_string(dir.join("adapter.py")).unwrap();
    fs::write(dir.join("playtrace_adapter.py"), &mock).unwrap();
    fs::remove_file(dir.join("adapter.py")).unwrap();
    fs::remove_file(dir.join("gruesight.toml")).unwrap();
    fs::write(
        dir.join("playtrace.toml"),
        "adapter = [\"python3\", \"playtrace_adapter.py\"]\nhash_interval = 30\n",
    )
    .unwrap();
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-q", "-m", "legacy playtrace layout"]);

    let run = new_run(&cache, &dir, &[]);
    ok(&cache, &["act", &run, "hold", "right", "30"]);
    // Simulate a pre-argv-pinning header (no `build.adapter`)
    let trace = Path::new(&run).join("trace.jsonl");
    let text = fs::read_to_string(&trace).unwrap();
    let (first, rest) = text.split_once('\n').unwrap();
    let mut old: serde_json::Value = serde_json::from_str(first).unwrap();
    old["build"].as_object_mut().unwrap().remove("adapter");
    fs::write(&trace, format!("{old}\n{rest}")).unwrap();

    // Rename checkout to gruesight.toml + gruesight_adapter.py
    fs::rename(
        dir.join("playtrace_adapter.py"),
        dir.join("gruesight_adapter.py"),
    )
    .unwrap();
    fs::remove_file(dir.join("playtrace.toml")).unwrap();
    fs::write(
        dir.join("gruesight.toml"),
        "adapter = [\"python3\", \"gruesight_adapter.py\"]\nhash_interval = 30\n",
    )
    .unwrap();
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-q", "-m", "rename to gruesight layout"]);

    // Replay must recover playtrace_adapter.py from the pinned commit's playtrace.toml
    let (out, _) = ok(&cache, &["replay", &run]);
    assert!(out.starts_with("ok: replayed"), "{out}");
}
