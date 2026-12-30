//! `playtrace import`: a legacy run directory (no `run.id`) becomes a stored run in a new directory.
//! The legacy fixture is built with the current binary: a run played on the mock game, then its `run.id` deleted
//! and a fresh workspace used, which leaves a directory shaped like a legacy run. All through the binary.

use rusqlite::Connection;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_playtrace");
const FILES: [&str; 3] = ["inputs.jsonl", "trace.jsonl", "hashes.jsonl"];

fn game(name: &str) -> PathBuf {
    game_with(name, &[])
}

fn game_with(name: &str, flags: &[&str]) -> PathBuf {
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

fn pt(ws: &Path, args: &[&str]) -> Output {
    Command::new(BIN)
        .args(args)
        .env("PLAYTRACE_WORKSPACE", ws)
        .output()
        .unwrap()
}

fn ok(ws: &Path, args: &[&str]) -> String {
    let o = pt(ws, args);
    assert!(
        o.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn err(ws: &Path, args: &[&str]) -> String {
    let o = pt(ws, args);
    assert!(
        !o.status.success(),
        "{args:?} should fail: {}",
        String::from_utf8_lossy(&o.stdout)
    );
    String::from_utf8_lossy(&o.stderr).into_owned()
}

/// A legacy run: `new`, one `act` per entry of `acts`, then `quit` when `quit`; `run.id` deleted.
fn legacy(g: &Path, start: &str, acts: &[&str], quit: bool) -> PathBuf {
    let ws = g.join("runs");
    let dir = PathBuf::from(
        ok(&ws, &["new", g.to_str().unwrap(), "--start", start])
            .lines()
            .next()
            .unwrap()
            .strip_prefix("run ")
            .unwrap(),
    );
    for a in acts {
        ok(&ws, &["act", dir.to_str().unwrap(), a]);
    }
    if quit {
        ok(&ws, &["act", dir.to_str().unwrap(), "quit"]);
    }
    fs::remove_file(dir.join("run.id")).unwrap();
    dir
}

fn fresh_ws() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

/// Every file under `dir` with its bytes, sorted.
fn snapshot(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out = vec![];
    for e in fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            out.extend(snapshot(&p));
        } else {
            out.push((p.clone(), fs::read(&p).unwrap()));
        }
    }
    out.sort();
    out
}

fn imported(ws: &Path, g: &Path, legacy: &Path, extra: &[&str]) -> PathBuf {
    let mut a = vec![
        "import",
        legacy.to_str().unwrap(),
        "--game",
        g.to_str().unwrap(),
    ];
    a.extend(extra);
    PathBuf::from(
        ok(ws, &a)
            .lines()
            .next()
            .unwrap()
            .strip_prefix("run ")
            .unwrap(),
    )
}

fn run_id(dir: &Path) -> String {
    fs::read_to_string(dir.join("run.id"))
        .unwrap()
        .trim()
        .to_string()
}

fn counts(ws: &Path, dir: &Path) -> serde_json::Value {
    serde_json::from_str(&ok(ws, &["run-counts", dir.to_str().unwrap(), "--json"])).unwrap()
}

#[test]
fn legacy_import_keeps_input_grain() {
    let g = game("imp-grain");
    let old = legacy(
        &g,
        "story",
        &["hold right 7", "wait 4", "hold jump 3"],
        true,
    );
    let before = snapshot(&old);
    let ws = fresh_ws();
    let new = imported(ws.path(), &g, &old, &[]);
    assert_eq!(
        new,
        old.with_file_name(format!(
            "{}-imported",
            old.file_name().unwrap().to_str().unwrap()
        ))
    );

    let c = Connection::open(ws.path().join("playtrace.db")).unwrap();
    let id = run_id(&new);
    let (grain, head, tick, closed, reason): (String, u64, u64, bool, String) = c
        .query_row(
            "SELECT step_grain, head_seq, tick, closed, end_reason FROM runs WHERE id = ?1",
            [&id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .unwrap();
    assert_eq!(
        (grain.as_str(), head, tick, closed, reason.as_str()),
        ("input", 3, 14, true, "quit")
    );
    let steps: Vec<(String, u64, u64, Option<String>)> =
        c.prepare("SELECT action, tick_before, tick_after, wall_start FROM steps WHERE run_id = ?1 ORDER BY seq").unwrap().query_map([&id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).unwrap().map(Result::unwrap).collect();
    let actions: Vec<&str> = steps.iter().map(|s| s.0.as_str()).collect();
    assert_eq!(actions, ["hold right 7", "wait 4", "hold jump 3"]);
    assert!(
        steps.iter().all(|s| s.3.is_some()),
        "wall times come from wall.jsonl"
    );
    let per_step: Vec<i64> = c
        .prepare(
            "SELECT count(*) FROM inputs WHERE run_id = ?1 GROUP BY step_seq ORDER BY step_seq",
        )
        .unwrap()
        .query_map([&id], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(per_step, [1, 1, 1]);

    // The legacy directory is byte for byte what it was.
    assert_eq!(snapshot(&old), before);
    // The new directory replays with the verifier, and its live files equal the legacy ones and the export's.
    assert!(
        ok(
            ws.path(),
            &[
                "replay",
                new.to_str().unwrap(),
                "--game",
                g.to_str().unwrap()
            ]
        )
        .starts_with("ok: replayed")
    );
    for f in FILES.into_iter().chain(["wall.jsonl"]) {
        assert_eq!(
            fs::read_to_string(new.join(f)).unwrap(),
            fs::read_to_string(old.join(f)).unwrap(),
            "{f}"
        );
    }
    let out = tempfile::tempdir().unwrap();
    ok(
        ws.path(),
        &[
            "export",
            new.to_str().unwrap(),
            out.path().join("e").to_str().unwrap(),
        ],
    );
    for f in FILES {
        assert_eq!(
            fs::read(new.join(f)).unwrap(),
            fs::read(out.path().join("e").join(f)).unwrap(),
            "{f}"
        );
    }
    // run-counts
    let n = counts(ws.path(), &new);
    assert_eq!(
        (
            n["step_grain"].as_str(),
            n["steps"].as_u64(),
            n["ticks"].as_u64(),
            n["end_reason"].as_str()
        ),
        (Some("input"), Some(3), Some(14), Some("quit"))
    );
}

#[test]
fn a_run_with_a_death_counts_it_and_a_run_with_no_end_is_closed_by_the_harness() {
    let g = game("imp-death");
    // Walks into the wall at tick 20 and dies; never closed.
    let old = legacy(&g, "story", &["hold right 10", "hold right 40"], false);
    let ws = fresh_ws();
    let new = imported(ws.path(), &g, &old, &[]);
    let n = counts(ws.path(), &new);
    assert!(n["deaths"].as_u64().unwrap() >= 1, "{n}");
    assert_eq!(
        (
            n["steps"].as_u64(),
            n["end_reason"].as_str(),
            n["step_grain"].as_str()
        ),
        (Some(2), Some("closed_by_harness"), Some("input"))
    );
}

#[test]
fn a_missing_last_hash_is_computed_and_forking_works() {
    let g = game("imp-fork");
    let old = legacy(&g, "story", &["hold right 7", "wait 4"], true);
    // Drop the hash of the last tick (11) from the legacy file: the import hashes it during its replay.
    let hashes: Vec<String> = fs::read_to_string(old.join("hashes.jsonl"))
        .unwrap()
        .lines()
        .map(String::from)
        .collect();
    assert!(hashes.last().unwrap().contains("\"tick\":11"));
    fs::write(
        old.join("hashes.jsonl"),
        hashes[..hashes.len() - 1].join("\n") + "\n",
    )
    .unwrap();
    let ws = fresh_ws();
    let new = imported(ws.path(), &g, &old, &[]);
    let c = Connection::open(ws.path().join("playtrace.db")).unwrap();
    let n: i64 = c
        .query_row(
            "SELECT count(*) FROM hashes WHERE run_id = ?1 AND tick = 11",
            [run_id(&new)],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 1);
    assert!(
        ok(
            ws.path(),
            &[
                "replay",
                new.to_str().unwrap(),
                "--game",
                g.to_str().unwrap()
            ]
        )
        .starts_with("ok: replayed")
    );

    // Fork the imported run, and the child plays on.
    let child = PathBuf::from(
        ok(
            ws.path(),
            &[
                "fork",
                new.to_str().unwrap(),
                "--at",
                "7",
                "--game",
                g.to_str().unwrap(),
            ],
        )
        .lines()
        .next()
        .unwrap()
        .strip_prefix("run ")
        .unwrap(),
    );
    let shown = ok(
        ws.path(),
        &[
            "act",
            "--game",
            g.to_str().unwrap(),
            child.to_str().unwrap(),
            "hold right 5",
        ],
    );
    assert!(shown.contains("tick "), "{shown}");
    ok(
        ws.path(),
        &[
            "act",
            "--game",
            g.to_str().unwrap(),
            child.to_str().unwrap(),
            "quit",
        ],
    );
    assert_eq!(
        counts(ws.path(), &child)["ticks"],
        5,
        "ticks counts the played ticks only"
    );
}

#[test]
fn a_directory_whose_replay_differs_is_refused_and_nothing_is_inserted() {
    let g = game("imp-differs");
    let old = legacy(&g, "story", &["hold right 7", "wait 4"], true);
    let text = fs::read_to_string(old.join("hashes.jsonl")).unwrap();
    let mut lines: Vec<String> = text.lines().map(String::from).collect();
    let last = lines.len() - 1;
    let mut v: serde_json::Value = serde_json::from_str(&lines[last]).unwrap();
    let len = v["hash"].as_str().unwrap().len();
    v["hash"] = "0".repeat(len).into();
    lines[last] = v.to_string();
    fs::write(old.join("hashes.jsonl"), lines.join("\n") + "\n").unwrap();
    let before = snapshot(&old);
    let ws = fresh_ws();
    let e = err(
        ws.path(),
        &[
            "import",
            old.to_str().unwrap(),
            "--game",
            g.to_str().unwrap(),
        ],
    );
    assert!(
        e.contains("does not replay") || e.contains("mismatch"),
        "{e}"
    );
    assert!(
        !old.with_file_name(format!(
            "{}-imported",
            old.file_name().unwrap().to_str().unwrap()
        ))
        .exists(),
        "no directory is left behind"
    );
    if ws.path().join("playtrace.db").exists() {
        let c = Connection::open(ws.path().join("playtrace.db")).unwrap();
        let n: i64 = c
            .query_row("SELECT count(*) FROM runs", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 0);
    }
    assert_eq!(snapshot(&old), before);
}

#[test]
fn one_legacy_run_is_one_stored_run() {
    let g = game("imp-twice");
    let old = legacy(&g, "story", &["hold right 7"], true);
    let ws = fresh_ws();
    let elsewhere = tempfile::tempdir().unwrap();
    let first = imported(
        ws.path(),
        &g,
        &old,
        &["--out", elsewhere.path().join("kept").to_str().unwrap()],
    );
    let args = |out: &Path| {
        vec![
            "import".to_string(),
            old.to_str().unwrap().to_string(),
            "--game".to_string(),
            g.to_str().unwrap().to_string(),
            "--out".to_string(),
            out.to_str().unwrap().to_string(),
        ]
    };
    let run = |a: Vec<String>| err(ws.path(), &a.iter().map(String::as_str).collect::<Vec<_>>());
    // (a) the same target: its run.id names the stored run.
    let e = run(args(&first));
    assert!(e.contains("already imported at"), "{e}");
    // (c) another name, anywhere: refused, and the message says which name restores the directory.
    let e = run(args(&elsewhere.path().join("another")));
    assert!(
        e.contains("already stored as run")
            && e.contains("under the directory name kept")
            && e.contains("--out <a parent>/kept"),
        "{e}"
    );
    // The default form (a sibling of the legacy directory, another name) is refused the same way.
    let e = err(
        ws.path(),
        &[
            "import",
            old.to_str().unwrap(),
            "--game",
            g.to_str().unwrap(),
        ],
    );
    assert!(e.contains("already stored as run"), "{e}");
    assert_eq!(rows(ws.path()), 1, "never a second row");
    // (b) the stored name in another parent restores a lost directory there.
    let moved = tempfile::tempdir().unwrap();
    let again = moved.path().join("kept");
    let o = pt(
        ws.path(),
        &args(&again).iter().map(String::as_str).collect::<Vec<_>>(),
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(run_id(&again), run_id(&first));
    assert_eq!(rows(ws.path()), 1);
    // `run.id` is what marks a directory complete: without it the same target is repaired, never refused.
    fs::remove_file(again.join("run.id")).unwrap();
    let o = pt(
        ws.path(),
        &args(&again).iter().map(String::as_str).collect::<Vec<_>>(),
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(run_id(&again), run_id(&first));
}

#[test]
fn a_default_import_that_fails_after_the_commit_is_completed_by_the_same_command() {
    use std::os::unix::fs::PermissionsExt;
    let g = game("imp-half-default");
    let old = legacy(&g, "story", &["hold right 7"], true);
    let ws = fresh_ws();
    let runs = old.parent().unwrap().to_path_buf();
    fs::set_permissions(&runs, fs::Permissions::from_mode(0o555)).unwrap();
    let e = err(
        ws.path(),
        &[
            "import",
            old.to_str().unwrap(),
            "--game",
            g.to_str().unwrap(),
        ],
    );
    fs::set_permissions(&runs, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(
        e.contains("was stored but its directory could not be written"),
        "{e}"
    );
    assert_eq!(rows(ws.path()), 1);
    let new = imported(ws.path(), &g, &old, &[]);
    assert_eq!(rows(ws.path()), 1, "repaired, not imported twice");
    assert!(new.join("run.id").exists());
    assert!(
        ok(
            ws.path(),
            &[
                "replay",
                new.to_str().unwrap(),
                "--game",
                g.to_str().unwrap()
            ]
        )
        .starts_with("ok: replayed")
    );
}

#[test]
fn a_stored_run_is_not_imported() {
    let g = game("imp-stored");
    let ws = g.join("runs");
    let dir = ok(&ws, &["new", g.to_str().unwrap()])
        .lines()
        .next()
        .unwrap()
        .strip_prefix("run ")
        .unwrap()
        .to_string();
    let e = err(&ws, &["import", &dir, "--game", g.to_str().unwrap()]);
    assert!(e.contains("already a stored run"), "{e}");
}

fn rows(ws: &Path) -> i64 {
    Connection::open(ws.join("playtrace.db"))
        .unwrap()
        .query_row("SELECT count(*) FROM runs", [], |r| r.get(0))
        .unwrap()
}

#[test]
fn an_import_that_fails_after_the_commit_is_completed_by_running_it_again() {
    use std::os::unix::fs::PermissionsExt;
    let g = game("imp-half");
    let old = legacy(&g, "story", &["hold right 7", "wait 4"], true);
    let ws = fresh_ws();
    let locked = tempfile::tempdir().unwrap();
    fs::set_permissions(locked.path(), fs::Permissions::from_mode(0o555)).unwrap();
    let out = locked.path().join("imp");
    let e = err(
        ws.path(),
        &[
            "import",
            old.to_str().unwrap(),
            "--game",
            g.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
        ],
    );
    assert!(
        e.contains("was stored but its directory could not be written"),
        "{e}"
    );
    assert!(!out.exists());
    assert_eq!(rows(ws.path()), 1, "the run is stored");
    // Retry once the directory can be written: the same run gets its directory, no second row.
    fs::set_permissions(locked.path(), fs::Permissions::from_mode(0o755)).unwrap();
    let o = pt(
        ws.path(),
        &[
            "import",
            old.to_str().unwrap(),
            "--game",
            g.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
        ],
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(String::from_utf8_lossy(&o.stdout).starts_with(&format!("run {}", out.display())));
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("interrupted import"),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert_eq!(rows(ws.path()), 1, "one run row");
    assert!(
        ok(
            ws.path(),
            &[
                "replay",
                out.to_str().unwrap(),
                "--game",
                g.to_str().unwrap()
            ]
        )
        .starts_with("ok: replayed")
    );
    assert_eq!(counts(ws.path(), &out)["steps"], 2);
    // A complete import is refused on a second try, and still one row.
    let e = err(
        ws.path(),
        &[
            "import",
            old.to_str().unwrap(),
            "--game",
            g.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
        ],
    );
    assert!(e.contains("already imported"), "{e}");
    assert_eq!(rows(ws.path()), 1);
    // The default form is another directory name: refused, never a second directory for the stored run.
    let e = err(
        ws.path(),
        &[
            "import",
            old.to_str().unwrap(),
            "--game",
            g.to_str().unwrap(),
        ],
    );
    assert!(e.contains("already stored as run"), "{e}");
    assert_eq!(rows(ws.path()), 1);
}

#[test]
fn an_adapter_error_end_is_imported_as_adapter_failed() {
    let g = game_with("imp-crash", &["--crash-at", "50"]);
    let ws0 = g.join("runs");
    let dir = PathBuf::from(
        ok(&ws0, &["new", g.to_str().unwrap()])
            .lines()
            .next()
            .unwrap()
            .strip_prefix("run ")
            .unwrap(),
    );
    ok(&ws0, &["act", dir.to_str().unwrap(), "hold right 20"]);
    let o = pt(&ws0, &["act", dir.to_str().unwrap(), "hold right 100"]);
    assert!(!o.status.success(), "the adapter crashes at tick 50");
    fs::remove_file(dir.join("run.id")).unwrap();
    assert!(
        fs::read_to_string(dir.join("trace.jsonl"))
            .unwrap()
            .contains("adapter_error")
    );
    let ws = fresh_ws();
    let o = pt(
        ws.path(),
        &[
            "import",
            dir.to_str().unwrap(),
            "--game",
            g.to_str().unwrap(),
        ],
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("adapter's error text is not carried over")
    );
    let new = PathBuf::from(
        String::from_utf8_lossy(&o.stdout)
            .lines()
            .next()
            .unwrap()
            .strip_prefix("run ")
            .unwrap(),
    );
    let c = Connection::open(ws.path().join("playtrace.db")).unwrap();
    let reason: String = c
        .query_row(
            "SELECT end_reason FROM runs WHERE id = ?1",
            [run_id(&new)],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(reason, "adapter_failed");
    assert!(
        ok(
            ws.path(),
            &[
                "replay",
                new.to_str().unwrap(),
                "--game",
                g.to_str().unwrap()
            ]
        )
        .starts_with("ok: replayed")
    );
    let n = counts(ws.path(), &new);
    let legacy_ticks: u64 = fs::read_to_string(dir.join("inputs.jsonl"))
        .unwrap()
        .lines()
        .map(|l| {
            serde_json::from_str::<serde_json::Value>(l).unwrap()["frames"]
                .as_u64()
                .unwrap()
        })
        .sum();
    assert_eq!(
        (
            n["ticks"].as_u64(),
            n["end_reason"].as_str(),
            n["steps"].as_u64()
        ),
        (Some(legacy_ticks), Some("adapter_failed"), Some(1)),
        "{n}"
    );
    for f in FILES {
        assert_eq!(
            fs::read_to_string(new.join(f)).unwrap(),
            fs::read_to_string(dir.join(f)).unwrap(),
            "{f}"
        );
    }
}

#[test]
fn a_fork_child_is_imported_as_a_plain_run_and_says_so() {
    let g = game("imp-forkchild");
    let ws0 = g.join("runs");
    let parent = PathBuf::from(
        ok(&ws0, &["new", g.to_str().unwrap(), "--start", "story"])
            .lines()
            .next()
            .unwrap()
            .strip_prefix("run ")
            .unwrap(),
    );
    ok(&ws0, &["act", parent.to_str().unwrap(), "hold right 12"]);
    let child = PathBuf::from(
        ok(&ws0, &["fork", parent.to_str().unwrap(), "--at", "6"])
            .lines()
            .next()
            .unwrap()
            .strip_prefix("run ")
            .unwrap(),
    );
    ok(&ws0, &["act", child.to_str().unwrap(), "hold right 4"]);
    fs::remove_file(child.join("run.id")).unwrap();
    let ws = fresh_ws();
    let o = pt(
        ws.path(),
        &[
            "import",
            child.to_str().unwrap(),
            "--game",
            g.to_str().unwrap(),
        ],
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("fork child"),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    let new = PathBuf::from(
        String::from_utf8_lossy(&o.stdout)
            .lines()
            .next()
            .unwrap()
            .strip_prefix("run ")
            .unwrap(),
    );
    let c = Connection::open(ws.path().join("playtrace.db")).unwrap();
    let parent_run: Option<String> = c
        .query_row(
            "SELECT parent_run FROM runs WHERE id = ?1",
            [run_id(&new)],
            |r| r.get(0),
        )
        .unwrap();
    assert!(parent_run.is_none());
    assert!(
        ok(
            ws.path(),
            &[
                "replay",
                new.to_str().unwrap(),
                "--game",
                g.to_str().unwrap()
            ]
        )
        .starts_with("ok: replayed")
    );
}

#[test]
fn a_legacy_directory_with_no_wall_file_imports_without_wall_times() {
    let g = game("imp-nowall");
    let old = legacy(&g, "story", &["hold right 7", "wait 4"], true);
    fs::remove_file(old.join("wall.jsonl")).unwrap();
    let ws = fresh_ws();
    let new = imported(ws.path(), &g, &old, &[]);
    let c = Connection::open(ws.path().join("playtrace.db")).unwrap();
    let nulls: i64 = c.query_row("SELECT count(*) FROM steps WHERE run_id = ?1 AND wall_start IS NULL AND wall_end IS NULL", [run_id(&new)], |r| r.get(0)).unwrap();
    assert_eq!(nulls, 2);
    assert!(!new.join("wall.jsonl").exists());
    assert!(
        ok(
            ws.path(),
            &[
                "replay",
                new.to_str().unwrap(),
                "--game",
                g.to_str().unwrap()
            ]
        )
        .starts_with("ok: replayed")
    );
    let out = tempfile::tempdir().unwrap();
    ok(
        ws.path(),
        &[
            "export",
            new.to_str().unwrap(),
            out.path().join("e").to_str().unwrap(),
        ],
    );
    assert!(
        ok(
            ws.path(),
            &[
                "replay",
                out.path().join("e").to_str().unwrap(),
                "--game",
                g.to_str().unwrap()
            ]
        )
        .starts_with("ok: replayed")
    );
}
