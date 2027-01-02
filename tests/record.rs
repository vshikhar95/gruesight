//! The record of who played (`player_sessions` and the rows beside it), read from the database.

mod common;

use common::*;
use rusqlite::Connection;
use serde_json::Value;
use std::path::Path;

fn db(run: &str) -> (Connection, String) {
    let id = std::fs::read_to_string(Path::new(run).join("run.id")).unwrap();
    let ws = Path::new(run).parent().unwrap();
    (
        Connection::open(ws.join("gruesight.db")).unwrap(),
        id.trim().to_owned(),
    )
}

fn rows(run: &str, sql: &str) -> Vec<Vec<String>> {
    let (c, id) = db(run);
    let mut q = c.prepare(sql).unwrap();
    let n = q.column_count();
    q.query_map([id], |r| {
        (0..n)
            .map(|i| r.get::<_, String>(i))
            .collect::<Result<Vec<_>, _>>()
    })
    .unwrap()
    .map(Result::unwrap)
    .collect()
}

const SESSIONS: &str =
    "SELECT cast(n AS TEXT), kind, identity_json FROM player_sessions WHERE run_id = ?1 ORDER BY n";
const STEPS: &str = "SELECT cast(seq AS TEXT), cast(session AS TEXT) FROM step_sessions WHERE run_id = ?1 ORDER BY seq";
const REFUSED: &str = "SELECT cast(session AS TEXT), cast(after_seq AS TEXT), text FROM refused_calls WHERE run_id = ?1 ORDER BY id";

#[test]
fn one_shot_calls_share_a_session_until_the_caller_changes_and_refusals_are_kept() {
    let g = game_with_toml("record_act", &[], "");
    let run = new_run(&g, &[]);
    ok(&["act", &run, "hold", "right", "5"]);
    ok(&["act", &run, "hold", "right", "5"]);
    ok(&["act", "--as", "person", &run, "hold", "right", "5"]);
    ok(&[
        "act",
        "--as",
        "model:some/model",
        &run,
        "hold",
        "right",
        "5",
    ]);
    err(&["act", &run, "dance"]);

    let s = rows(&run, SESSIONS);
    let kinds: Vec<&str> = s.iter().map(|r| r[1].as_str()).collect();
    assert_eq!(kinds, ["unknown", "person", "model", "unknown"]);
    let third: Value = serde_json::from_str(&s[2][2]).unwrap();
    assert_eq!(third["model"]["asked"], "some/model");
    assert_eq!(third["source"], "declared");
    assert!(
        !s.iter().any(|r| r[2].contains(g.to_str().unwrap())),
        "an identity holds no path"
    );
    assert_eq!(
        rows(&run, STEPS),
        [["1", "1"], ["2", "1"], ["3", "2"], ["4", "3"]]
    );
    assert_eq!(rows(&run, REFUSED), [["4", "4", "dance"]]);

    // a fork keeps who made the steps it inherits, and none of the later sessions
    let at = rows(
        &run,
        "SELECT cast(tick_after AS TEXT) FROM steps WHERE run_id = ?1 AND seq = 3",
    )[0][0]
        .clone();
    let child = run_of(&ok(&["fork", &run, "--at", &at]));
    assert_eq!(rows(&child, SESSIONS).len(), 2);
    assert_eq!(rows(&child, STEPS), [["1", "1"], ["2", "1"], ["3", "2"]]);

    // rows are only ever added
    let (c, _) = db(&run);
    assert!(c.execute("DELETE FROM player_sessions", []).is_err());
    assert!(
        c.execute("UPDATE step_sessions SET session = 1", [])
            .is_err()
    );
}

#[test]
fn a_session_command_records_one_session_and_its_refused_line() {
    let g = game_with_toml("record_session", &[], "");
    let out = pt_stdin(
        &["session", "--as", "script", g.to_str().unwrap()],
        "hold right 5\ndance\nhold right 5\n",
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let run = run_of(&String::from_utf8_lossy(&out.stdout));
    let s = rows(&run, SESSIONS);
    assert_eq!((s.len(), s[0][1].as_str()), (1, "script"));
    assert_eq!(rows(&run, STEPS), [["1", "1"], ["2", "1"]]);
    assert_eq!(rows(&run, REFUSED), [["1", "1", "dance"]]);
}

#[test]
fn an_export_says_who_played_and_keeps_the_run_files_as_they_were() {
    let g = game_with_toml("record_export", &[], "");
    let run = new_run(&g, &[]);
    ok(&["act", "--as", "person", &run, "hold", "right", "5"]);
    err(&["act", &run, "dance"]);
    let out = tempfile::tempdir().unwrap();
    let export = |name: &str| {
        let dir = out.path().join(name);
        let ws = Path::new(&run).parent().unwrap().to_str().unwrap();
        let o = pt_env(
            &["export", &run, dir.to_str().unwrap()],
            &[("GRUESIGHT_WORKSPACE", ws)],
            "",
        );
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        (dir, String::from_utf8(o.stdout).unwrap().trim().to_owned())
    };
    let (a, sha) = export("a");
    let (b, _) = export("b");
    let manifest: Value =
        serde_json::from_str(&std::fs::read_to_string(a.join("export.json")).unwrap()).unwrap();
    assert_eq!(
        (manifest["format"].as_u64(), manifest["run_sha256"].as_str()),
        (Some(2), Some(sha.as_str()))
    );
    for f in manifest["files"].as_array().unwrap() {
        let name = f["name"].as_str().unwrap();
        assert_eq!(
            std::fs::read(a.join(name)).unwrap(),
            std::fs::read(b.join(name)).unwrap(),
            "{name}"
        );
    }
    assert_eq!(manifest["files"].as_array().unwrap().len(), 11);
    let sessions = jsonl(&a.join("sessions.jsonl"));
    assert_eq!(sessions[0]["kind"], "person");
    let calls = jsonl(&a.join("calls.jsonl"));
    assert_eq!(
        (calls[0]["type"].as_str(), calls[0]["session"].as_u64()),
        (Some("step"), Some(1))
    );
    assert_eq!(calls[1]["text"], "dance");
    assert!(jsonl(&a.join("observations.jsonl")).len() >= 2);
}

#[test]
fn an_export_has_the_notes_written_from_the_run() {
    let g = game_with_toml("record_notes", &[], "");
    let run = new_run(&g, &[]);
    ok(&["act", &run, "hold", "right", "5"]);
    let nb = g.join("runs/notebook.jsonl");
    ok(&[
        "save-note",
        "--run",
        &run,
        "--notebook",
        nb.to_str().unwrap(),
        "the pit is at 12",
    ]);
    let out = tempfile::tempdir().unwrap();
    let dir = out.path().join("e");
    let ws = Path::new(&run).parent().unwrap().to_str().unwrap();
    let o = pt_env(
        &["export", &run, dir.to_str().unwrap()],
        &[("GRUESIGHT_WORKSPACE", ws)],
        "",
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let notes = jsonl(&dir.join("notes.jsonl"));
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0]["fact"], "the pit is at 12");
    assert!(notes[0].get("created").is_none());
}

#[test]
fn a_step_on_a_closed_run_is_kept_and_asking_to_see_more_is_another_session() {
    let g = game_with_toml("record_closed", &[], "");
    let run = new_run(&g, &[]);
    ok(&["act", &run, "hold", "right", "5"]);
    ok(&["act", "--strict", &run, "hold", "right", "5"]);
    assert_eq!(rows(&run, SESSIONS).len(), 2);
    ok(&["close", "--reason", "quit", &run]);
    err(&["act", &run, "hold", "right", "9"]);
    let refused = rows(&run, REFUSED);
    assert_eq!(refused.len(), 1);
    assert_eq!(refused[0][2], "hold right 9");
}
