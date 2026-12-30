//! `state_dump`: explaining a replay hash mismatch from two fresh replays' dumps.

mod common;
use common::{game_with_toml, new_run, ok, pt};
use std::fs;
use std::path::{Path, PathBuf};

fn game(name: &str, flags: &[&str]) -> PathBuf {
    game_with_toml(name, flags, "")
}

/// A run of 40 steps right (hashes at 0, 30, 40).
fn make_run(g: &Path) -> String {
    let run = new_run(g, &[]);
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
