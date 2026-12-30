//! The per-game notebook: `playtrace save-note`, `replace-note` and `list-notes`, the provenance filter,
//! `--notes`, the autoplay snapshots and their replay contract.

use serde_json::Value;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_playtrace");

fn setup(name: &str, adapter_flags: &[&str], planner_flags: &[&str]) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let cmd = |script: &str, flags: &[&str]| {
        let mut v = vec![
            format!("{:?}", "python3"),
            format!("{:?}", tests.join(script).to_str().unwrap()),
        ];
        v.extend(flags.iter().map(|f| format!("{f:?}")));
        v.join(", ")
    };
    let toml = format!(
        "adapter = [{}]\nhash_interval = 30\n\n[policies.mock]\ncmd = [{}]\n\n[planners.mock]\ncmd = [{}]\n",
        cmd("mock_adapter.py", adapter_flags),
        cmd("mock_policy.py", &["--record"]),
        cmd("mock_planner.py", planner_flags),
    );
    fs::write(dir.join("playtrace.toml"), toml).unwrap();
    dir
}

fn pt(args: &[&str]) -> Output {
    Command::new(BIN).args(args).output().unwrap()
}

fn ok(args: &[&str]) -> String {
    let o = pt(args);
    assert!(
        o.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn run_of(stdout: &str) -> String {
    stdout
        .lines()
        .find_map(|l| l.strip_prefix("run "))
        .unwrap()
        .to_string()
}

fn lines(p: &Path) -> Vec<Value> {
    fs::read_to_string(p)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

/// A run with flights: a tap and a hold, so claims have something to be checked against.
fn played(g: &Path, extra: &[&str]) -> String {
    let mut a = vec!["new", g.to_str().unwrap(), "--start", "level1"];
    a.extend(extra);
    let run = run_of(&ok(&a));
    ok(&[
        "act",
        &run,
        "hold jump 1; wait 20; hold right jump 3; wait 30",
    ]);
    run
}

/// The game's own notebook. A run without memory settings writes notes only into a notebook it is given.
fn game_nb(run: &str) -> String {
    Path::new(run)
        .parent()
        .unwrap()
        .join("notebook.jsonl")
        .to_str()
        .unwrap()
        .to_string()
}

fn append(p: &Path, e: &Value) {
    use std::io::Write;
    writeln!(
        fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(p)
            .unwrap(),
        "{e}"
    )
    .unwrap();
}

/// A note as an older build wrote it, with a claim about `tap_rise`.
fn old_note(run: &str, id: &str, fact: &str, tenths: i64) {
    let evidence = serde_json::json!([{"run": Path::new(run).file_name().unwrap().to_str().unwrap(), "tick": 54, "event_ids": []}]);
    append(
        Path::new(&game_nb(run)),
        &serde_json::json!({"id": id, "fact": fact, "evidence": evidence, "by": "agent", "created": "2026-11-28T15:59:13Z", "build": null,
        "writer": {"mode": "blind", "strict": false, "facts": ["experience"]}, "claim": {"key": "tap_rise", "tenths": tenths}}),
    );
}

/// Notes are off in a run that was not started with them, for a player at a shell as for the tools.
#[test]
fn a_default_run_takes_no_notes() {
    let g = setup("nb_default_off", &[], &[]);
    let run = played(&g, &[]);
    for role in ["", "player"] {
        let o = Command::new(BIN)
            .args(["save-note", "--run", &run, "pit at 12"])
            .env("PLAYTRACE_ROLE", role)
            .output()
            .unwrap();
        assert!(
            !o.status.success()
                && String::from_utf8_lossy(&o.stderr).contains("notes are off in this run"),
            "{}",
            String::from_utf8_lossy(&o.stderr)
        );
    }
    assert!(!g.join("runs/notebook.jsonl").exists());
}

#[test]
fn a_note_is_plain_text_in_and_a_whole_entry_out() {
    let g = setup("nb_basic", &["--flights"], &[]);
    let run = played(&g, &[]);
    let echo = ok(&[
        "save-note",
        "--run",
        &run,
        "--notebook",
        &game_nb(&run),
        "a tap rises about a tile and a half",
    ]);
    assert!(
        echo.starts_with("noted ") && echo.contains("[unchecked]"),
        "{echo}"
    );
    let file = g.join("runs/notebook.jsonl");
    let e = &lines(&file)[0];
    assert_eq!(e["fact"], "a tap rises about a tile and a half");
    assert_eq!(e["by"], "agent");
    assert_eq!(e["id"].as_str().unwrap().len(), 8);
    assert_eq!(
        e["writer"],
        serde_json::json!({"mode": "blind", "strict": false, "facts": ["experience"]})
    );
    let ev = &e["evidence"][0];
    assert_eq!(
        ev["run"],
        Path::new(&run).file_name().unwrap().to_str().unwrap()
    );
    assert_eq!(ev["tick"], 54, "the run's last tick");
    let ids: Vec<&str> = ev["event_ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i.as_str().unwrap())
        .collect();
    assert!(
        !ids.is_empty() && ids.iter().all(|i| i.matches(':').count() == 2),
        "{ids:?}"
    );
    assert!(e["created"].is_string() && e.get("replaces").is_none() && e.get("claim").is_none());
    // the same note at the same tick is a no-op
    assert!(
        ok(&[
            "save-note",
            "--run",
            &run,
            "--notebook",
            &game_nb(&run),
            "a tap rises about a tile and a half"
        ])
        .starts_with("already noted")
    );
    assert_eq!(lines(&file).len(), 1);

    // curation: the latest entry wins and `list-notes --all` keeps the history
    let id = e["id"].as_str().unwrap().to_string();
    ok(&[
        "replace-note",
        "--run",
        &run,
        "--notebook",
        &game_nb(&run),
        &id,
        "a tap rises 1.5 tiles",
    ]);
    let listed = ok(&["list-notes", "--game", g.to_str().unwrap()]);
    assert!(
        listed.contains("a tap rises 1.5 tiles") && !listed.contains("a tile and a half"),
        "{listed}"
    );
    let all = ok(&["list-notes", "--game", g.to_str().unwrap(), "--all"]);
    assert!(all.contains("a tile and a half"), "{all}");
    // an older notebook may hold a withdrawal: it still hides the note it names
    let new_id = lines(&file)[1]["id"].as_str().unwrap().to_string();
    let mut gone = lines(&file)[1].clone();
    gone["id"] = "0123abcd".into();
    gone["fact"] = "".into();
    gone["replaces"] = new_id.into();
    gone["retracted"] = true.into();
    append(&file, &gone);
    let listed = ok(&["list-notes", "--game", g.to_str().unwrap()]);
    assert!(listed.starts_with("0 of 3 entries"), "{listed}");
    assert!(ok(&["list-notes", "--game", g.to_str().unwrap(), "--all"]).contains("(retracted)"));
    // a note on an unknown id is refused
    assert!(
        !pt(&[
            "replace-note",
            "--run",
            &run,
            "--notebook",
            &game_nb(&run),
            "deadbeef",
            "x"
        ])
        .status
        .success()
    );
    // `--by human` is recorded
    ok(&[
        "save-note",
        "--run",
        &run,
        "--notebook",
        &game_nb(&run),
        "--by",
        "human",
        "written by hand",
    ]);
    assert_eq!(lines(&file).last().unwrap()["by"], "human");
}

#[test]
fn the_claims_of_older_notes_are_still_checked_against_the_evidence_run() {
    let g = setup("nb_claims", &["--flights"], &[]);
    let run = played(&g, &[]);
    // the mock's flights rise 1.5 tiles whatever the hold; claims are no longer written, but the notes that have one are still checked
    old_note(&run, "aaaaaaaa", "a tap rises 1.5 tiles", 15);
    old_note(&run, "bbbbbbbb", "a tap rises 3 tiles", 30);
    let o = pt(&["save-note", "--run", &run, "--claim", "tap_rise=1.5", "x"]);
    assert!(
        !o.status.success() && String::from_utf8_lossy(&o.stderr).contains("--claim"),
        "no such option any more"
    );
    // `list-notes --check` verifies and reports; a missing evidence run is "missing", not contradicted
    let checked = pt(&["list-notes", "--game", g.to_str().unwrap(), "--check"]);
    let (out, err) = (
        String::from_utf8_lossy(&checked.stdout),
        String::from_utf8_lossy(&checked.stderr),
    );
    assert!(
        out.contains("[checked: ok]")
            && out.contains("[contradicted: saw 1.5]")
            && err.contains("1 contradicted"),
        "{out} {err}"
    );
    fs::remove_dir_all(&run).unwrap();
    let out = ok(&["list-notes", "--game", g.to_str().unwrap(), "--check"]);
    assert!(
        out.contains("is missing") && !out.contains("contradicted"),
        "{out}"
    );
}

#[test]
fn appends_from_many_processes_stay_whole_lines_and_a_torn_tail_is_isolated() {
    let g = setup("nb_flock", &["--flights"], &[]);
    let run = played(&g, &[]);
    let children: Vec<_> = (0..8)
        .map(|i| {
            Command::new(BIN)
                .args([
                    "save-note",
                    "--run",
                    &run,
                    "--notebook",
                    &game_nb(&run),
                    &format!("note number {i} {}", "x".repeat(300)),
                ])
                .spawn()
                .unwrap()
        })
        .collect();
    for mut c in children {
        assert!(c.wait().unwrap().success());
    }
    let nb = g.join("runs/notebook.jsonl");
    let es = lines(&nb); // every line parses
    assert_eq!(es.len(), 8);
    let mut ids: Vec<&str> = es.iter().map(|e| e["id"].as_str().unwrap()).collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 8);
    // a writer died mid-line: the next append starts on a fresh line, the reader skips the torn one
    fs::OpenOptions::new()
        .append(true)
        .open(&nb)
        .unwrap()
        .write_all(b"{\"id\":\"torn")
        .unwrap();
    ok(&[
        "save-note",
        "--run",
        &run,
        "--notebook",
        &game_nb(&run),
        "after the tear",
    ]);
    let o = pt(&["list-notes", "--game", g.to_str().unwrap()]);
    assert!(String::from_utf8_lossy(&o.stdout).contains("after the tear"));
    assert!(
        !String::from_utf8_lossy(&o.stderr).contains("unreadable"),
        "the file is written from the database again: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    let kept: Vec<_> = fs::read_dir(g.join("runs"))
        .unwrap()
        .flatten()
        .filter(|f| {
            f.file_name()
                .to_string_lossy()
                .starts_with("notebook.jsonl.unclean-")
        })
        .collect();
    assert!(
        kept.len() == 1
            && fs::read(kept[0].path())
                .unwrap()
                .ends_with(b"{\"id\":\"torn"),
        "the file as it was is kept"
    );
    // the line cap
    assert!(
        !pt(&[
            "save-note",
            "--run",
            &run,
            "--notebook",
            &game_nb(&run),
            &"y".repeat(3000)
        ])
        .status
        .success()
    );
}

#[test]
fn the_database_is_the_source_and_the_file_follows_it() {
    let g = setup("nb_db", &["--flights"], &[]);
    let run = played(&g, &[]);
    let nb = g.join("runs/notebook.jsonl");
    let f = nb.to_str().unwrap();
    let stored = || {
        let c = rusqlite::Connection::open(g.join("runs/playtrace.db")).unwrap();
        let v: Vec<(i64, String)> = c.prepare("SELECT generation, entry_json FROM notebook_entries WHERE name = 'notebook.jsonl' ORDER BY generation, seq").unwrap().query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(Result::unwrap).collect();
        v
    };
    let file = |gen_: i64| {
        stored()
            .into_iter()
            .filter(|e| e.0 == gen_)
            .map(|e| e.1 + "\n")
            .collect::<String>()
    };
    ok(&[
        "save-note",
        "--run",
        &run,
        "--notebook",
        &game_nb(&run),
        "one",
    ]);
    ok(&[
        "save-note",
        "--run",
        &run,
        "--notebook",
        &game_nb(&run),
        "two",
    ]);
    let two = fs::read_to_string(&nb).unwrap();
    assert_eq!(file(0), two);
    // a crash between the commit and the file: the next note writes what is missing
    fs::write(&nb, &two[..two.find('\n').unwrap() + 5]).unwrap();
    ok(&[
        "save-note",
        "--run",
        &run,
        "--notebook",
        &game_nb(&run),
        "three",
    ]);
    let three = fs::read_to_string(&nb).unwrap();
    assert!(three.starts_with(&two) && lines(&nb).len() == 3 && file(0) == three);
    // an entry somebody appended to the file alone is taken in; a changed line is refused and left as it is
    fs::write(
        &nb,
        format!(
            "{three}{}\n",
            three
                .lines()
                .next()
                .unwrap()
                .replacen("\"id\":\"", "\"id\":\"x", 1)
        ),
    )
    .unwrap();
    assert!(ok(&["notebook", "import", f]).contains(": 4 notes"));
    let four = fs::read_to_string(&nb).unwrap();
    assert_eq!(file(0), four);
    let edited = four.replace("two", "2");
    fs::write(&nb, &edited).unwrap();
    let o = pt(&[
        "save-note",
        "--run",
        &run,
        "--notebook",
        &game_nb(&run),
        "four",
    ]);
    assert!(
        !o.status.success()
            && String::from_utf8_lossy(&o.stderr).contains("changed outside playtrace"),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert_eq!(fs::read_to_string(&nb).unwrap(), edited);
    fs::write(&nb, &four).unwrap();
    // started again: the old notes stay in the database, and a ledger's sha of them still holds
    let sha = |t: &str| {
        use sha2::Digest;
        sha2::Sha256::digest(t.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    };
    assert!(ok(&["notebook", "restart", f]).contains("generation 1"));
    assert!(ok(&["notebook", "restart", f]).contains("already empty"));
    assert_eq!(
        (fs::read_to_string(&nb).unwrap(), file(1)),
        (String::new(), four.clone())
    );
    // a restart that stopped before it emptied the file: the old notes do not come back, by a second restart or by the next note
    fs::write(&nb, &four).unwrap();
    assert!(ok(&["notebook", "restart", f]).contains("already empty"));
    assert_eq!(
        (fs::read_to_string(&nb).unwrap(), file(0)),
        (String::new(), String::new())
    );
    fs::write(&nb, &four).unwrap();
    ok(&[
        "save-note",
        "--run",
        &run,
        "--notebook",
        &game_nb(&run),
        "one",
    ]);
    assert_eq!(
        (lines(&nb).len(), file(0)),
        (1, fs::read_to_string(&nb).unwrap())
    );
    assert!(
        ok(&[
            "notebook",
            "holds",
            f,
            "--entries",
            "2",
            "--sha256",
            &sha(&two)
        ])
        .contains("generation 1")
    );
    assert!(
        !pt(&[
            "notebook",
            "holds",
            f,
            "--entries",
            "1",
            "--sha256",
            &sha(&two)
        ])
        .status
        .success()
    );
    // an old file with a torn line is not stored
    let old = g.join("runs/old.jsonl");
    fs::write(&old, format!("{two}{{\"id\"")).unwrap();
    assert!(
        !pt(&["notebook", "import", old.to_str().unwrap()])
            .status
            .success()
    );
    assert!(
        stored().iter().all(|e| e.0 < 2) && fs::read_to_string(&old).unwrap().ends_with("{\"id\"")
    );
}

#[test]
fn blind_and_strict_readers_ignore_notes_written_under_told_or_by_a_human() {
    let g = setup("nb_prov", &["--flights", "--told"], &[]);
    let told_run = played(&g, &["--mode", "assisted"]); // told is on in assisted
    let blind_run = played(&g, &["--mode", "blind"]);
    ok(&[
        "save-note",
        "--run",
        &told_run,
        "--notebook",
        &game_nb(&told_run),
        "learned with the manual open",
    ]);
    ok(&[
        "save-note",
        "--run",
        &blind_run,
        "--notebook",
        &game_nb(&blind_run),
        "learned by trying",
    ]);
    ok(&[
        "save-note",
        "--run",
        &blind_run,
        "--notebook",
        &game_nb(&blind_run),
        "--by",
        "human",
        "from a person",
    ]);
    let gd = g.to_str().unwrap();
    let blind = ok(&["list-notes", "--game", gd, "--run", &blind_run]);
    assert!(
        blind.contains("learned by trying")
            && !blind.contains("manual open")
            && !blind.contains("from a person"),
        "{blind}"
    );
    let strict_run = played(&g, &["--mode", "assisted", "--strict"]);
    assert!(!ok(&["list-notes", "--game", gd, "--run", &strict_run]).contains("from a person"));
    let assisted = ok(&["list-notes", "--game", gd, "--run", &told_run]);
    assert!(
        assisted.contains("manual open") && assisted.contains("from a person"),
        "{assisted}"
    );
    // --notes on act shows what that run may read, below the observation, with a status tag; off by default
    let shown = ok(&["act", &blind_run, "--notes", "look"]);
    assert!(
        shown.contains("NOTES (yours, may be wrong) 1 of 1:")
            && shown.contains("[unchecked] learned by trying"),
        "{shown}"
    );
    assert!(!shown.contains("manual open"));
    assert!(!ok(&["act", &blind_run, "look"]).contains("NOTES"));
    // the note commands are in help only with --notes
    let help = ok(&["act", &blind_run, "--notes", "help"]);
    assert!(
        help.contains("playtrace list-notes --run <run-dir>") && !help.contains("save-note"),
        "this run takes no notes, so help offers none: {help}"
    );
    let writes = played(&g, &["--preset", "learn-free"]);
    let help = ok(&["act", &writes, "help"]);
    assert!(
        help.contains("playtrace save-note --run <run-dir>")
            && help.contains("playtrace replace-note")
            && help.contains("playtrace list-notes")
            && help.contains("any time during play"),
        "{help}"
    );
    assert!(!ok(&["act", &blind_run, "help"]).contains("-note"));
}

#[test]
fn notes_show_five_at_a_time_contradicted_last_and_arms_do_not_share_a_file() {
    let g = setup("nb_display", &["--flights"], &[]);
    let run = played(&g, &[]);
    old_note(&run, "aaaaaaaa", "wrong claim", 30);
    for i in 0..6 {
        ok(&[
            "save-note",
            "--run",
            &run,
            "--notebook",
            &game_nb(&run),
            &format!("fact {i}"),
        ]);
    }
    let shown = ok(&["act", &run, "--notes", "look"]);
    assert!(
        shown.contains("NOTES (yours, may be wrong) 5 of 7:"),
        "{shown}"
    );
    assert!(
        !shown.contains("wrong claim"),
        "the contradicted note ranks last and falls off: {shown}"
    );
    assert!(
        shown.contains("fact 5") && shown.contains("fact 1") && !shown.contains("fact 0"),
        "{shown}"
    );
    // an arm namespace is another file
    let arm = g.join("arm-a.jsonl");
    ok(&[
        "save-note",
        "--run",
        &run,
        "--notebook",
        arm.to_str().unwrap(),
        "arm A only",
    ]);
    assert_eq!(lines(&arm).len(), 1);
    assert!(!ok(&["list-notes", "--game", g.to_str().unwrap()]).contains("arm A only"));
    assert!(
        ok(&[
            "list-notes",
            "--game",
            g.to_str().unwrap(),
            "--notebook",
            arm.to_str().unwrap()
        ])
        .contains("arm A only")
    );
    assert!(
        ok(&[
            "act",
            &run,
            "--notes",
            "--notebook",
            arm.to_str().unwrap(),
            "look"
        ])
        .contains("NOTES (yours, may be wrong) 1 of 1:")
    );
}

#[test]
fn autoplay_reads_a_content_addressed_snapshot_and_the_export_rebuilds_the_notes() {
    let g = setup(
        "nb_autoplay",
        &["--flights"],
        &["--note", "the planner learned something", "--record"],
    );
    let gd = g.to_str().unwrap();
    let seed = played(&g, &[]);
    old_note(
        &seed,
        "aaaaaaaa",
        "full jumps look the same as taps here",
        15,
    );
    let a = ok(&[
        "autoplay",
        gd,
        "--start",
        "level1",
        "--policy",
        "mock",
        "--planner",
        "mock",
        "--notes=both",
        "--max-time",
        "2s",
    ]);
    let run = run_of(&a);
    let cfg: Value = serde_json::from_str(
        &fs::read_to_string(Path::new(&run).join("autoplay/config.json")).unwrap(),
    )
    .unwrap();
    let seg = &cfg["segments"][0];
    let sha = seg["notes_snapshot"]["sha256"].as_str().unwrap();
    assert_eq!(
        (seg["notes"].as_str(), seg["notes_snapshot"]["n"].as_u64()),
        (Some("both"), Some(1))
    );
    assert_eq!(seg["experience_renderer"], "experience-text/0");
    let snap = Path::new(&run).join(format!("autoplay/notes/{sha}.jsonl"));
    assert_eq!(fs::read_to_string(&snap).unwrap().lines().count(), 1);
    // every decision and goal names the snapshot it read
    let trace = lines(&Path::new(&run).join("trace.jsonl"));
    let tagged = |k: &str| {
        trace
            .iter()
            .filter(|e| e["kind"] == k)
            .all(|e| e["data"]["notes"] == serde_json::json!({"n": 1, "sha256": sha}))
    };
    assert!(tagged("decision") && tagged("goal"));
    // the planner may append at its own choice: it lands in the game notebook, not in this run's snapshot
    let nb = lines(&g.join("runs/notebook.jsonl"));
    assert!(
        nb.iter()
            .any(|e| e["fact"] == "the planner learned something" && e["by"] == "planner")
    );
    assert_eq!(fs::read_to_string(&snap).unwrap().lines().count(), 1);
    // the policy and planner inputs carry the NOTES block
    let pol = lines(&Path::new(&run).join("autoplay/policy-inputs.jsonl"));
    let block = pol[0]["notes"].as_str().unwrap();
    assert!(
        block.starts_with("NOTES (yours, may be wrong) 1 of 1:")
            && block.contains("[checked: ok] full jumps look the same"),
        "{block}"
    );
    let plan = lines(&Path::new(&run).join("autoplay/planner-inputs.jsonl"));
    assert_eq!(plan[0]["notes"].as_str().unwrap(), block);
    // export-imitation rebuilds the same policy input from the snapshot, never the live notebook
    let exp = Path::new(env!("CARGO_TARGET_TMPDIR")).join("nb_autoplay_export");
    ok(&["export-imitation", &run, "--out", exp.to_str().unwrap()]);
    let ex = lines(&exp.join("examples.jsonl"));
    assert_eq!(ex.len(), pol.len());
    for (l, r) in pol.iter().zip(&ex) {
        assert_eq!(l["observation"]["text"], r["observation"]["text"]);
    }
    // a fork copies the snapshots of the segments it keeps; replay never reads any of it
    let f = run_of(&ok(&["fork", &run, "--at", "60"]));
    assert!(
        Path::new(&f)
            .join(format!("autoplay/notes/{sha}.jsonl"))
            .is_file()
    );
    ok(&["replay", &f]);
    ok(&["replay", &run]);
    // a run whose snapshot is gone cannot be rebuilt: its examples are left out of the export
    fs::remove_file(&snap).unwrap();
    let out2 = ok(&[
        "export-imitation",
        &run,
        "--out",
        exp.join("b").to_str().unwrap(),
    ]);
    assert!(out2.starts_with("0 examples"), "{out2}");
    // notes are off by default: no NOTES block, no tag
    let b = ok(&[
        "autoplay",
        gd,
        "--start",
        "level1",
        "--policy",
        "mock",
        "--max-time",
        "1s",
    ]);
    let b = run_of(&b);
    assert!(
        lines(&Path::new(&b).join("autoplay/policy-inputs.jsonl"))
            .iter()
            .all(|i| i.get("notes").is_none())
    );
    assert!(
        lines(&Path::new(&b).join("trace.jsonl"))
            .iter()
            .all(|e| e["data"].get("notes").is_none())
    );
}

/// Names read from run files are never paths: a crafted sha or run id reads and writes nothing outside
/// `autoplay/notes` and the runs dir.
#[test]
fn crafted_snapshot_and_run_names_are_rejected() {
    let g = setup("nb_traversal", &["--flights"], &["--note", "n"]);
    let gd = g.to_str().unwrap();
    let run = run_of(&ok(&[
        "autoplay",
        gd,
        "--start",
        "level1",
        "--policy",
        "mock",
        "--max-time",
        "1s",
        "--notes=both",
    ]));
    let cfg_path = Path::new(&run).join("autoplay/config.json");
    let secret = g.join("secret.jsonl");
    fs::write(&secret, "{\"id\":\"x\"}\n").unwrap();
    // a tampered config names a snapshot outside autoplay/notes: fork copies nothing
    let mut cfg: Value = serde_json::from_str(&fs::read_to_string(&cfg_path).unwrap()).unwrap();
    cfg["segments"][0]["notes_snapshot"]["sha256"] = "../../../secret".into();
    fs::write(&cfg_path, serde_json::to_string(&cfg).unwrap()).unwrap();
    let f = run_of(&ok(&[
        "fork",
        &run,
        "--at",
        "30",
        "--out",
        &format!("{run}-evil"),
    ]));
    let notes = Path::new(&f).join("autoplay/notes");
    assert!(!notes.exists() || fs::read_dir(&notes).unwrap().count() == 0);
    assert!(
        !Path::new(&f).join("secret.jsonl").exists()
            && !Path::new(&f)
                .parent()
                .unwrap()
                .join("secret.jsonl")
                .exists()
    );
    // export: a decision naming a bad sha is left out, the file it points at is not read
    let trace = Path::new(&run).join("trace.jsonl");
    let t = fs::read_to_string(&trace)
        .unwrap()
        .replace(&cfg_sha(&run), "../../../secret");
    fs::write(&trace, t).unwrap();
    let out = ok(&[
        "export-imitation",
        &run,
        "--out",
        g.join("exp").to_str().unwrap(),
    ]);
    assert!(out.starts_with("0 examples"), "{out}");
    // an evidence run id with a separator is "not a run id": never joined into a path
    old_note(&run, "aaaaaaaa", "claimed", 15);
    let nb = g.join("runs/notebook.jsonl");
    let t = fs::read_to_string(&nb).unwrap();
    let id = Path::new(&run).file_name().unwrap().to_str().unwrap();
    fs::write(&nb, t.replace(id, "../../../etc")).unwrap();
    let o = ok(&["list-notes", "--game", gd, "--check"]);
    assert!(o.contains("is not a run id"), "{o}");
}

#[test]
fn a_strict_call_on_a_plain_run_reads_the_strict_notes() {
    let g = setup("nb_strict_call", &["--flights", "--told"], &[]);
    let run = played(&g, &["--mode", "assisted"]);
    ok(&[
        "save-note",
        "--run",
        &run,
        "--notebook",
        &game_nb(&run),
        "--by",
        "human",
        "from a person",
    ]);
    assert!(ok(&["act", &run, "--notes", "look"]).contains("from a person"));
    let strict = ok(&["act", &run, "--strict", "--notes", "look"]);
    assert!(!strict.contains("from a person"), "{strict}");
}

fn cfg_sha(run: &str) -> String {
    // the sha the run recorded before tampering is still in the trace's decision events
    let t = fs::read_to_string(Path::new(run).join("trace.jsonl")).unwrap();
    let i = t.find("\"sha256\":\"").unwrap() + 10;
    t[i..i + 64].to_string()
}
