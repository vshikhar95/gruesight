//! The run path on the run store: every step is committed in the database before its result is
//! shown, and the run directory is a projection of the database that one recovery action can rebuild.
//! All through the debug binary (so the failpoints exist), against `tests/mock_adapter.py`.

use rusqlite::Connection;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_playtrace");
const FILES: [&str; 3] = ["inputs.jsonl", "trace.jsonl", "hashes.jsonl"];

/// A fresh game dir whose playtrace.toml runs the mock adapter with `flags`. Its runs folder is the workspace.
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
        format!(
            "adapter = [{}]\nhash_interval = 30\n\n[settings]\nspeed = 2\n",
            argv.join(", ")
        ),
    )
    .unwrap();
    dir
}

fn pt_env(args: &[&str], env: &[(&str, &str)], stdin: &str) -> Output {
    let mut child = Command::new(BIN)
        .args(args)
        .envs(env.iter().copied())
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

fn pt(args: &[&str]) -> Output {
    pt_env(args, &[], "")
}

fn text(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn ok(args: &[&str]) -> String {
    let o = pt(args);
    assert!(
        o.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    text(&o)
}

fn err(args: &[&str]) -> String {
    let o = pt(args);
    assert!(!o.status.success(), "{args:?} should fail: {}", text(&o));
    String::from_utf8_lossy(&o.stderr).into_owned()
}

/// `playtrace new` on the game: the run dir from the first line.
fn new_run(g: &Path, extra: &[&str]) -> String {
    let mut a = vec!["new", g.to_str().unwrap()];
    a.extend(extra);
    ok(&a)
        .lines()
        .next()
        .unwrap()
        .strip_prefix("run ")
        .unwrap()
        .to_string()
}

fn run_id(dir: &str) -> String {
    fs::read_to_string(Path::new(dir).join("run.id"))
        .unwrap()
        .trim()
        .to_string()
}

/// The game's runs folder, which is its workspace when `PLAYTRACE_WORKSPACE` is unset.
fn ws(g: &Path) -> PathBuf {
    g.join("runs")
}

fn db(g: &Path) -> Connection {
    Connection::open(ws(g).join("playtrace.db")).unwrap()
}

fn head(g: &Path, dir: &str) -> (u64, u64, bool) {
    db(g)
        .query_row(
            "SELECT head_seq, tick, closed FROM runs WHERE id = ?1",
            [run_id(dir)],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap()
}

fn count(g: &Path, dir: &str, table: &str) -> i64 {
    db(g)
        .query_row(
            &format!("SELECT count(*) FROM {table} WHERE run_id = ?1"),
            [run_id(dir)],
            |r| r.get(0),
        )
        .unwrap()
}

/// `playtrace export` of the run into a fresh folder outside the work tree.
fn export(g: &Path, dir: &str) -> tempfile::TempDir {
    let out = tempfile::tempdir().unwrap();
    let o = pt_env(
        &[
            "export",
            &run_id(dir),
            out.path().join("e").to_str().unwrap(),
        ],
        &[("PLAYTRACE_WORKSPACE", ws(g).to_str().unwrap())],
        "",
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    out
}

/// The live files equal the export, byte for byte (I4).
fn assert_live_equals_export(g: &Path, dir: &str) {
    let out = export(g, dir);
    for f in FILES {
        let (live, exported) = (
            fs::read(Path::new(dir).join(f)).unwrap(),
            fs::read(out.path().join("e").join(f)).unwrap(),
        );
        assert_eq!(
            String::from_utf8_lossy(&live),
            String::from_utf8_lossy(&exported),
            "{f}: the run directory is not the projection"
        );
    }
}

fn counts(g: &Path, dir: &str) -> serde_json::Value {
    let o = pt_env(
        &["run-counts", &run_id(dir), "--json"],
        &[("PLAYTRACE_WORKSPACE", ws(g).to_str().unwrap())],
        "",
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    serde_json::from_slice(&o.stdout).unwrap()
}

// ---------------------------------------------------------------- the first two RED tests

#[test]
fn live_files_equal_export() {
    let g = game("sw-live-equals-export", &[]);
    let dir = new_run(&g, &["--start", "story"]);
    assert_live_equals_export(&g, &dir); // a fresh run
    ok(&["act", &dir, "hold right 7"]);
    ok(&["act", &dir, "hold right 4; wait 3; hold jump 2"]);
    ok(&["act", &dir, "tap jump"]);
    ok(&["act", &dir, "wait-until area --max 40"]);
    ok(&["act", &dir, "look"]);
    ok(&["act", &dir, "hash"]);
    assert_live_equals_export(&g, &dir);
    ok(&["act", &dir, "quit"]);
    assert_live_equals_export(&g, &dir); // closed: run_end derived
    assert_eq!(head(&g, &dir).0, 4);
}

#[test]
fn export_replays() {
    let g = game("sw-export-replays", &[]);
    let dir = new_run(&g, &["--start", "story"]);
    ok(&["act", &dir, "hold right 12; wait 9"]);
    ok(&["act", &dir, "hold right jump 30"]);
    let out = export(&g, &dir);
    let e = out.path().join("e");
    let o = ok(&["replay", e.to_str().unwrap(), "--game", g.to_str().unwrap()]);
    assert!(o.starts_with("ok: replayed"), "{o}");
}

// ---------------------------------------------------------------- one call, one step

#[test]
fn one_call_is_one_step() {
    let g = game("sw-one-call", &[]);
    let dir = new_run(&g, &[]);
    let out = ok(&["act", &dir, "hold right 10; wait 5; tap jump"]);
    assert!(out.contains("tick "), "{out}");
    assert_eq!(head(&g, &dir), (1, 17, false));
    assert_eq!(count(&g, &dir, "steps"), 1);
    assert_eq!(
        count(&g, &dir, "inputs"),
        4,
        "hold, wait, and the press and release of the tap"
    );
    let action: String = db(&g)
        .query_row("SELECT action FROM steps", [], |r| r.get(0))
        .unwrap();
    assert_eq!(action, "hold right 10; wait 5; tap jump");
    // The step's hash is at its last tick, and the observation is the text the player was given.
    let (hash_ticks, text_of_step): (i64, String) = db(&g).query_row("SELECT (SELECT count(*) FROM hashes WHERE tick = 17), (SELECT text FROM observations WHERE step_seq = 1)", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert_eq!(hash_ticks, 1);
    assert_eq!(
        text_of_step, out,
        "the stored observation is what act printed"
    );
    ok(&["act", &dir, "wait 3"]);
    assert_eq!(head(&g, &dir).0, 2);
}

#[test]
fn reads_make_no_step() {
    let g = game("sw-reads", &[]);
    let dir = new_run(&g, &[]);
    ok(&["act", &dir, "hold right 5"]);
    let before: Vec<Vec<u8>> = FILES
        .iter()
        .map(|f| fs::read(Path::new(&dir).join(f)).unwrap())
        .collect();
    let steps = (
        head(&g, &dir),
        count(&g, &dir, "hashes"),
        count(&g, &dir, "events"),
    );
    for read in ["look", "look json", "hash", "layout", "help"] {
        ok(&["act", &dir, read]);
    }
    let after: Vec<Vec<u8>> = FILES
        .iter()
        .map(|f| fs::read(Path::new(&dir).join(f)).unwrap())
        .collect();
    assert_eq!(before, after, "reads append nothing to the run directory");
    assert_eq!(
        (
            head(&g, &dir),
            count(&g, &dir, "hashes"),
            count(&g, &dir, "events")
        ),
        steps,
        "reads commit no step, hash or event"
    );
    // A look records its observation, with no step; help, hash and layout record nothing.
    let looks: i64 = db(&g)
        .query_row(
            "SELECT count(*) FROM observations WHERE step_seq IS NULL AND tick = 5 AND run_id = ?1",
            [run_id(&dir)],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        looks >= 2,
        "look and look json are observations, got {looks}"
    );
    assert_live_equals_export(&g, &dir);
}

/// A run with a `run.id` whose row the resolved database does not hold is an error where its own settings are needed (the note limit), not the default limit.
#[test]
fn a_stored_run_with_no_row_is_not_given_the_default_note_limit() {
    let g = game("sw-norow", &[]);
    let dir = new_run(&g, &["--preset", "learn-free"]);
    let copy = format!("{dir}-copy");
    let _ = fs::remove_dir_all(&copy);
    assert!(
        Command::new("cp")
            .args(["-R", &dir, &copy])
            .status()
            .unwrap()
            .success()
    );
    fs::write(
        Path::new(&copy).join("run.id"),
        format!("{}\n", "a".repeat(32)),
    )
    .unwrap();
    let e = err(&["save-note", "--run", &copy, "no row for this run"]);
    assert!(e.contains("is in no row of"), "{e}");
    ok(&["save-note", "--run", &dir, "the real run has its row"]);
}

#[test]
fn death_stops_the_step() {
    let g = game("sw-death", &[]);
    let dir = new_run(&g, &["--start", "story"]);
    // Input 2 runs into the wall at tick 20 (x >= 40 on the ground), inside the chunk that ends at tick 30.
    let out = ok(&["act", &dir, "hold right 10; hold right 100; wait 5"]);
    assert!(
        out.contains("You died. 1 later input(s) in this step were not run."),
        "{out}"
    );
    assert_eq!(out.matches("You died.").count(), 1);
    assert_eq!(count(&g, &dir, "steps"), 1);
    let rows: Vec<(u64, u64)> = db(&g)
        .prepare("SELECT start_tick, ticks FROM inputs ORDER BY start_tick")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(
        rows,
        [(0, 10), (10, 20)],
        "the second input is cut to the ticks that ran"
    );
    let dropped: u32 = db(&g)
        .query_row("SELECT dropped_inputs FROM steps", [], |r| r.get(0))
        .unwrap();
    assert_eq!(dropped, 1);
    assert_live_equals_export(&g, &dir);
    // A death in the last input drops no input, but it cut that input short (it stops at tick 60, not 70), so the
    // player is told that and not about later inputs.
    let out = ok(&["act", &dir, "hold right 40"]);
    assert!(
        out.contains("You died. The rest of this input was not run.")
            && !out.contains("later input"),
        "{out}"
    );
    assert_eq!(head(&g, &dir), (2, 60, false));
    ok(&["act", &dir, "quit"]);
    let c = counts(&g, &dir);
    assert_eq!(c["steps"], 2);
    assert_eq!(c["first_death_step"], 1);
    // The mock game kills the walker at the wall every 5 ticks from tick 20: 20, 25 and 30 in step 1's chunk, then
    // 35 to 60 in step 2, which the death cut at the end of its chunk.
    assert_eq!(c["deaths"], 9, "{c}");
}

#[test]
fn death_stops_a_tap_too() {
    let g = game("sw-death-tap", &[]);
    let dir = new_run(&g, &["--start", "story"]);
    ok(&["act", &dir, "hold right 15"]); // x = 30, ten pixels from the wall
    // A mashed tap (press 1 tick, release 1) walks into the wall on its fifth press, at tick 24; the tap stops
    // there, and the `wait` after it is not run.
    let out = ok(&[
        "act",
        &dir,
        "tap right --until bleep --max 50 --mash; wait 5",
    ]);
    assert!(
        out.contains("You died. 1 later input(s) in this step were not run."),
        "{out}"
    );
    assert_eq!(
        head(&g, &dir),
        (2, 24, false),
        "the tap ended the step at the death, the wait never ran"
    );
    let dropped: u32 = db(&g)
        .query_row("SELECT dropped_inputs FROM steps WHERE seq = 2", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(dropped, 1);
    assert_live_equals_export(&g, &dir);
}

// ---------------------------------------------------------------- close, budget, turn cap

#[test]
fn turn_cap_is_an_end_reason() {
    let g = game("sw-turn-cap", &[]);
    let dir = new_run(&g, &[]);
    ok(&["act", &dir, "hold right 12"]);
    ok(&["close", &dir, "--reason", "turn_cap"]);
    let c = counts(&g, &dir);
    assert_eq!(
        (c["end_reason"].as_str(), c["steps"].as_u64()),
        (Some("turn_cap"), Some(1))
    );
    assert!(err(&["act", &dir, "look"]).contains("closed"));
    assert_live_equals_export(&g, &dir);
    // The tail is hashed, so the closed run replays.
    ok(&["replay", &dir, "--game", g.to_str().unwrap()]);
    let dir2 = new_run(&g, &[]);
    ok(&["close", &dir2, "--reason", "closed_by_harness"]);
    assert_eq!(counts(&g, &dir2)["end_reason"], "closed_by_harness");
    // Only the reasons a person may give.
    assert!(
        err(&["close", &new_run(&g, &[]), "--reason", "adapter_failed"]).contains("adapter_failed")
    );
}

#[test]
fn budget_step_closes_run() {
    let g = game("sw-budget", &[]);
    fs::write(
        g.join("budget.toml"),
        "[store]\nstep_budget = 2\nnote_limit = 300\n",
    )
    .unwrap();
    let dir = new_run(&g, &["--config", g.join("budget.toml").to_str().unwrap()]);
    ok(&["act", &dir, "hold right 5"]);
    let out = ok(&["act", &dir, "hold right 5"]);
    assert!(
        out.contains("closed"),
        "the step that reaches the budget says the run is closed: {out}"
    );
    assert_eq!(head(&g, &dir), (2, 10, true));
    let c = counts(&g, &dir);
    assert_eq!(
        (c["end_reason"].as_str(), c["steps"].as_u64()),
        (Some("step_budget"), Some(2))
    );
    let limit: i64 = db(&g)
        .query_row("SELECT note_limit FROM runs", [], |r| r.get(0))
        .unwrap();
    assert_eq!(limit, 300);
    assert!(err(&["act", &dir, "hold right 5"]).contains("closed"));
    assert_live_equals_export(&g, &dir);
    ok(&["replay", &dir, "--game", g.to_str().unwrap()]);
}

#[test]
fn session_lines_are_steps() {
    let g = game("sw-session", &[]);
    let o = pt_env(
        &["session", g.to_str().unwrap()],
        &[],
        "hold right 5\nwait 3\nlook\nquit\n",
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let dir = text(&o)
        .lines()
        .next()
        .unwrap()
        .strip_prefix("run ")
        .unwrap()
        .to_string();
    let c = counts(&g, &dir);
    assert_eq!(
        (
            c["steps"].as_u64(),
            c["ticks"].as_u64(),
            c["end_reason"].as_str()
        ),
        (Some(2), Some(8), Some("quit"))
    );
    assert_live_equals_export(&g, &dir);
}

// ---------------------------------------------------------------- failure paths

#[test]
fn kill_between_append_and_commit_leaves_head() {
    let g = game("sw-kill", &[]);
    let dir = new_run(&g, &[]);
    ok(&["act", &dir, "hold right 6"]);
    let o = pt_env(
        &["act", &dir, "hold right 9"],
        &[("PLAYTRACE_FAILPOINT", "after_append_before_commit")],
        "",
    );
    assert!(!o.status.success(), "the failpoint aborts the process");
    assert!(
        !text(&o).contains("tick"),
        "nothing is shown before the commit: {}",
        text(&o)
    );
    assert_eq!(head(&g, &dir), (1, 6, false), "the head did not move");
    // The files are ahead of the database until the next acquire.
    let live = fs::read_to_string(Path::new(&dir).join("inputs.jsonl")).unwrap();
    assert_eq!(live.lines().count(), 2, "{live}");
    // A read takes the engine, rebuilds the projection and replays: the files equal the database again.
    ok(&["act", &dir, "look"]);
    assert_live_equals_export(&g, &dir);
    assert_eq!(
        fs::read_to_string(Path::new(&dir).join("inputs.jsonl"))
            .unwrap()
            .lines()
            .count(),
        1
    );
    // The step that was lost can simply be sent again.
    ok(&["act", &dir, "hold right 9"]);
    assert_eq!(head(&g, &dir), (2, 15, false));
    assert_live_equals_export(&g, &dir);
}

#[test]
fn commit_error_rebuilds_projection() {
    let g = game("sw-commit-error", &[]);
    let dir = new_run(&g, &[]);
    ok(&["act", &dir, "hold right 6"]);
    let o = pt_env(
        &["act", &dir, "hold right 9"],
        &[("PLAYTRACE_FAILPOINT", "commit_error")],
        "",
    );
    assert!(!o.status.success());
    assert!(
        !text(&o).contains("tick"),
        "nothing is shown for a step that did not commit: {}",
        text(&o)
    );
    // The step did not land, so the run is closed adapter_failed at the committed head, and the files say so.
    assert_eq!(head(&g, &dir), (1, 6, true));
    assert_live_equals_export(&g, &dir);
    let trace = fs::read_to_string(Path::new(&dir).join("trace.jsonl")).unwrap();
    assert!(
        trace
            .lines()
            .last()
            .unwrap()
            .contains("\"reason\":\"adapter_error\""),
        "{trace}"
    );
    assert_eq!(
        fs::read_to_string(Path::new(&dir).join("inputs.jsonl"))
            .unwrap()
            .lines()
            .count(),
        1
    );
    assert!(err(&["act", &dir, "look"]).contains("closed"));
}

#[test]
fn a_commit_that_landed_is_answered_from_the_store() {
    let g = game("sw-commit-landed", &[]);
    let dir = new_run(&g, &[]);
    let o = pt_env(
        &["act", &dir, "hold right 6"],
        &[("PLAYTRACE_FAILPOINT", "commit_error_after_commit")],
        "",
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(text(&o).contains("tick 6"), "{}", text(&o));
    assert_eq!(head(&g, &dir), (1, 6, false));
    assert_live_equals_export(&g, &dir);
    ok(&["act", &dir, "hold right 4"]);
    assert_eq!(head(&g, &dir).0, 2);
}

#[test]
fn adapter_crash_on_input_two_rolls_back_the_whole_call() {
    // The adapter dies at tick 25, inside input 2 of 3. (The real deadline test is in tests/daemon.rs: `wedged_adapter_closes_run`.)
    let g = game("sw-adapter-dies", &["--crash-at", "25"]);
    let dir = new_run(&g, &[]);
    let e = err(&["act", &dir, "hold right 10; hold right 20; wait 5"]);
    assert!(e.contains("adapter") || e.contains("exited"), "{e}");
    assert_eq!(
        head(&g, &dir),
        (0, 0, true),
        "nothing of the call is committed and the run is closed"
    );
    assert_eq!(count(&g, &dir, "inputs"), 0);
    assert_eq!(
        fs::read_to_string(Path::new(&dir).join("inputs.jsonl")).unwrap(),
        "",
        "input 1's records are gone from the files"
    );
    assert_live_equals_export(&g, &dir);
    let reason: String = db(&g)
        .query_row("SELECT end_reason FROM runs", [], |r| r.get(0))
        .unwrap();
    assert_eq!(reason, "adapter_failed");
}

// ---------------------------------------------------------------- directory and workspace refusals

#[test]
fn legacy_dir_is_refused() {
    let g = game("sw-legacy", &[]);
    let dir = new_run(&g, &[]);
    ok(&["act", &dir, "hold right 3"]);
    fs::remove_file(Path::new(&dir).join("run.id")).unwrap();
    for args in [
        vec!["act", &dir, "look"],
        vec!["fork", &dir, "--at", "1"],
        vec!["daemon", "serve", &dir],
    ] {
        let e = err(&args);
        assert!(e.contains("playtrace import"), "{args:?}: {e}");
    }
    // Reading still works on a legacy directory.
    ok(&["replay", &dir, "--game", g.to_str().unwrap()]);
    assert_eq!(
        fs::read_to_string(Path::new(&dir).join("inputs.jsonl"))
            .unwrap()
            .lines()
            .count(),
        1,
        "nothing rewrote it"
    );
}

#[test]
fn run_from_other_workspace_is_refused() {
    let g = game("sw-other-ws", &[]);
    let a = tempfile::tempdir().unwrap();
    let a = a.path().to_str().unwrap().to_string();
    let o = pt_env(
        &["new", g.to_str().unwrap()],
        &[("PLAYTRACE_WORKSPACE", &a)],
        "",
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let dir = text(&o)
        .lines()
        .next()
        .unwrap()
        .strip_prefix("run ")
        .unwrap()
        .to_string();
    // No variable: the game's runs folder is searched, and no database is made there for the refusal.
    let e = err(&["act", &dir, "look"]);
    assert!(
        e.contains("PLAYTRACE_WORKSPACE") && e.contains("is not in the database"),
        "{e}"
    );
    assert!(
        !ws(&g).join("playtrace.db").exists(),
        "a refusal creates no database"
    );
    // Another workspace with a database of its own.
    let b = tempfile::tempdir().unwrap();
    let bs = b.path().to_str().unwrap();
    assert!(
        pt_env(&["workspace", "init"], &[("PLAYTRACE_WORKSPACE", bs)], "")
            .status
            .success()
    );
    let o = pt_env(&["act", &dir, "look"], &[("PLAYTRACE_WORKSPACE", bs)], "");
    assert!(
        !o.status.success()
            && String::from_utf8_lossy(&o.stderr).contains("is not in the database"),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    // The right one works.
    let o = pt_env(
        &["act", &dir, "hold right 3"],
        &[("PLAYTRACE_WORKSPACE", &a)],
        "",
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
}

// ---------------------------------------------------------------- fork

#[test]
fn fork_child_plays_on() {
    let g = game("sw-fork", &[]);
    let dir = new_run(&g, &[]);
    ok(&["act", &dir, "hold right 20"]);
    ok(&["act", &dir, "hold right 20"]);
    let out = ok(&["fork", &dir, "--at", "30"]);
    assert!(out.lines().next().unwrap().starts_with("run "), "{out}");
    let child = out
        .lines()
        .next()
        .unwrap()
        .strip_prefix("run ")
        .unwrap()
        .to_string();
    assert_ne!(run_id(&child), run_id(&dir));
    assert_eq!(
        head(&g, &child),
        (2, 30, false),
        "two inherited steps, the second cut at the fork tick"
    );
    assert_live_equals_export(&g, &child);
    // No observation of the parent is carried over; the cut-tick hash is stored.
    let (obs, hash30): (i64, i64) = db(&g).query_row("SELECT (SELECT count(*) FROM observations WHERE run_id = ?1), (SELECT count(*) FROM hashes WHERE run_id = ?1 AND tick = 30)", [run_id(&child)], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert_eq!((obs, hash30), (0, 1));
    ok(&["act", &child, "hold right 10"]);
    ok(&["act", &child, "quit"]);
    let c = counts(&g, &child);
    assert_eq!(
        (c["steps"].as_u64(), c["ticks"].as_u64()),
        (Some(1), Some(10)),
        "only played steps count: {c}"
    );
    ok(&["replay", &child, "--game", g.to_str().unwrap()]);
    assert_live_equals_export(&g, &child);
    // The parent is untouched and still playable.
    assert_eq!(head(&g, &dir), (2, 40, false));
    ok(&["act", &dir, "hold right 1"]);
}

#[test]
fn fork_records_the_cut_tick_hash_when_no_step_ends_there() {
    // hash_interval is 30, and the steps end at 17 and 41: tick 25 is neither a multiple nor a step end.
    let g = game("sw-fork-hash", &[]);
    let dir = new_run(&g, &[]);
    ok(&["act", &dir, "hold right 17"]);
    ok(&["act", &dir, "hold right 24"]);
    let child = ok(&["fork", &dir, "--at", "25"])
        .lines()
        .next()
        .unwrap()
        .strip_prefix("run ")
        .unwrap()
        .to_string();
    let hashes: Vec<u64> = db(&g)
        .prepare("SELECT tick FROM hashes WHERE run_id = ?1 ORDER BY tick")
        .unwrap()
        .query_map([run_id(&child)], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(
        hashes,
        [0, 17, 25],
        "the hash at the cut tick was recorded by the fork"
    );
    assert!(
        fs::read_to_string(Path::new(&child).join("hashes.jsonl"))
            .unwrap()
            .contains("\"tick\":25")
    );
    ok(&["act", &child, "hold right 3"]); // acquire accepts the tail, and the child plays on
    assert_live_equals_export(&g, &child);
}

#[test]
fn fork_of_a_parent_that_died_mid_step() {
    let g = game("sw-fork-death", &[]);
    let dir = new_run(&g, &["--start", "story"]);
    // Dies at tick 20, inside the chunk that ends at 30: step 1 is cut there and drops its second input.
    ok(&["act", &dir, "hold right 10; hold right 100; wait 5"]);
    assert_eq!(head(&g, &dir), (1, 30, false));
    ok(&["act", &dir, "hold right 4"]);
    // Before the death (15) and after it (25), the cut lands inside step 1: the cut step keeps no dropped inputs,
    // since the ones the death dropped came after the cut. At 30 step 1 is inherited whole and keeps its record.
    for (at, want) in [(15u64, 0u32), (25, 0), (30, 1)] {
        let child = ok(&["fork", &dir, "--at", &at.to_string()])
            .lines()
            .next()
            .unwrap()
            .strip_prefix("run ")
            .unwrap()
            .to_string();
        let dropped: u32 = db(&g)
            .query_row(
                "SELECT dropped_inputs FROM steps WHERE run_id = ?1 AND seq = 1",
                [run_id(&child)],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(dropped, want, "fork at {at}");
        assert_live_equals_export(&g, &child);
        ok(&["replay", &child, "--game", g.to_str().unwrap()]);
        ok(&["act", &child, "wait 3"]); // the child plays on
        assert_live_equals_export(&g, &child);
    }
}

#[test]
fn recap_and_notes_work_without_the_runs_database() {
    let g = game("sw-recap-fallback", &[]);
    let dir = new_run(
        &g,
        &[
            "--start",
            "story",
            "--preset",
            "learn",
            "--memory-write",
            "reflect-writer",
        ],
    );
    ok(&["act", &dir, "hold right 10"]);
    ok(&["act", &dir, "hold right 15"]);
    ok(&["act", &dir, "quit"]);
    let with_store = ok(&["recap", &dir, "--json"]);
    // A run whose row is not in the resolved database: the files' own rule, one warning on stderr.
    let other = tempfile::tempdir().unwrap();
    let o = pt_env(
        &["recap", &dir, "--json"],
        &[("PLAYTRACE_WORKSPACE", other.path().to_str().unwrap())],
        "",
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let warn = String::from_utf8_lossy(&o.stderr);
    assert!(
        warn.contains("warning") && warn.contains("is not in the database"),
        "{warn}"
    );
    assert_eq!(text(&o), with_store, "the same deaths");
    let o = pt_env(
        &["save-note", "--run", &dir, "x"],
        &[("PLAYTRACE_WORKSPACE", other.path().to_str().unwrap())],
        "",
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    // A legacy directory (no run.id) says nothing: that is the rule for it.
    let with_store = ok(&["recap", &dir, "--json"]);
    fs::remove_file(Path::new(&dir).join("run.id")).unwrap();
    let o = pt_env(&["recap", &dir, "--json"], &[], "");
    assert!(
        o.status.success() && o.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert_eq!(text(&o), with_store);
}

#[test]
fn a_death_that_cuts_a_lone_input_short_tells_the_player() {
    let g = game("sw-death-lone", &[]);
    let dir = new_run(&g, &["--start", "story"]);
    // One input, dies at tick 20 inside the chunk that ends at 30: it stops at 30 and says so.
    let out = ok(&["act", &dir, "hold right 100"]);
    assert!(
        out.contains("You died. The rest of this input was not run."),
        "{out}"
    );
    assert!(!out.contains("later input"), "{out}");
    assert_eq!(head(&g, &dir), (1, 30, false));
    // With inputs after the dying one, the old line stays and the new one is not added.
    let dir = new_run(&g, &["--start", "story"]);
    let out = ok(&["act", &dir, "hold right 100; wait 5"]);
    assert!(
        out.contains("You died. 1 later input(s) in this step were not run."),
        "{out}"
    );
    assert!(!out.contains("The rest of this input"), "{out}");
    // A death inside the last chunk of an input that then ran to its end: nothing was cut, nothing is said.
    let dir = new_run(&g, &["--start", "story"]);
    let out = ok(&["act", &dir, "hold right 30"]);
    assert!(!out.contains("The rest of this input"), "{out}");
}

// ---------------------------------------------------------------- the one death rule

#[test]
fn one_death_rule() {
    let g = game("sw-one-death", &[]);
    let dir = new_run(
        &g,
        &[
            "--start",
            "story",
            "--preset",
            "learn",
            "--memory-write",
            "reflect-writer",
        ],
    );
    // Deaths at ticks 20 and 25 (both inside the chunk that ends at 25).
    ok(&["act", &dir, "hold right 10"]);
    ok(&["act", &dir, "hold right 15"]);
    ok(&["act", &dir, "quit"]);
    let c = counts(&g, &dir);
    assert_eq!(c["deaths"], 2, "{c}");
    // A second fail and a success at the same tick as the second death end nothing further.
    {
        let conn = db(&g);
        conn.execute_batch("DROP TRIGGER closed_run_is_immutable_events_insert")
            .unwrap(); // a test-only forgery of a bad row
        conn.execute("INSERT INTO events (run_id, tick, ordinal, kind, standard_kind, data_json) VALUES (?1, 25, 90, 'fall', 'fail', '{}'), (?1, 25, 91, 'cleared', 'success', '{}')", [run_id(&dir)]).unwrap();
    }
    // The same rows in the run's files, as a game that reported them would have written them: what the old
    // file rule counted (every fail event) now disagrees with the store's.
    let trace = Path::new(&dir).join("trace.jsonl");
    let mut lines: Vec<String> = fs::read_to_string(&trace)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    let end = lines.pop().unwrap();
    lines.push(
        r#"{"type":"event","tick":25,"t_ms":416,"kind":"fall","span":null,"data":{}}"#.into(),
    );
    lines.push(
        r#"{"type":"event","tick":25,"t_ms":416,"kind":"cleared","span":null,"data":{}}"#.into(),
    );
    lines.push(end);
    fs::write(&trace, lines.join("\n") + "\n").unwrap();
    assert_eq!(counts(&g, &dir)["deaths"], 2);
    // The recap a note's grader reads counts them the same way: the old rule would have listed the forged fail as a third death.
    let recap: serde_json::Value = serde_json::from_str(&ok(&["recap", &dir, "--json"])).unwrap();
    let ticks: Vec<_> = recap["deaths"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["tick"].as_u64().unwrap())
        .collect();
    assert_eq!(ticks, [20, 25], "{recap}");
}

// ---------------------------------------------------------------- the daemon commits through the same code

#[test]
fn daemon_step_is_committed_before_the_reply() {
    let g = game("sw-daemon", &[]);
    let dir = new_run(&g, &[]);
    ok(&["daemon", "start", &dir]);
    let out = ok(&["act", &dir, "hold right 10; wait 5"]);
    assert!(out.contains("tick 15"), "{out}");
    // The reply came back, so the step is in the database already (the daemon holds the run's lock and commits).
    assert_eq!(head(&g, &dir), (1, 15, false));
    let out2 = ok(&["act", &dir, "look"]);
    assert!(out2.contains("x="), "{out2}");
    assert_eq!(head(&g, &dir), (1, 15, false), "a look commits no step");
    assert_live_equals_export(&g, &dir);
    // While the daemon holds the engine, a one-shot call that cannot reach it waits for the lock, then reports run_busy.
    ok(&["daemon", "stop", &dir]);
    ok(&["act", &dir, "hold right 2"]); // the lock is free again
    assert_eq!(head(&g, &dir).0, 2);
}

#[test]
fn daemon_commit_failure_shows_nothing_and_closes_the_run() {
    let g = game("sw-daemon-fail", &[]);
    let dir = new_run(&g, &[]);
    let o = pt_env(
        &["daemon", "start", &dir],
        &[("PLAYTRACE_FAILPOINT", "commit_error")],
        "",
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let o = pt(&["act", &dir, "hold right 5"]);
    assert!(!o.status.success());
    assert!(
        !text(&o).contains("tick"),
        "nothing is shown for a step that did not commit: {}",
        text(&o)
    );
    assert_eq!(head(&g, &dir), (0, 0, true));
    assert_live_equals_export(&g, &dir);
    let trace = fs::read_to_string(Path::new(&dir).join("trace.jsonl")).unwrap();
    assert!(
        trace
            .lines()
            .last()
            .unwrap()
            .contains("\"reason\":\"adapter_error\""),
        "{trace}"
    );
    assert!(err(&["act", &dir, "look"]).contains("closed"));
}
