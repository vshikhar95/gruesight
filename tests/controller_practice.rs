use serde_json::Value;
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn pt(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_playtrace"))
        .args(args)
        .output()
        .unwrap()
}

fn ok(args: &[&str]) -> String {
    let output = pt(args);
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn score(dir: &str, goal: &str, budget: &str) -> Value {
    serde_json::from_str(&ok(&[
        "score",
        dir,
        "--goal",
        goal,
        "--budget-ticks",
        budget,
    ]))
    .unwrap()
}

#[test]
fn init_preflights_conflicts_and_retries_without_overwriting_game_code() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path();
    fs::write(path.join("game.mjs"), "existing game").unwrap();
    let game = path.to_str().unwrap();
    assert!(!pt(&["init-js", game, "--example"]).status.success());
    assert!(!path.join("playtrace.toml").exists());
    for _ in 0..2 {
        ok(&["init-js", game]);
    }
    assert_eq!(
        fs::read_to_string(path.join("game.mjs")).unwrap(),
        "existing game"
    );
}

#[test]
fn score_counts_verified_child_play_and_inclusive_deadline_only() {
    if Command::new("node").arg("--version").output().is_err() {
        eprintln!("skipping JavaScript gameplay: node unavailable");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let game = tmp.path().to_str().unwrap();
    ok(&["init-js", game, "--example"]);
    assert!(ok(&["lint", game]).contains("0 failed"));
    let new = ok(&["new", game, "--strict", "--seed", "0"]);
    let parent = new.lines().next().unwrap().strip_prefix("run ").unwrap();
    // Pickup at tick 16, finish at tick 32. Cut the fork immediately after pickup.
    ok(&[
        "act",
        parent,
        "hold right 4; hold right jump 5; hold right 7",
    ]);
    assert_eq!(score(parent, "collected", "16")["goal_tick"], 16);
    let child_dir = tmp.path().join("runs").join("return-trip");
    let child = child_dir.to_str().unwrap();
    ok(&["fork", parent, "--at", "16", "--out", child]);
    assert_eq!(score(child, "collected", "16")["status"], "in_progress");
    ok(&["act", child, "hold left 9; hold left jump 5; hold left 2"]);
    ok(&["act", child, "quit"]);
    assert_eq!(score(child, "lit", "15")["status"], "budget_exhausted");
    let win = score(child, "success[challenge=light the beacon]", "16");
    assert_eq!(win["goal_tick"], 32);
    assert_eq!(win["ticks_to_goal"], 16);
    assert_eq!(win["fail_events"], 0);
    assert_eq!(
        score(child, "collected", "17")["status"],
        "closed_without_goal"
    );

    let trace = Path::new(child).join("trace.jsonl");
    let original = fs::read_to_string(&trace).unwrap();
    fs::write(
        &trace,
        original.replace(
            "\"kind\":\"lit\",\"span\"",
            "\"kind\":\"collected\",\"span\"",
        ),
    )
    .unwrap();
    assert!(!pt(&["score", child, "--goal", "lit"]).status.success());
}

#[test]
fn planner_can_choose_its_next_review_and_account_for_controller_instructions() {
    if Command::new("node").arg("--version").output().is_err() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let game = tmp.path().to_str().unwrap();
    ok(&["init-js", game, "--example"]);
    let script =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("experiments/controller-practice/crossing.py");
    fs::write(tmp.path().join("version.json"), r#"{"jump_lead":0}"#).unwrap();
    let plugins = tmp.path().join("pair.toml");
    fs::write(&plugins, format!(
        "[policies.test]\ncmd = [\"python3\", {script:?}, \"policy\", \"version.json\"]\nmodel = \"baseline\"\n[planners.test]\ncmd = [\"python3\", {script:?}, \"fine\"]\nmodel = \"planner-v1\"\n"
    )).unwrap();
    let new = ok(&["new", game, "--strict"]);
    let run = new.lines().next().unwrap().strip_prefix("run ").unwrap();
    ok(&[
        "autoplay",
        run,
        "--plugins",
        plugins.to_str().unwrap(),
        "--policy",
        "test",
        "--planner",
        "test",
        "--planner-every",
        "0",
        "--max-time",
        "0.5s",
    ]);
    let result = score(run, "lit", "4");
    assert_eq!(result["planner_calls"], 4);
    assert_eq!(result["controller_instructions"], 4);
    assert_eq!(result["invalid_or_failed_decisions"], 0);
    let config = fs::read_to_string(Path::new(run).join("autoplay/config.json")).unwrap();
    let config: Value = serde_json::from_str(&config).unwrap();
    assert_eq!(config["segments"][0]["planner"]["model"], "planner-v1");

    let autoplay = |run: &str| {
        ok(&[
            "autoplay",
            run,
            "--game",
            game,
            "--plugins",
            plugins.to_str().unwrap(),
            "--policy",
            "test",
            "--planner",
            "test",
            "--planner-every",
            "0",
            "--max-time",
            "2s",
        ])
    };

    // A fork outside the runs dir (it needs --game from then on) stays in the parent's workspace and keeps the parent link.
    let elsewhere = tempfile::tempdir().unwrap();
    let away = elsewhere.path().join("away");
    let child = away.to_str().unwrap();
    ok(&["fork", run, "--at", "2", "--out", child]);
    ok(&["act", child, "--game", game, "wait 1"]);
    autoplay(child);
    let header: Value = serde_json::from_str(&trace_lines(child)[0]).unwrap();
    assert_eq!(header["parent"]["tick"], 2);
    assert_eq!(
        header["parent"]["run"],
        Path::new(run).file_name().unwrap().to_str().unwrap()
    );
    let id = fs::read_to_string(away.join("run.id")).unwrap();
    let counts = Command::new(env!("CARGO_BIN_EXE_playtrace"))
        .args(["run-counts", id.trim()])
        .env("PLAYTRACE_WORKSPACE", tmp.path().join("runs"))
        .output()
        .unwrap();
    // refused only because the run is still open: the parent's workspace knows the id
    assert_eq!(counts.status.code(), Some(3), "{counts:?}");

    // A step budget closes the run mid-autoplay: score still counts every stored goal row.
    fs::write(tmp.path().join("budget.toml"), "[store]\nstep_budget = 3\n").unwrap();
    let budget = tmp.path().join("budget.toml");
    let new = ok(&[
        "new",
        game,
        "--strict",
        "--config",
        budget.to_str().unwrap(),
    ]);
    let capped = new.lines().next().unwrap().strip_prefix("run ").unwrap();
    autoplay(capped);
    let rows = trace_lines(capped);
    assert!(rows.last().unwrap().contains("step_budget"), "{rows:?}");
    let goals = rows
        .iter()
        .filter(|l| serde_json::from_str::<Value>(l).unwrap()["kind"] == "goal")
        .count();
    assert!(goals > 0);
    assert_eq!(score(capped, "lit", "16")["planner_calls"], goals);
}

fn trace_lines(run: &str) -> Vec<String> {
    let trace = fs::read_to_string(Path::new(run).join("trace.jsonl")).unwrap();
    trace.lines().map(String::from).collect()
}

#[test]
fn score_refuses_a_run_closed_by_adapter_failure() {
    let tmp = tempfile::tempdir().unwrap();
    let mock = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/mock_adapter.py");
    fs::write(
        tmp.path().join("playtrace.toml"),
        format!("adapter = [\"python3\", {mock:?}, \"--crash-at\", \"5\"]\nhash_interval = 30\n"),
    )
    .unwrap();
    let new = ok(&["new", tmp.path().to_str().unwrap()]);
    let run = new.lines().next().unwrap().strip_prefix("run ").unwrap();
    ok(&["act", run, "hold right 3"]);
    assert!(!pt(&["act", run, "hold right 10"]).status.success());
    let refused = pt(&["score", run, "--goal", "cleared"]);
    let error = String::from_utf8_lossy(&refused.stderr);
    assert!(!refused.status.success());
    assert!(
        error.contains("adapter failed during this run; exclude it from game scores"),
        "{error}"
    );
}
