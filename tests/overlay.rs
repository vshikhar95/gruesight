//! `adapter fetch` against a local stand-in for an upstream repo: no network, no real game.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn run(cmd: &mut Command) -> (bool, String) {
    let o = cmd.output().unwrap();
    (
        o.status.success(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        ),
    )
}

fn git(dir: &Path, args: &[&str]) -> String {
    let (ok, text) = run(Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@localhost",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args));
    assert!(ok, "git {args:?}: {text}");
    text.trim().to_string()
}

/// An upstream repo, and an `adapters/mock` overlay whose adapter is the mock game, with a one-file SDK.
fn setup(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&dir);
    for d in ["upstream", "adapters/mock/addon", "sdk/demo"] {
        fs::create_dir_all(dir.join(d)).unwrap();
    }
    let up = dir.join("upstream");
    git(&up, &["init", "-q"]);
    fs::write(up.join("game.txt"), "the game\n").unwrap();
    git(&up, &["add", "game.txt"]);
    git(&up, &["commit", "-q", "-m", "game"]);
    let commit = git(&up, &["rev-parse", "HEAD"]);
    let mock = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/mock_adapter.py");
    fs::write(
        dir.join("adapters/mock/playtrace.toml"),
        format!("adapter = [\"python3\", {:?}]\n", mock.to_str().unwrap()),
    )
    .unwrap();
    fs::write(dir.join("adapters/mock/addon/ours.txt"), "ours\n").unwrap();
    fs::write(
        dir.join("adapters/mock/move-checks.json"),
        "{\"checks\": []}\n",
    )
    .unwrap();
    fs::write(dir.join("sdk/demo/helper.txt"), "sdk\n").unwrap();
    fs::write(dir.join("adapters/mock/adapter.toml"), format!("upstream = {:?}\ncommit = \"{commit}\"\ntree = \"unpinned\"\n[sdk]\ndemo = \"addon/sdk\"\n", up.to_str().unwrap())).unwrap();
    dir
}

fn fetch(dir: &Path, out: &str, flags: &[&str]) -> (bool, String) {
    run(Command::new(env!("CARGO_BIN_EXE_playtrace"))
        .current_dir(dir)
        .args(["adapter", "fetch", "mock", "--out", out])
        .args(flags))
}

#[test]
fn fetch_pins_the_combined_tree() {
    let dir = setup("overlay-pin");
    // an unpinned or stale manifest is refused and leaves nothing behind
    let (ok, text) = fetch(&dir, "a", &[]);
    assert!(!ok && text.contains("build pin mismatch"), "{text}");
    assert!(!dir.join("a").exists());
    assert_eq!(
        fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(".fetch-"))
            .count(),
        0
    );

    let (ok, text) = fetch(&dir, "a", &["--repin"]);
    assert!(ok, "{text}");
    let manifest = fs::read_to_string(dir.join("adapters/mock/adapter.toml")).unwrap();
    let tree = git(&dir.join("a"), &["rev-parse", "HEAD^{tree}"]);
    assert!(
        manifest.contains(&format!("tree = \"{tree}\"")),
        "{manifest}"
    );
    assert_eq!(
        git(&dir.join("a"), &["ls-tree", "-r", "--name-only", "HEAD"]),
        "addon/ours.txt\naddon/sdk/helper.txt\ngame.txt\nplaytrace.toml"
    );
    // move checks are copied beside the game but are not part of the build, and runs do not dirty it
    assert!(dir.join("a/move-checks.json").is_file());
    fs::create_dir_all(dir.join("a/runs/x")).unwrap();
    fs::write(dir.join("a/runs/x/f"), "").unwrap();
    assert_eq!(git(&dir.join("a"), &["status", "--porcelain"]), "");

    // same inputs, same commit: a run recorded on one machine names a build another can make
    let (ok, text) = fetch(&dir, "b", &[]);
    assert!(ok, "{text}");
    assert_eq!(
        git(&dir.join("a"), &["rev-parse", "HEAD"]),
        git(&dir.join("b"), &["rev-parse", "HEAD"])
    );
    let (ok, text) = fetch(&dir, "a", &[]);
    assert!(ok && text.contains("already fetched"), "{text}");

    // a changed add-on file changes the pin, and an existing folder is never overwritten
    fs::write(dir.join("adapters/mock/addon/ours.txt"), "changed\n").unwrap();
    let (ok, text) = fetch(&dir, "c", &[]);
    assert!(!ok && text.contains("build pin mismatch"), "{text}");
    let (ok, text) = fetch(&dir, "a", &["--repin"]);
    assert!(!ok && text.contains("exists"), "{text}");
    assert_eq!(fs::read_to_string(dir.join("a/runs/x/f")).unwrap(), "");
}

fn check(dir: &Path) -> (bool, String) {
    run(Command::new(env!("CARGO_BIN_EXE_playtrace"))
        .current_dir(dir)
        .args(["adapter", "check"]))
}

#[test]
fn check_finds_a_stale_pin_without_a_fetch() {
    let dir = setup("overlay-check");
    let (ok, text) = fetch(&dir, "a", &["--repin"]);
    assert!(ok, "{text}");
    let (ok, text) = check(&dir);
    assert!(ok && text.contains("ok: mock "), "{text}");
    // an SDK edit and an adapter edit each make it stale; a move check does not
    fs::write(dir.join("adapters/mock/move-checks.json"), "{}\n").unwrap();
    assert!(check(&dir).0);
    fs::write(dir.join("sdk/demo/helper.txt"), "sdk 2\n").unwrap();
    let (ok, text) = check(&dir);
    assert!(!ok && text.contains("STALE: mock"), "{text}");
    fs::write(dir.join("sdk/demo/helper.txt"), "sdk\n").unwrap();
    fs::write(dir.join("adapters/mock/addon/ours.txt"), "changed\n").unwrap();
    assert!(!check(&dir).0);
    fs::write(dir.join("adapters/mock/addon/ours.txt"), "ours\n").unwrap();
    assert!(check(&dir).0);
    // the add-only rule holds although nothing is checked out, also for a folder of ours where upstream has a file
    fs::write(dir.join("adapters/mock/game.txt"), "our own version\n").unwrap();
    let (ok, text) = check(&dir);
    assert!(!ok && text.contains("adapters only add files"), "{text}");
    fs::remove_file(dir.join("adapters/mock/game.txt")).unwrap();
    fs::create_dir(dir.join("adapters/mock/game.txt")).unwrap();
    fs::write(dir.join("adapters/mock/game.txt/x"), "").unwrap();
    let (ok, text) = check(&dir);
    assert!(!ok && text.contains("adapters only add files"), "{text}");
}

#[test]
fn fetch_only_adds_files() {
    let dir = setup("overlay-additive");
    fs::write(dir.join("adapters/mock/game.txt"), "our own version\n").unwrap();
    let (ok, text) = fetch(&dir, "a", &["--repin"]);
    assert!(!ok && text.contains("adapters only add files"), "{text}");
    assert!(!dir.join("a").exists());
}
