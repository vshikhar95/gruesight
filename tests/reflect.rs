//! Spec 0 step 6 (docs/run-settings-and-memory-0.md 1.7, 1.9, 2.2-2.4, 4.1-4.2): write-mode enforcement,
//! `note --at`, entry source/model, the channel-inclusion reading rule, trailing flags, the private frames
//! dir and path-free notes output under `PLAYTRACE_ROLE`.

use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_playtrace");

fn setup(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let toml = format!(
        "adapter = [\"python3\", {:?}, \"--flights\"]\nhash_interval = 30\n\n[renderer]\nframes = [\"python3\", {:?}, \"--frames\"]\n",
        tests.join("mock_adapter.py").to_str().unwrap(),
        tests.join("mock_renderer.py").to_str().unwrap()
    );
    fs::write(dir.join("playtrace.toml"), toml).unwrap();
    dir
}

fn pt_env(args: &[&str], env: &[(&str, &str)]) -> Output {
    Command::new(BIN).args(args).envs(env.iter().copied()).output().unwrap()
}

fn pt(args: &[&str]) -> Output {
    pt_env(args, &[])
}

fn ok(args: &[&str]) -> String {
    let o = pt(args);
    assert!(o.status.success(), "{args:?}: {}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn err(args: &[&str]) -> String {
    let o = pt(args);
    assert!(!o.status.success(), "{args:?} should fail: {}", String::from_utf8_lossy(&o.stdout));
    String::from_utf8_lossy(&o.stderr).into_owned()
}

/// A new run (54 ticks played), left open.
fn played(g: &Path, extra: &[&str]) -> String {
    let mut a = vec!["new", g.to_str().unwrap(), "--start", "level1"];
    a.extend(extra);
    let run = ok(&a).lines().find_map(|l| l.strip_prefix("run ")).unwrap().to_string();
    ok(&["act", &run, "hold jump 1; wait 20; hold right jump 3; wait 30"]);
    run
}

fn closed(g: &Path, extra: &[&str]) -> String {
    let run = played(g, extra);
    ok(&["act", &run, "quit"]);
    run
}

fn notebook(g: &Path) -> Vec<Value> {
    fs::read_to_string(g.join("runs/notebook.jsonl")).map(|t| t.lines().map(|l| serde_json::from_str(l).unwrap()).collect()).unwrap_or_default()
}

fn last_note(g: &Path) -> Value {
    notebook(g).pop().unwrap()
}

#[test]
fn write_modes_are_enforced_on_runs_with_the_new_fields() {
    let g = setup("reflect-write");
    let gs = g.to_str().unwrap();
    // off: refused
    let off = played(&g, &["--preset", "play"]);
    assert!(err(&["note", &off, "pit"]).contains("memory.write=off"));
    // free: works on an open run, `--at` does not
    let free = played(&g, &["--preset", "learn-free"]);
    ok(&["note", &free, "free note"]);
    assert!(err(&["note", &free, "x", "--at", "5"]).contains("--at is only for notes on a closed reflect run"));
    // reflect: refused while open (even with --at), accepted once closed
    let r = played(&g, &["--preset", "learn"]);
    assert!(err(&["note", &r, "too early"]).contains("only after the run is closed"));
    assert!(err(&["note", &r, "too early", "--at", "5"]).contains("only after the run is closed"));
    ok(&["act", &r, "quit"]);
    ok(&["note", &r, "after"]);
    assert_eq!(last_note(&g)["evidence"][0]["tick"], 54, "no --at: the end of the run");
    // act on a closed run is refused
    assert!(err(&["act", &r, "look"]).contains("closed"));
    // a legacy run takes any note, and no --at
    let legacy = played(&g, &[]);
    ok(&["note", &legacy, "legacy note"]);
    assert!(err(&["note", &legacy, "x", "--at", "5"]).contains("--at is only for notes on a closed reflect run"));
    let _ = gs;
}

#[test]
fn a_fork_at_the_end_tick_of_a_closed_run_is_open() {
    let g = setup("reflect-fork-end");
    let r = closed(&g, &["--preset", "learn"]);
    let f = ok(&["fork", &r, "--at", "54"]).lines().find_map(|l| l.strip_prefix("run ")).unwrap().to_string();
    let trace = fs::read_to_string(Path::new(&f).join("trace.jsonl")).unwrap();
    assert!(!trace.contains("run_end"), "the fork copied run_end");
    assert!(err(&["note", &f, "too early"]).contains("only after the run is closed"));
    ok(&["act", &f, "wait 2"]);
    ok(&["act", &f, "quit"]);
    ok(&["note", &f, "after"]);
}

#[test]
fn note_at_has_a_range_and_cites_that_tick() {
    let g = setup("reflect-at");
    let r = closed(&g, &["--preset", "learn"]);
    ok(&["note", &r, "early", "--at", "21"]);
    assert_eq!(last_note(&g)["evidence"][0]["tick"], 21);
    ok(&["note", &r, "at the end", "--at", "54"]);
    ok(&["note", &r, "at zero", "--at", "0"]);
    let e = err(&["note", &r, "late", "--at", "55"]);
    assert!(e.contains("from 0 to 54"), "{e}");
    let id = last_note(&g)["id"].as_str().unwrap().to_string();
    assert!(err(&["note", &r, "", "--at", "5", "--replaces", &id, "--retract"]).contains("--at cannot be combined with --retract"));
    // a fork's range starts at its fork tick
    let f = ok(&["fork", &r, "--at", "21"]).lines().find_map(|l| l.strip_prefix("run ")).unwrap().to_string();
    ok(&["act", &f, "hold right 10"]);
    ok(&["act", &f, "quit"]);
    assert!(err(&["note", &f, "before", "--at", "20"]).contains("from 21 to 31"));
    ok(&["note", &f, "at fork", "--at", "21"]);
    ok(&["note", &f, "own play", "--at", "31"]);
}

#[test]
fn entries_carry_source_and_model_only_from_the_run() {
    let g = setup("reflect-fields");
    let free = played(&g, &["--preset", "learn-free", "--player-model", "m-play"]);
    ok(&["note", &free, "a", "--by", "agent"]);
    let n = last_note(&g);
    assert_eq!((&n["source"], &n["model"]), (&Value::from("play"), &Value::from("m-play")));
    let r = closed(&g, &["--preset", "learn", "--player-model", "m-self"]);
    ok(&["note", &r, "b"]);
    let n = last_note(&g);
    assert_eq!((&n["source"], &n["model"]), (&Value::from("reflect-self"), &Value::from("m-self")));
    let w = closed(&g, &["--preset", "learn", "--memory-write", "reflect-writer", "--writer-model", "m-wr", "--player-model", "m-pl"]);
    ok(&["note", &w, "c"]);
    assert_eq!(last_note(&g)["model"], "m-wr");
    // legacy: neither key unless a harness sets the source (below)
    let legacy = played(&g, &[]);
    ok(&["note", &legacy, "d"]);
    let n = last_note(&g);
    assert!(n.get("source").is_none() && n.get("model").is_none(), "{n}");
}

/// `playtrace note --source`: the harness sets the stamp. The flag wins over `PLAYTRACE_NOTE_SOURCE`, which wins over the
/// rule that derives it from `memory.write`; the model still comes from the run; a bad id writes nothing.
#[test]
fn note_source_flag_environment_default_and_bad_id() {
    let g = setup("reflect-source");
    let free = played(&g, &["--preset", "learn-free", "--player-model", "m-play"]);
    let note = |args: &[&str], env: &[(&str, &str)]| {
        let mut a = vec!["note", free.as_str()];
        a.extend_from_slice(args);
        pt_env(&a, env)
    };
    let source = |g: &Path| last_note(g)["source"].clone();
    assert!(note(&["default"], &[]).status.success());
    assert_eq!(source(&g), "play", "default: derived from memory.write");
    assert!(note(&["flag", "--source", "method-a"], &[]).status.success());
    assert_eq!((source(&g), last_note(&g)["model"].clone()), (Value::from("method-a"), Value::from("m-play")));
    assert!(note(&["env"], &[("PLAYTRACE_NOTE_SOURCE", "method_b")]).status.success());
    assert_eq!(source(&g), "method_b");
    assert!(note(&["both", "--source", "from-flag"], &[("PLAYTRACE_NOTE_SOURCE", "from-env")]).status.success());
    assert_eq!(source(&g), "from-flag", "the flag wins");
    let before = last_note(&g);
    for bad in ["has space", "semi;colon", &"x".repeat(65), "caf\u{e9}"] {
        let o = note(&["bad", "--source", bad], &[]);
        assert!(!o.status.success(), "{bad:?} should be refused");
        assert_eq!(last_note(&g), before, "a refused id writes nothing");
    }
    let o = note(&["bad env"], &[("PLAYTRACE_NOTE_SOURCE", "no good")]);
    assert!(!o.status.success() && String::from_utf8_lossy(&o.stderr).contains("a note source is"), "{}", String::from_utf8_lossy(&o.stderr));
    // a player role may not set the source with the flag (it is the harness's stamp), and a player at a shell cannot set it through the environment either
    let before = last_note(&g);
    let role = |args: &[&str], env: &[(&str, &str)]| note(args, &[&[("PLAYTRACE_ROLE", "player")], env].concat());
    let o = role(&["by a player", "--source", "method-a"], &[]);
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(!o.status.success() && err.starts_with("error[usage]: the source of a note is set by the harness; leave out --source\n"), "{err}");
    assert_eq!(last_note(&g), before, "a refused flag writes nothing");
    assert!(!role(&["--source", ""], &[]).status.success(), "even an empty flag is a flag");
    assert!(role(&["by a shell player"], &[("PLAYTRACE_NOTE_SOURCE", "method_c")]).status.success());
    assert_ne!(source(&g), "method_c", "under a player role the environment is not read: the source is the derived one");
    // the connector (a tool transport) hands the source it pinned at start-up on the internal option
    assert!(role(&["via the connector", "--mcp-source", "method_d"], &[("PLAYTRACE_TRANSPORT", "mcp")]).status.success());
    assert_eq!(source(&g), "method_d");
    // a legacy run (no memory.write setting) takes the stamp too, and still has no model
    let legacy = played(&g, &[]);
    assert!(pt(&["note", &legacy, "legacy", "--source", "method-a"]).status.success());
    let n = last_note(&g);
    assert_eq!((&n["source"], n.get("model")), (&Value::from("method-a"), None));
}

fn counts(g: &Path, reader: &str) -> usize {
    ok(&["notes", g.to_str().unwrap(), "--run", reader, "--json"]).lines().count()
}

#[test]
fn a_reader_sees_a_note_only_if_its_channels_cover_the_writers() {
    let g = setup("reflect-inclusion");
    let w = played(&g, &["--preset", "learn-free"]); // blind, not strict: {authored}
    ok(&["note", &w, "blind note"]);
    let strict_new = played(&g, &["--preset", "read", "--strict"]);
    let blind_new = played(&g, &["--preset", "read"]);
    let told_new = played(&g, &["--preset", "told"]);
    let strict_legacy = played(&g, &["--strict"]);
    assert_eq!(counts(&g, &strict_new), 0, "strict reader of a new run: {{}} does not cover {{authored}}");
    assert_eq!(counts(&g, &blind_new), 1);
    assert_eq!(counts(&g, &told_new), 1);
    assert_eq!(counts(&g, &strict_legacy), 1, "legacy rule unchanged");
    // a told writer's note is hidden from the blind reader, shown to the told one
    let tw = played(&g, &["--preset", "told", "--memory-write", "free"]);
    ok(&["note", &tw, "told note"]);
    assert_eq!(counts(&g, &blind_new), 1);
    assert_eq!(counts(&g, &told_new), 2);
    // a human note counts as {told}
    ok(&["note", &w, "by hand", "--by", "human"]);
    assert_eq!((counts(&g, &blind_new), counts(&g, &told_new)), (1, 3));
}

#[test]
fn memory_filter_matches_on_source_and_model() {
    let g = setup("reflect-filter");
    let legacy = played(&g, &[]);
    ok(&["note", &legacy, "old note"]); // no source, no model
    let p = played(&g, &["--preset", "learn-free", "--player-model", "m1"]);
    ok(&["note", &p, "played"]);
    let r = closed(&g, &["--preset", "learn", "--player-model", "m2"]);
    ok(&["note", &r, "reflected"]);
    let all = played(&g, &["--preset", "read"]);
    let by_source = played(&g, &["--preset", "read", "--notes-from", "source=reflect-self"]);
    let by_model = played(&g, &["--preset", "read", "--notes-from", "model=m1"]);
    let both = played(&g, &["--preset", "read", "--notes-from", "source=play,model=m2"]);
    assert_eq!(counts(&g, &all), 3);
    assert_eq!(counts(&g, &by_source), 1);
    assert_eq!(counts(&g, &by_model), 1);
    assert_eq!(counts(&g, &both), 0, "notes without the field never match");
}

#[test]
fn run_flags_after_the_command_are_rejected() {
    let g = setup("reflect-trailing");
    let r = played(&g, &[]);
    for bad in [vec!["wait", "3", "--strict"], vec!["look", "--facts", "told"], vec!["wait", "3", "--notes=both"], vec!["wait", "3", "--game", "x"], vec!["wait", "3", "--experience-since-fork"], vec!["wait", "3", "--config=x"]] {
        let mut a = vec!["act", &r];
        a.extend(bad.iter());
        let e = err(&a);
        assert!(e.contains("error: run flags go before the command: playtrace act [flags] <run> <command>"), "{bad:?}: {e}");
    }
    // flags before the command, and a game command's own options, still work
    ok(&["act", "--strict", &r, "look"]);
    let o = pt(&["act", &r, "tap", "right", "--max", "2"]);
    assert!(!String::from_utf8_lossy(&o.stderr).contains("run flags go before"), "{}", String::from_utf8_lossy(&o.stderr));
}

#[test]
fn frames_go_under_private_and_a_role_cannot_render_an_open_run() {
    let g = setup("reflect-private");
    let r = played(&g, &["--preset", "learn"]);
    // legacy output stays where it was
    fs::create_dir_all(Path::new(&r).join("frames")).unwrap();
    fs::write(Path::new(&r).join("frames/old.png"), b"old").unwrap();
    for role in ["player", "reflect"] {
        let o = pt_env(&["bundle", &r, "0-30", "--frames-every", "10"], &[("PLAYTRACE_ROLE", role)]);
        assert_eq!(o.status.code(), Some(2), "{}", String::from_utf8_lossy(&o.stderr));
        assert!(String::from_utf8_lossy(&o.stderr).contains("not_in_role"));
    }
    assert!(!Path::new(&r).join("private").exists(), "nothing was rendered");
    // an operator (no role) renders into private/frames
    ok(&["bundle", &r, "0-30", "--frames-every", "10"]);
    for t in [0, 10, 20, 30] {
        assert!(Path::new(&r).join(format!("private/frames/{t}.png")).is_file(), "{t}");
        assert!(!Path::new(&r).join(format!("frames/{t}.png")).exists(), "{t}");
    }
    assert!(Path::new(&r).join("frames/old.png").is_file(), "existing frames are untouched");
    // a closed run may be rendered under a role (the run is over)
    ok(&["act", &r, "quit"]);
    let o = pt_env(&["bundle", &r, "0-30", "--frames-every", "10"], &[("PLAYTRACE_ROLE", "reflect")]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
}

#[test]
fn notes_output_is_path_free_under_a_role() {
    let g = setup("reflect-pathfree");
    let r = played(&g, &["--preset", "learn-free"]);
    ok(&["note", &r, "a note"]);
    let gs = g.to_str().unwrap();
    let out = |env: &[(&str, &str)]| String::from_utf8_lossy(&pt_env(&["notes", gs, "--run", &r], env).stdout).into_owned();
    assert!(out(&[]).starts_with("1 of 1 entries in "), "{}", out(&[]));
    let o = out(&[("PLAYTRACE_ROLE", "player")]);
    assert!(o.starts_with("1 of 1 notes\n"), "{o}");
    assert!(!o.contains("notebook.jsonl") && !o.contains(gs), "{o}");
    // the replaces error names no path either
    let e = pt_env(&["note", &r, "x", "--replaces", "deadbeef"], &[("PLAYTRACE_ROLE", "player")]);
    let e = String::from_utf8_lossy(&e.stderr).into_owned();
    assert!(e.contains("no such note in the notebook") && !e.contains(gs), "{e}");
}

/// A story run under reflect-writer with `--rooms` scenes: deaths at ticks 20 and 25 in room 1 (MARKET STREET), closed.
fn two_deaths(name: &str) -> (PathBuf, String) {
    let g = setup(name);
    let toml = fs::read_to_string(g.join("playtrace.toml")).unwrap().replace("\"--flights\"", "\"--flights\", \"--rooms\"");
    fs::write(g.join("playtrace.toml"), toml).unwrap();
    let r = ok(&["new", g.to_str().unwrap(), "--start", "story", "--preset", "learn", "--memory-write", "reflect-writer"]).lines().find_map(|l| l.strip_prefix("run ")).unwrap().to_string();
    ok(&["act", &r, "hold right 10"]);
    // two acts: the two deaths inside `hold right 15` end a step, so a `; hold jump 1` after it would not run
    ok(&["act", &r, "hold right 15"]);
    ok(&["act", &r, "hold jump 1"]);
    ok(&["act", &r, "hold right jump 10"]);
    ok(&["act", &r, "hold right 25"]);
    ok(&["act", &r, "quit"]);
    (g, r)
}

#[test]
fn note_death_n_resolves_to_that_deaths_tick_evidence_level_and_room() {
    let (g, r) = two_deaths("reflect-death");
    let recap: Value = serde_json::from_str(&ok(&["recap", &r, "--json"])).unwrap();
    let deaths = recap["deaths"].as_array().unwrap();
    assert!(deaths.len() >= 2, "{recap}");
    assert_eq!((deaths[0]["n"].as_i64(), deaths[1]["n"].as_i64()), (Some(1), Some(2)));
    assert!(ok(&["recap", &r]).contains("death 2 tick "));
    for (i, d) in deaths.iter().enumerate() {
        ok(&["note", &r, &format!("died {i}"), "--death", &(i + 1).to_string()]);
        let n = last_note(&g);
        assert_eq!(n["evidence"][0]["tick"], d["tick"], "recap numbering == note resolution");
        assert!(n["evidence"][0]["event_ids"].as_array().unwrap().iter().any(|id| id.as_str().unwrap().starts_with(&format!("{}:fall:", d["tick"]))), "{n}");
        assert_eq!((n["level"].as_i64(), n["room"].as_i64()), (Some(1), Some(1)), "{n}");
    }
    // a note with no --death still gets the place, from the end tick (the run ended in room 1 here)
    ok(&["note", &r, "plain"]);
    assert_eq!(last_note(&g)["level"], 1);
}

#[test]
fn note_death_is_refused_when_unknown_combined_or_misplaced() {
    let (g, r) = two_deaths("reflect-death-bad");
    let n = ok(&["recap", &r, "--json"]).matches("\"n\":").count();
    for bad in ["0".to_string(), (n + 1).to_string()] {
        let e = err(&["note", &r, "x", "--death", &bad]);
        assert!(e.contains(&format!("this run has {n} death")), "{e}");
    }
    assert!(err(&["note", &r, "x", "--death", "1", "--at", "5"]).contains("cannot be combined"));
    assert!(err(&["note", &r, "", "--death", "1", "--replaces", "deadbeef", "--retract"]).contains("--death cannot be combined with --retract"));
    let free = played(&setup("reflect-death-free"), &["--memory-write", "free"]);
    assert!(err(&["note", &free, "x", "--death", "1"]).contains("only for notes on a closed reflect run"));
    assert!(notebook(&g).is_empty());
}

#[test]
fn old_notebook_lines_without_level_and_room_still_parse() {
    let (g, r) = two_deaths("reflect-death-old");
    ok(&["note", &r, "new"]);
    let mut line = last_note(&g);
    line.as_object_mut().unwrap().remove("level");
    line.as_object_mut().unwrap().remove("room");
    fs::write(g.join("runs/notebook.jsonl"), format!("{line}\n")).unwrap();
    assert!(ok(&["notes", g.to_str().unwrap()]).contains("new"));
}
