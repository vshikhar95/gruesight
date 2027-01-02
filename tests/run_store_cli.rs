//! `run-counts` and `export` through the binary, on a database filled by hand (no daemon yet).

use rusqlite::Connection;
use sha2::{Digest, Sha256};
use std::path::Path;
use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_gruesight");
const HEADER: &str = r#"{"protocol":"gruesight/1","game":"g","game_version":"1","git":null,"seed":7,"start":"s","settings":{},"tick_rate":60,"screen":{"w":1,"h":1},"mode":"assisted","hash_interval":30,"created":"2026-11-30T10:00:00Z"}"#;
const CLOSED: &str = "0000000000000000000000000000000a";
const OPEN: &str = "0000000000000000000000000000000b";

fn cli(ws: &Path, args: &[&str]) -> Output {
    Command::new(BIN)
        .args(args)
        .env("GRUESIGHT_WORKSPACE", ws)
        .output()
        .unwrap()
}

fn workspace() -> tempfile::TempDir {
    let ws = tempfile::tempdir().unwrap();
    assert!(cli(ws.path(), &["workspace", "init"]).status.success());
    let c = Connection::open(ws.path().join("gruesight.db")).unwrap();
    c.execute_batch(&format!(
        "INSERT INTO games VALUES ('g', 'G'); INSERT INTO game_builds VALUES ('b', 'g', '{{}}');
         INSERT INTO runs (id, build_id, header_json, clock, transport, step_grain, step_budget)
           VALUES ('{CLOSED}', 'b', '{HEADER}', 'stepped', 'mcp', 'call', NULL), ('{OPEN}', 'b', '{HEADER}', 'stepped', 'cli', 'call', NULL);
         INSERT INTO steps (run_id, seq, action, tick_before, tick_after, dropped_inputs) VALUES ('{CLOSED}', 1, 'tap right', 0, 4, 0), ('{CLOSED}', 2, 'wait 3', 4, 7, 0);
         INSERT INTO inputs VALUES ('{CLOSED}', 0, 4, '[\"right\"]', 1), ('{CLOSED}', 4, 3, '[]', 2);
         INSERT INTO events (run_id, tick, ordinal, kind, standard_kind, data_json) VALUES ('{CLOSED}', 4, 0, 'fall', 'fail', '{{}}');
         INSERT INTO hashes VALUES ('{CLOSED}', 0, 'h0'), ('{CLOSED}', 7, 'h7');
         UPDATE runs SET head_seq = 2, tick = 7, closed = 1, end_reason = 'step_budget' WHERE id = '{CLOSED}';"
    ))
    .unwrap();
    ws
}

#[test]
fn run_counts_and_export_agree_through_the_binary() {
    let ws = workspace();
    let out = cli(ws.path(), &["run-counts", CLOSED, "--json"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let counts: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(counts["steps"], 2);
    assert_eq!(counts["ticks"], 7);
    assert_eq!(counts["deaths"], 1);
    assert_eq!(counts["first_death_step"], 1);
    assert_eq!(counts["end_reason"], "step_budget");
    assert_eq!(counts["transport"], "mcp");
    assert_eq!(
        counts["episodes"][0],
        serde_json::json!({"steps": 1, "ticks": 4, "end": "terminated", "outcome": "death"})
    );
    assert_eq!(
        counts["episodes"][1],
        serde_json::json!({"steps": 1, "ticks": 3, "end": "truncated", "outcome": null})
    );
    assert!(counts.get("measures").is_none());

    let target = tempfile::tempdir().unwrap();
    let dir = target.path().join("export");
    let out = cli(ws.path(), &["export", CLOSED, dir.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let printed = String::from_utf8(out.stdout).unwrap().trim().to_string();
    assert_eq!(printed, counts["run_sha256"].as_str().unwrap());

    // The documented rule, recomputed here independently from the written files.
    let mut h = Sha256::new();
    for name in [
        "header.json",
        "inputs.jsonl",
        "trace.jsonl",
        "hashes.jsonl",
        "steps.jsonl",
    ] {
        let bytes = std::fs::read(dir.join(name)).unwrap();
        h.update(format!("{name}\n{}\n", bytes.len()).as_bytes());
        h.update(&bytes);
    }
    assert_eq!(
        h.finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>(),
        printed
    );
}

#[test]
fn export_of_an_open_run_warns_that_the_sha_is_not_final() {
    let ws = workspace();
    let target = tempfile::tempdir().unwrap();
    let out = cli(
        ws.path(),
        &["export", OPEN, target.path().join("open").to_str().unwrap()],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8(out.stdout).unwrap().trim().len(), 64);
    let warn = String::from_utf8_lossy(&out.stderr);
    assert!(
        warn.contains("still open") && warn.contains("not final"),
        "{warn}"
    );
    // A closed run exports silently.
    let out = cli(
        ws.path(),
        &[
            "export",
            CLOSED,
            target.path().join("closed").to_str().unwrap(),
        ],
    );
    assert!(
        out.status.success() && out.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn run_counts_and_export_refuse_what_they_must() {
    let ws = workspace();
    let out = cli(ws.path(), &["run-counts", OPEN, "--json"]);
    assert_eq!(
        out.status.code(),
        Some(3),
        "a run that is still open has its own exit status"
    );
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("still open"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = cli(ws.path(), &["run-counts", &"0".repeat(32)]);
    assert_eq!(out.status.code(), Some(1), "any other failure exits 1");
    assert!(String::from_utf8_lossy(&out.stderr).contains("no such run"));

    let repo = tempfile::tempdir().unwrap();
    std::fs::create_dir(repo.path().join(".git")).unwrap();
    std::fs::write(repo.path().join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    let out = cli(
        ws.path(),
        &["export", CLOSED, repo.path().join("out").to_str().unwrap()],
    );
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("git work tree"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!repo.path().join("out").exists());

    // No workspace database: nothing is created.
    let empty = tempfile::tempdir().unwrap();
    let out = cli(empty.path(), &["run-counts", CLOSED]);
    assert!(!out.status.success());
    assert!(!empty.path().join("gruesight.db").exists());
}

/// A player-role command that meets a foreign database says so without the database's path or the operator's advice (a role reads the full error chain).
#[test]
fn a_foreign_database_refusal_shows_a_player_no_path_and_no_advice() {
    let ws = tempfile::tempdir().unwrap();
    let c = Connection::open(ws.path().join("gruesight.db")).unwrap();
    c.pragma_update(None, "application_id", 12345).unwrap();
    drop(c);
    let o = Command::new(BIN)
        .args(["run-counts", CLOSED])
        .env("GRUESIGHT_WORKSPACE", ws.path())
        .env("GRUESIGHT_ROLE", "player")
        .output()
        .unwrap();
    assert!(!o.status.success());
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(
        text.contains("not a Gruesight workspace database"),
        "{text}"
    );
    assert!(
        !text.contains(ws.path().to_str().unwrap())
            && !text.contains("gruesight.db")
            && !text.contains("GRUESIGHT_WORKSPACE"),
        "{text}"
    );
}

/// What version 4 added, dropped so that the database passes for an older one.
const DROP_V4: &str = "DROP TABLE skill_calls; DROP TABLE refused_calls; DROP TABLE step_sessions; DROP TABLE session_ends; DROP TABLE player_sessions; DROP TABLE texts;";

/// A workspace of the version before: refused with the command that updates it, updated once, with the old file kept.
#[test]
fn an_older_workspace_is_migrated_by_command_only() {
    let ws = workspace();
    let db = ws.path().join("gruesight.db");
    // this build's database under the older number is enough here: the store's unit tests migrate the real old schemas
    Connection::open(&db)
        .unwrap()
        .execute_batch(&format!("{DROP_V4} PRAGMA user_version = 2; INSERT INTO experiments VALUES ('g/e', 'm', 'p', NULL, 'c', 1)"))
        .unwrap();
    let err = |o: &Output| String::from_utf8_lossy(&o.stderr).into_owned();
    let out = cli(ws.path(), &["run-counts", CLOSED, "--json"]);
    assert!(
        !out.status.success() && err(&out).contains("workspace migrate"),
        "{}",
        err(&out)
    );
    let out = cli(ws.path(), &["workspace", "migrate"]);
    assert!(
        !out.status.success() && err(&out).contains("not sealed: g/e"),
        "{}",
        err(&out)
    );
    assert_eq!(
        Connection::open(&db)
            .unwrap()
            .query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        2,
        "a refusal changes nothing"
    );
    let out = cli(ws.path(), &["workspace", "migrate", "--allow-unsealed"]);
    assert!(out.status.success(), "{}", err(&out));
    let old = Connection::open(ws.path().join("gruesight.v2.db")).unwrap();
    assert_eq!(
        old.query_row("SELECT count(*) FROM steps", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        2
    );
    assert!(
        cli(ws.path(), &["run-counts", CLOSED, "--json"])
            .status
            .success()
    );
    let out = cli(ws.path(), &["workspace", "migrate"]);
    assert!(String::from_utf8_lossy(&out.stdout).contains("already up to date"));
}

#[test]
fn workspace_migrate_works_without_experiment_tables() {
    let ws = workspace();
    let db = ws.path().join("gruesight.db");
    Connection::open(&db)
        .unwrap()
        .execute_batch(&format!(
            "{DROP_V4} DROP TABLE seal_events; DROP TABLE experiment_runs; DROP TABLE experiments; PRAGMA user_version = 2;"
        ))
        .unwrap();
    let out = cli(ws.path(), &["workspace", "migrate"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(ws.path().join("gruesight.v2.db").is_file());
    assert!(
        cli(ws.path(), &["run-counts", CLOSED, "--json"])
            .status
            .success()
    );
}

#[test]
fn config_check_validates_and_prints_effective_store_defaults() {
    let dir = tempfile::tempdir().unwrap();
    let minimal = dir.path().join("minimal.toml");
    std::fs::write(&minimal, "preset = \"read\"\n").unwrap();

    let out = Command::new(BIN)
        .args(["config", "check", minimal.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let plain = String::from_utf8(out.stdout).unwrap();
    assert!(
        plain.starts_with("ok: ") && plain.contains("sha256 "),
        "{plain}"
    );

    let out = Command::new(BIN)
        .args(["config", "check", minimal.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let mut top_keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
    top_keys.sort();
    assert_eq!(top_keys, ["config_sha256", "store"]);
    let mut store_keys: Vec<&str> = v["store"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    store_keys.sort();
    assert_eq!(
        store_keys,
        [
            "budget_shown",
            "claims_told",
            "continue_until_budget",
            "goal",
            "goal_text",
            "history_steps",
            "lose",
            "max_resumes",
            "note_limit",
            "rebuild_secs",
            "sees",
            "step_budget",
            "step_deadline_secs",
            "tick_budget",
            "told_placement",
            "transport",
            "turn_cap",
            "why",
        ]
    );
    let sha = v["config_sha256"].as_str().unwrap();
    assert_eq!(sha.len(), 64);
    assert!(plain.contains(&sha[..12]), "{plain} vs {sha}");
    assert_eq!(v["store"]["note_limit"], 500);
    assert_eq!(v["store"]["budget_shown"], "hidden");
    assert_eq!(v["store"]["claims_told"], false);
    assert_eq!(v["store"]["step_deadline_secs"], 300);
    assert_eq!(v["store"]["rebuild_secs"], 600);
    assert_eq!(v["store"]["continue_until_budget"], true);
    assert_eq!(v["store"]["max_resumes"], 5);
    assert_eq!(v["store"]["told_placement"], "help");
    assert_eq!(v["store"]["why"], false);
    assert_eq!(v["store"]["sees"], "text");
    assert!(v["store"]["transport"].is_null());

    // Fork-compatible config: `goal_text` without `goal` is accepted (parent supplies `goal`).
    let fork_cfg = dir.path().join("fork.toml");
    std::fs::write(&fork_cfg, "[store]\ngoal_text = \"Reach level 2\"\n").unwrap();
    let out = Command::new(BIN)
        .args(["config", "check", fork_cfg.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    // Lexicon + goal + goal_text is accepted.
    let lex_ok = dir.path().join("lex_ok.toml");
    std::fs::write(
        &lex_ok,
        "[lexicon]\nfile = \"lex.toml\"\n[store]\ngoal = \"win\"\ngoal_text = \"Win the match\"\n",
    )
    .unwrap();
    let out = Command::new(BIN)
        .args(["config", "check", lex_ok.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    // Player role cannot inspect config files (would expose hidden step_budget).
    let out = Command::new(BIN)
        .args(["config", "check", minimal.to_str().unwrap(), "--json"])
        .env("GRUESIGHT_ROLE", "player")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));

    let custom = dir.path().join("custom.toml");
    std::fs::write(
        &custom,
        "facts = [\"experience\"]\n[store]\nnote_limit = 800\nbudget_shown = \"every_step\"\ncontinue_until_budget = false\nstep_budget = 25\n",
    )
    .unwrap();
    let out = Command::new(BIN)
        .args(["config", "check", custom.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["store"]["note_limit"], 800);
    assert_eq!(v["store"]["budget_shown"], "every_step");
    assert_eq!(v["store"]["continue_until_budget"], false);
    assert_eq!(v["store"]["step_budget"], 25);

    for (name, body, needle) in [
        ("bad_preset.toml", "preset = \"nope\"\n", "unknown preset"),
        ("bad_facts.toml", "facts = [\"bogus\"]\n", "facts"),
        (
            "strict_with_told.toml",
            "strict = true\nfacts = [\"told\"]\n",
            "strict",
        ),
        (
            "lexicon_without_goal_text.toml",
            "[lexicon]\nfile = \"lex.toml\"\n[store]\ngoal = \"win\"\n",
            "goal_text",
        ),
        ("bad_store.toml", "[store]\nnote_limit = 0\n", "at least 1"),
        ("unknown.toml", "not_a_key = 1\n", "unknown field"),
    ] {
        let p = dir.path().join(name);
        std::fs::write(&p, body).unwrap();
        let out = Command::new(BIN)
            .args(["config", "check", p.to_str().unwrap(), "--json"])
            .output()
            .unwrap();
        assert!(!out.status.success(), "{name} should fail");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains(needle), "{name}: {err}");
    }
}

#[test]
fn version_command_reports_version_and_schema_identity() {
    let sha_out = Command::new(BIN).args(["schema-sha"]).output().unwrap();
    assert!(sha_out.status.success());
    let expected_schema_sha = String::from_utf8(sha_out.stdout)
        .unwrap()
        .trim()
        .to_string();

    let plain = Command::new(BIN).args(["version"]).output().unwrap();
    assert!(plain.status.success());
    let plain_text = String::from_utf8(plain.stdout).unwrap();
    assert!(
        plain_text.starts_with(&format!("gruesight {}", env!("CARGO_PKG_VERSION"))),
        "{plain_text}"
    );

    let out = Command::new(BIN)
        .args(["version", "--json"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let ws = tempfile::tempdir().unwrap();
    assert!(cli(ws.path(), &["workspace", "init"]).status.success());
    let expected_schema_version = Connection::open(ws.path().join("gruesight.db"))
        .unwrap()
        .query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
        .unwrap();

    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let mut keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort();
    assert_eq!(
        keys,
        ["core_sha", "schema_sha", "schema_version", "version"]
    );
    assert_eq!(v["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(v["schema_version"], expected_schema_version);
    assert_eq!(v["schema_sha"], expected_schema_sha);
    assert!(v["core_sha"].is_string() || v["core_sha"].is_null());
}
