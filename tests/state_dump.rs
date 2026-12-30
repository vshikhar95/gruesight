//! `state_dump`: explaining a replay hash mismatch from two fresh replays' dumps.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_playtrace");

fn game(name: &str, flags: &[&str]) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let mock = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/mock_adapter.py");
    let mut argv = vec![
        format!("{:?}", "python3"),
        format!("{:?}", mock.to_str().unwrap()),
    ];
    argv.extend(flags.iter().map(|f| format!("{f:?}")));
    fs::write(
        dir.join("playtrace.toml"),
        format!("adapter = [{}]\nhash_interval = 30\n", argv.join(", ")),
    )
    .unwrap();
    dir
}

fn pt(args: &[&str]) -> Output {
    Command::new(BIN).args(args).output().unwrap()
}

fn ok(args: &[&str]) -> String {
    let out = pt(args);
    assert!(
        out.status.success(),
        "{args:?} failed: {}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

/// A run of 40 steps right (hashes at 0, 30, 40).
fn make_run(g: &Path) -> String {
    let out = ok(&["new", g.to_str().unwrap()]);
    let run = out
        .lines()
        .next()
        .unwrap()
        .strip_prefix("run ")
        .unwrap()
        .to_string();
    ok(&["act", &run, "hold", "right", "40"]);
    run
}

#[test]
fn nondeterministic_adapter_shows_the_differing_field() {
    let g = game("dump_nondet", &["--nondet-at", "5"]);
    let run = make_run(&g);
    let out = pt(&["replay", &run]);
    assert!(!out.status.success());
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(
        err.contains("hash mismatch at tick 30 (last match: tick 0)"),
        "{err}"
    );
    assert!(
        err.contains("two fresh replays disagree at tick 30"),
        "{err}"
    );
    assert!(err.contains("first difference at dump line"), "{err}");
    assert!(
        err.contains("\"pid\""),
        "the differing field is named: {err}"
    );
}

#[test]
fn corrupted_recording_says_replays_agree() {
    let g = game("dump_corrupt", &[]);
    let run = make_run(&g);
    let hashes = Path::new(&run).join("hashes.jsonl");
    let text = fs::read_to_string(&hashes).unwrap();
    let mut lines: Vec<String> = text.lines().map(String::from).collect();
    lines[1] = r#"{"tick":30,"hash":"deadbeef"}"#.into();
    fs::write(&hashes, lines.join("\n") + "\n").unwrap();
    let err = String::from_utf8(pt(&["replay", &run]).stderr).unwrap();
    assert!(err.contains("hash mismatch at tick 30"), "{err}");
    assert!(
        err.contains("two fresh replays agree with each other at tick 30"),
        "{err}"
    );
    assert!(
        err.contains("different build, or a nondeterministic recording"),
        "{err}"
    );
    assert!(
        err.contains("lines changed since tick 0 (last match)"),
        "{err}"
    );
}

#[test]
fn diff_flag_checks_a_good_run() {
    let g = game("dump_diff_ok", &[]);
    let run = make_run(&g);
    let out = ok(&["replay", &run, "--diff"]);
    assert!(out.contains("ok: replayed 40 ticks"), "{out}");
    assert!(
        out.contains("two fresh replays agree with each other at tick 40"),
        "{out}"
    );
}
