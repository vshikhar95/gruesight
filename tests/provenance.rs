//! Provenance: sources on perception lines, entities, ui and events; --strict; the checks;
//! projection marks; judge instructions. Against tests/mock_adapter.py.

use serde_json::Value;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_playtrace");
const STORY: &str = "hold right 25\nhold jump right 1\nhold right 40\nwait 60\nquit\n";

/// A game dir running the mock adapter with `flags`, the mock renderer and a mock judge.
fn game(name: &str, flags: &[&str]) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let q = |f: &str| format!("{:?}", tests.join(f).to_str().unwrap());
    let list: String = flags.iter().map(|f| format!(", {f:?}")).collect();
    let toml = format!(
        "adapter = [\"python3\", {}{list}]\nhash_interval = 30\n\n[settings]\nspeed = 2\n\n[renderer]\nframes = [\"python3\", {r}, \"--frames\"]\n\n[judges.mock]\ncmd = [\"python3\", {}]\n",
        q("mock_adapter.py"),
        q("mock_judge.py"),
        r = q("mock_renderer.py"),
    );
    fs::write(dir.join("playtrace.toml"), toml).unwrap();
    dir
}

fn pt(args: &[&str], stdin: &str) -> Output {
    let mut child = Command::new(BIN)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn ok(args: &[&str]) -> String {
    let out = pt(args, "");
    assert!(
        out.status.success(),
        "{args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

/// Record the story script (assisted) and return the run dir.
fn story(name: &str, flags: &[&str]) -> String {
    let g = game(name, flags);
    let out = pt(
        &[
            "session",
            g.to_str().unwrap(),
            "--start",
            "story",
            "--mode",
            "assisted",
        ],
        STORY,
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    run_of(&String::from_utf8(out.stdout).unwrap())
}

fn run_of(stdout: &str) -> String {
    stdout
        .lines()
        .next()
        .unwrap()
        .strip_prefix("run ")
        .unwrap()
        .to_string()
}

fn checks(run: &str) -> Value {
    serde_json::from_str(&fs::read_to_string(Path::new(run).join("checks.json")).unwrap()).unwrap()
}

fn check_status(c: &Value, name: &str) -> String {
    c["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["name"] == name)
        .unwrap_or_else(|| panic!("no check {name}"))["status"]
        .as_str()
        .unwrap()
        .into()
}

const HINT: &str = "Hint: the gate is to the east.";

#[test]
fn default_story_passes_and_reports_the_share() {
    let run = story("prov_default", &[]);
    let out = pt(&["check", &run], "");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{stdout}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(stdout.contains("provenance: lines game "), "{stdout}");
    let c = checks(&run);
    assert_eq!(check_status(&c, "provenance"), "pass");
    assert_eq!(check_status(&c, "provenance_share"), "pass");
    let p = &c["provenance"];
    assert!(
        p["lines"]["game"].as_u64().unwrap() > 0 && p["lines"]["derived"].as_u64().unwrap() > 0,
        "{p}"
    );
    assert_eq!(p["lines"]["authored"], 0);
    assert_eq!(p["lines"]["unspecified"], 0);
    assert_eq!(p["authored_share"], 0.0);
}

#[test]
fn restated_position_fails_and_undrawn_game_line_is_reported() {
    let run = story("prov_restated", &["--restated"]);
    let out = pt(&["check", &run], "");
    assert_eq!(
        out.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    let c = checks(&run);
    assert_eq!(check_status(&c, "provenance"), "fail");
    let f = c["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["name"] == "provenance")
        .unwrap()["findings"][0]["reason"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        f.contains("Guard's game-sourced position") && f.contains("restated"),
        "{f}"
    );
    assert_eq!(check_status(&c, "provenance_share"), "report");
    let share = c["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["name"] == "provenance_share")
        .unwrap()["findings"][0]["reason"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        share.contains("not found in anything drawn") && share.contains("Gold: 12"),
        "{share}"
    );
    // fail findings become check_failed events
    assert!(
        fs::read_to_string(Path::new(&run).join("trace.jsonl"))
            .unwrap()
            .contains("\"check\":\"provenance\"")
    );
}

#[test]
fn authored_share_is_counted() {
    let run = story("prov_share", &["--authored-hint"]);
    ok(&["check", &run]);
    let c = checks(&run);
    assert!(c["provenance"]["lines"]["authored"].as_u64().unwrap() > 0);
    assert!(c["provenance"]["authored_share"].as_f64().unwrap() > 0.0);
    assert_eq!(check_status(&c, "provenance"), "pass");
}

#[test]
fn strict_hides_authored_lines_fields_and_hints() {
    let g = game("prov_strict", &["--authored-hint"]);
    let gs = g.to_str().unwrap();

    // non-strict: the hint line and hello hint show
    let plain = ok(&["new", gs, "--start", "story"]);
    assert!(plain.contains(HINT), "{plain}");
    assert!(plain.contains("hint: the hero moves"), "{plain}");
    let plain_run = run_of(&plain);
    assert!(ok(&["act", &plain_run, "look"]).contains(HINT));
    // act --strict forces strict output for that call on a non-strict run
    assert!(!ok(&["act", &plain_run, "--strict", "look"]).contains(HINT));
    assert!(
        ok(&["act", &plain_run, "look"]).contains(HINT),
        "--strict is per call"
    );

    // new --strict: header strict, no hint: lines, no authored line, and every later act is strict
    let s = ok(&["new", gs, "--start", "story", "--strict"]);
    assert!(!s.contains(HINT) && !s.contains("hint:"), "{s}");
    assert!(s.contains("You stand at x=0."), "{s}");
    let run = run_of(&s);
    let header: Value = serde_json::from_str(
        fs::read_to_string(Path::new(&run).join("trace.jsonl"))
            .unwrap()
            .lines()
            .next()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(header["strict"], true);
    let plain_header: Value = serde_json::from_str(
        fs::read_to_string(Path::new(&plain_run).join("trace.jsonl"))
            .unwrap()
            .lines()
            .next()
            .unwrap(),
    )
    .unwrap();
    assert!(plain_header.get("strict").is_none(), "false is not written");
    let stepped = ok(&["act", &run, "hold", "right", "25"]);
    assert!(!stepped.contains(HINT), "{stepped}");
    assert!(
        stepped.contains("The guard is "),
        "derived lines stay: {stepped}"
    );

    // look json: authored lines and the authored guard name are dropped; screen (game) stays
    let strict_json: Value =
        serde_json::from_str(ok(&["act", &run, "look", "json"]).trim()).unwrap();
    assert!(
        strict_json["lines"]
            .as_array()
            .unwrap()
            .iter()
            .all(|l| l["source"] != "authored")
    );
    assert!(!strict_json["text"].as_str().unwrap().contains(HINT));
    let guard = strict_json["entities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["id"] == "guard")
        .unwrap();
    assert!(
        guard["name"].is_null() && !guard["screen"].is_null(),
        "{guard}"
    );
    ok(&["act", &plain_run, "hold", "right", "25"]);
    let full: Value =
        serde_json::from_str(ok(&["act", &plain_run, "look", "json"]).trim()).unwrap();
    let names: Vec<&str> = full["entities"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| e["name"].as_str())
        .collect();
    assert_eq!(
        names,
        ["Hero", "Guard"],
        "non-strict json keeps the authored name: {full}"
    );
}

#[test]
fn strict_drops_authored_event_data_and_old_adapters_get_a_note() {
    let g = game("prov_strict_events", &["--authored-hint"]);
    let gs = g.to_str().unwrap();
    // story0 opens with an area event at tick 0 whose place is authored; it is in the trace with sources
    let run = run_of(&ok(&["new", gs, "--start", "story0", "--strict"]));
    let trace = fs::read_to_string(Path::new(&run).join("trace.jsonl")).unwrap();
    assert!(
        trace.contains("\"sources\":{\"place\":\"authored\"}"),
        "{trace}"
    );
    let out = pt(
        &[
            "session", gs, "--start", "story", "--mode", "assisted", "--strict",
        ],
        STORY,
    );
    let out = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.contains(" area [story] {}")
            && !out.contains("THE GATE")
            && !out.contains("MARKET STREET"),
        "authored place hidden: {out}"
    );

    let old = game("prov_old", &["--no-lines"]);
    let o = ok(&["new", old.to_str().unwrap(), "--strict"]);
    assert!(
        o.contains("note: this adapter declares no provenance; --strict cannot filter its text"),
        "{o}"
    );
    assert!(o.contains("You stand at x=0."), "text still shown: {o}");
    let plain = ok(&["new", old.to_str().unwrap()]);
    assert!(!plain.contains("declares no provenance"), "{plain}");
}

#[test]
fn projections_mark_authored_content() {
    let run = story("prov_marks", &["--authored-hint"]);
    let play = ok(&["project", &run, "screenplay"]);
    assert!(play.contains("MARKET STREET — MORNING †"), "{play}");
    assert!(
        play.contains("† authored by the adapter, not read from the game"),
        "{play}"
    );
    let st = ok(&["project", &run, "staging"]);
    assert!(st.contains("| Guard† |"), "{st}");
    assert!(st.contains("† authored by the adapter"), "{st}");

    let clean = story("prov_clean", &[]);
    let play = ok(&["project", &clean, "screenplay"]);
    assert!(!play.contains('†'), "{play}");
    assert!(!ok(&["project", &clean, "staging"]).contains('†'));
}

#[test]
fn bundle_perception_carries_labels_and_judge_is_told() {
    let run = story("prov_judge", &["--authored-hint"]);
    let dir = ok(&["bundle", &run, "0-60"]);
    let p = fs::read_to_string(Path::new(dir.trim()).join("perception.jsonl")).unwrap();
    assert!(p.contains("\"source\":\"authored\""), "{p}");
    ok(&[
        "judge",
        &run,
        "--aspect",
        "story-dialogue",
        "--judge",
        "mock",
    ]);
    let ins =
        fs::read_to_string(Path::new(&run).join("reviews/story-dialogue/input/instructions.md"))
            .unwrap();
    assert!(
        ins.contains("## Provenance")
            && ins.contains("never cite them as game defects or strengths"),
        "{ins}"
    );
}

#[test]
fn daemon_passes_strict_through() {
    let g = game("prov_daemon", &["--authored-hint"]);
    let run = run_of(&ok(&["new", g.to_str().unwrap()]));
    ok(&["daemon", "start", &run]);
    let strict = pt(&["act", &run, "--strict", "look"], "");
    let plain = pt(&["act", &run, "look"], "");
    let _ = pt(&["daemon", "stop", &run], "");
    let (strict, plain) = (
        String::from_utf8_lossy(&strict.stdout),
        String::from_utf8_lossy(&plain.stdout),
    );
    assert!(
        !strict.contains(HINT) && strict.contains("You stand at"),
        "{strict}"
    );
    assert!(plain.contains(HINT), "{plain}");
}
