//! What ends a run inside the game: `[store] goal`, `lose` and `tick_budget`, on the exact tick, the same way for every way of playing.

use serde_json::Value;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_gruesight");

fn game(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let mock = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/mock_adapter.py");
    let policy = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/mock_policy.py");
    fs::write(dir.join("gruesight.toml"), format!("adapter = [\"python3\", {mock:?}]\nhash_interval = 30\n\n[settings]\nspeed = 2\n\n[policies.mock]\ncmd = [\"python3\", {policy:?}]\n")).unwrap();
    dir
}

fn pt(args: &[&str], stdin: &str) -> Output {
    let mut c = Command::new(BIN)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    c.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
    c.wait_with_output().unwrap()
}

fn ok(args: &[&str]) -> String {
    let o = pt(args, "");
    assert!(
        o.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8(o.stdout).unwrap()
}

fn config(g: &Path, store: &str) -> String {
    let f = g.join("run.toml");
    fs::write(&f, format!("[store]\n{store}\n")).unwrap();
    f.to_str().unwrap().to_owned()
}

fn run_of(out: &str) -> String {
    out.lines()
        .find_map(|l| l.strip_prefix("run "))
        .unwrap()
        .to_owned()
}

/// Seed 0 has coins at x = 20, 40 and 60; the hero moves 2 a tick, so right for 10, 20 and 30 ticks.
fn new(g: &Path, store: &str) -> String {
    run_of(&ok(&[
        "new",
        g.to_str().unwrap(),
        "--seed",
        "0",
        "--config",
        &config(g, store),
    ]))
}

/// The reason and the tick of the run's `run_end`; `None` while it is open.
fn end(run: &str) -> Option<(String, u64)> {
    let trace = fs::read_to_string(Path::new(run).join("trace.jsonl")).unwrap();
    let last: Value = serde_json::from_str(trace.lines().last().unwrap()).unwrap();
    (last["kind"] == "run_end").then(|| {
        (
            last["data"]["reason"].as_str().unwrap().to_owned(),
            last["tick"].as_u64().unwrap(),
        )
    })
}

fn ended(why: &str, tick: u64) -> Option<(String, u64)> {
    Some((why.to_owned(), tick))
}

#[test]
fn the_goal_ends_the_run_on_its_tick_in_the_middle_of_a_step() {
    let g = game("end-goal");
    let run = new(
        &g,
        "goal = \"coin[at=40]\"\ngoal_text = \"Pick up the second coin\"\ntick_budget = 500",
    );
    assert!(
        ok(&["act", &run, "help"])
            .contains("Goal: Pick up the second coin. The game itself decides")
    );
    let out = ok(&["act", &run, "hold right 5; hold right 100; wait 4"]);
    assert!(
        out.contains("tick 20\n")
            && out.ends_with("Goal reached.\nclosed\n")
            && !out.contains("wait 4"),
        "{out}"
    );
    assert_eq!(end(&run), ended("goal_reached", 20));
    ok(&["replay", &run]);
    assert!(
        !pt(&["act", &run, "wait 1"], "").status.success(),
        "the run is closed"
    );
    // scored by its own goal, with nothing to name
    let s: Value = serde_json::from_str(&ok(&["score", &run])).unwrap();
    assert_eq!(
        (&s["status"], &s["goal_tick"], &s["budget_ticks"]),
        (&"reached".into(), &20.into(), &500.into())
    );
}

#[test]
fn the_tick_budget_ends_the_run_on_its_last_tick_and_a_goal_there_still_counts() {
    let g = game("end-ticks");
    let run = new(&g, "tick_budget = 50\nstep_budget = 2");
    ok(&["act", &run, "wait 20"]);
    let out = ok(&["act", &run, "wait 40; wait 3"]);
    assert!(
        out.contains("tick 50\n") && out.ends_with("closed\n") && !out.contains("wait 3"),
        "{out}"
    );
    assert_eq!(
        end(&run),
        ended("tick_budget", 50),
        "the ticks come before the steps when one step uses up both"
    );
    let run = new(&g, "goal = \"coin[at=40]\"\ntick_budget = 20");
    ok(&["act", &run, "hold right 60"]);
    assert_eq!(end(&run), ended("goal_reached", 20));
}

#[test]
fn the_losing_event_beats_a_goal_on_the_same_tick() {
    let g = game("end-lost");
    let run = new(&g, "goal = \"coin\"\nlose = \"coin[at=20]\"");
    let out = ok(&["act", &run, "hold right 60"]);
    assert!(out.ends_with("The run is lost.\nclosed\n"), "{out}");
    assert_eq!(end(&run), ended("lost", 10));
    // its own score agrees; a goal named by hand asks only for that event
    let score = |args: &[&str]| {
        serde_json::from_str::<Value>(&ok(&[&["score", &run], args].concat())).unwrap()
    };
    let s = score(&[]);
    assert_eq!(
        (
            s["status"].as_str(),
            s["reached"].as_bool(),
            s["goal_tick"].is_null()
        ),
        (Some("lost"), Some(false), true),
        "{s}"
    );
    assert_eq!(score(&["--goal", "coin"])["status"], "reached");
    // the plumbing twin's events that never come are ones the mock game takes
    new(&g, "goal = \"coin[at=-1]\"\nlose = \"coin[at=-2]\"");
}

/// A fork starts its own count and its own chance at the goal; what happened before the cut is not its doing.
#[test]
fn a_fork_counts_from_its_cut() {
    let g = game("end-fork");
    let run = new(&g, "tick_budget = 40");
    ok(&["act", &run, "hold right 15"]);
    let child = run_of(&ok(&[
        "fork",
        &run,
        "--at",
        "12",
        "--config",
        &config(&g, "goal = \"coin[at=60]\""),
    ]));
    ok(&["act", &child, "wait 30"]);
    assert_eq!(end(&child), None);
    ok(&["act", &child, "wait 30"]);
    assert_eq!(
        end(&child),
        ended("tick_budget", 52),
        "the parent's ticks, from the cut"
    );
}

/// A person's recorder feeds `session`, a policy plays through `autoplay`: the same goal ends both.
#[test]
fn session_and_autoplay_end_the_same_way() {
    let g = game("end-others");
    let cfg = config(&g, "goal = \"coin[at=20]\"");
    let o = pt(
        &[
            "session",
            g.to_str().unwrap(),
            "--seed",
            "0",
            "--config",
            &cfg,
        ],
        "hold right 60\nwait 3\n",
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let out = String::from_utf8(o.stdout).unwrap();
    assert!(
        out.contains("Goal: make the game report `coin[at=20]`.")
            && out.ends_with("Goal reached.\nclosed\n"),
        "{out}"
    );
    assert_eq!(end(&run_of(&out)), ended("goal_reached", 10));

    let run = new(&g, "tick_budget = 25");
    let out = ok(&[
        "autoplay",
        &run,
        "--action-space",
        "combos",
        "--policy",
        "mock",
        "--max-time",
        "5s",
    ]);
    assert!(
        out.contains("the tick budget ended the run at tick 25"),
        "{out}"
    );
    assert_eq!(end(&run), ended("tick_budget", 25));
    ok(&["replay", &run]);
}

#[test]
fn an_event_the_game_does_not_report_is_refused_before_a_run_exists() {
    let g = game("end-refused");
    for (store, why) in [
        ("goal = \"coim\"", "store.goal"),
        ("lose = \"coin[at\"", "store.lose"),
        ("goal_text = \"Win\"", "goal_text needs"),
        ("tick_budget = 0", "at least 1"),
    ] {
        let o = pt(
            &["new", g.to_str().unwrap(), "--config", &config(&g, store)],
            "",
        );
        assert!(
            !o.status.success() && String::from_utf8_lossy(&o.stderr).contains(why),
            "{store}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
    }
    assert!(
        !g.join("runs").exists()
            || fs::read_dir(g.join("runs")).unwrap().all(|e| !e
                .unwrap()
                .path()
                .join("trace.jsonl")
                .exists())
    );
}

/// `stop-if` at the start of a call gives the player control back at the event; the run goes on.
#[test]
fn stop_if_ends_the_call_at_the_event_and_drops_the_rest() {
    let g = game("end-stop-if");
    let run = run_of(&ok(&["new", g.to_str().unwrap(), "--seed", "0"]));
    assert!(ok(&["act", &run, "help"]).contains("This game's event kinds: coin, jump,"));
    let out = ok(&[
        "act",
        &run,
        "stop-if coin[at=40]; stop-if fail; hold right 5; hold right 100; wait 4",
    ]);
    assert!(out.contains("tick 20\n") && out.contains("You stand at x=40") && out.contains("Stopped by coin at tick 20, as you asked. Whatever was left of this step was not run."), "{out}");
    assert!(!out.contains("wait 4"), "{out}");
    // it held for that call only, and the call was one step
    let out = ok(&["act", &run, "hold right 15"]);
    assert!(
        out.contains("tick 35\n") && !out.contains("Stopped"),
        "{out}"
    );
    assert_eq!(end(&run), None);
    ok(&["replay", &run]);
}

#[test]
fn new_json_reports_the_settings_the_run_got() {
    let g = game("ends_new_json");
    let cfg = config(&g, "goal = \"coin[at=40]\"\ntick_budget = 20");
    let args = ["new", g.to_str().unwrap(), "--config", &cfg, "--json"];
    let out: Value = serde_json::from_str(&ok(&args)).unwrap();
    assert_eq!(out["settings"]["goal"], "coin[at=40]");
    assert_eq!(out["settings"]["tick_budget"], 20);
    assert_eq!(out["settings"]["lose"], Value::Null);
    assert!(Path::new(out["run"].as_str().unwrap()).is_dir());
    // the run is left open and playable
    ok(&["act", out["run"].as_str().unwrap(), "hold right 10"]);

    let o = Command::new(BIN)
        .args(args)
        .env("GRUESIGHT_ROLE", "player")
        .output()
        .unwrap();
    assert!(!o.status.success() && o.stdout.is_empty());
}
