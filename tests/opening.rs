//! Tick-0 events (from `reset`) and `hello.hints`, against tests/mock_adapter.py.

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
        "{args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn story0(name: &str) -> String {
    let g = game(name, &[]);
    let run = ok(&[
        "new",
        g.to_str().unwrap(),
        "--start",
        "story0",
        "--mode",
        "assisted",
    ])
    .lines()
    .next()
    .unwrap()
    .strip_prefix("run ")
    .unwrap()
    .to_string();
    for cmd in ["hold right 40", "hold jump right 20", "hold right 10"] {
        let words: Vec<&str> = std::iter::once("act")
            .chain([run.as_str()])
            .chain(cmd.split(' '))
            .collect();
        ok(&words);
    }
    run
}

fn trace(run: &str) -> Vec<serde_json::Value> {
    fs::read_to_string(Path::new(run).join("trace.jsonl"))
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[test]
fn reset_events_open_the_trace_and_replay_verifies_them() {
    let run = story0("opening_trace");
    let t = trace(&run);
    let kinds: Vec<(&str, u64)> = t[1..5]
        .iter()
        .map(|e| (e["kind"].as_str().unwrap(), e["tick"].as_u64().unwrap()))
        .collect();
    assert_eq!(
        kinds,
        [("area", 0), ("tune", 0), ("aim", 0), ("act", 0)],
        "tick-0 events come right after the header, before any act"
    );
    let market = t
        .iter()
        .filter(|e| e["data"]["place"] == "MARKET STREET")
        .count();
    assert_eq!(market, 1, "the opening scene is announced once, at tick 0");
    // (`hold right 40` runs into the wall at tick 20: a death ends the step at the end of its hash chunk, tick 30)
    assert!(ok(&["replay", &run]).starts_with("ok: replayed 60 ticks"));

    // a recorded opening event the replay does not produce is a mismatch at tick 0
    let path = Path::new(&run).join("trace.jsonl");
    let text = fs::read_to_string(&path).unwrap();
    let cut: String = text
        .lines()
        .filter(|l| !(l.contains("\"type\":\"event\"") && l.contains("\"kind\":\"tune\"")))
        .map(|l| format!("{l}\n"))
        .collect();
    fs::write(&path, cut).unwrap();
    let err = String::from_utf8(pt(&["replay", &run]).stderr).unwrap();
    assert!(err.contains("event mismatch at tick 0"), "{err}");
}

#[test]
fn projections_and_checks_handle_tick_zero_events() {
    let run = story0("opening_projections");
    let play = ok(&["project", &run, "screenplay"]);
    let body = play
        .split("## 1.")
        .nth(1)
        .unwrap_or_else(|| panic!("no first heading: {play}"));
    assert!(
        body.starts_with(" MARKET STREET — MORNING\n\n`0:00.0` · Present: Hero."),
        "{play}"
    );
    assert!(
        !play.contains("start: story0") && !play.contains("## 0."),
        "no synthetic start heading: {play}"
    );
    assert!(
        body.contains("_Objective: Reach the gate_") && body.contains("♪ _street starts._"),
        "{play}"
    );
    assert!(ok(&["project", &run, "timeline"]).contains("0:00.0      0 area=scene[story]"));
    assert!(ok(&["project", &run, "gameplay"]).contains("`0:00.0` scene: MARKET STREET"));
    assert!(ok(&["project", &run, "staging"]).contains("## 1. MARKET STREET"));
    let checks = pt(&["check", &run]);
    assert!(
        checks.status.success(),
        "{}",
        String::from_utf8_lossy(&checks.stdout)
    );
}

#[test]
fn invalid_opening_events_are_refused() {
    let g = game("opening_bad", &["--bad-kind-at", "0"]);
    let out = pt(&["new", g.to_str().unwrap(), "--start", "story0"]);
    assert!(!out.status.success());
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(
        err.contains("undeclared event kind \"bogus\" at tick 0"),
        "{err}"
    );
}

#[test]
fn hints_print_after_the_note_and_land_in_the_header() {
    let g = game("hints", &[]);
    let out = ok(&["new", g.to_str().unwrap()]);
    let mut lines = out.lines();
    lines.next(); // run <dir>
    assert!(
        lines
            .next()
            .unwrap()
            .starts_with("note: the game is frozen between commands"),
        "{out}"
    );
    assert_eq!(
        lines.next(),
        Some("hint: the hero moves 2 px per frame while right is held"),
        "{out}"
    );
    let run = out.lines().next().unwrap().strip_prefix("run ").unwrap();
    assert_eq!(
        trace(run)[0]["hints"][0],
        "the hero moves 2 px per frame while right is held"
    );
}
