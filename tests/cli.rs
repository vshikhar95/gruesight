//! End-to-end tests: the gruesight binary against tests/mock_adapter.py.

mod common;
use common::{game, ok, pt_stdin as pt};
use std::fs;
use std::path::{Path, PathBuf};

fn fails(args: &[&str]) -> (i32, String) {
    let out = pt(args, "");
    assert!(!out.status.success(), "{args:?} unexpectedly succeeded");
    (
        out.status.code().unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

/// The run dir printed on the first stdout line (`run <dir>`).
fn run_dir(stdout: &str) -> String {
    stdout
        .lines()
        .next()
        .unwrap()
        .strip_prefix("run ")
        .unwrap()
        .to_string()
}

fn lines(run: &str, file: &str) -> Vec<serde_json::Value> {
    fs::read_to_string(Path::new(run).join(file))
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn kinds(run: &str) -> Vec<String> {
    lines(run, "trace.jsonl")[1..]
        .iter()
        .map(|e| e["kind"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn session_round_trip() {
    let g = game("session_round_trip", &[]);
    let script = "hold right 40\nhold jmp 1\nhold jump 1\nlook json\nhash\nlayout\nquit\n";
    let out = pt(
        &[
            "session",
            g.to_str().unwrap(),
            "--seed",
            "3",
            "--mode",
            "assisted",
        ],
        script,
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    let run = run_dir(&stdout);
    assert!(
        stdout.contains("tick 40\nevent 12 coin [level] {\"at\":23}\n"),
        "{stdout}"
    );
    assert!(
        stdout.contains("error: unknown button \"jmp\""),
        "agent errors keep the session alive: {stdout}"
    );
    assert!(stdout.contains("event 41 jump {}"));
    assert!(
        stdout.contains("\"admissible\":["),
        "assisted perception: {stdout}"
    );
    assert!(stdout.contains("\"kind\":\"sprite\""), "layout: {stdout}");
    assert!(stdout.trim_end().ends_with("closed"));

    let header = &lines(&run, "trace.jsonl")[0];
    assert_eq!(header["type"], "header");
    assert_eq!(
        (
            header["seed"].as_u64(),
            header["start"].as_str(),
            header["mode"].as_str()
        ),
        (Some(3), Some("level1"), Some("assisted"))
    );
    assert_eq!(header["settings"]["speed"], 2);
    assert_eq!(
        kinds(&run),
        ["act", "coin", "coin", "coin", "act", "jump", "run_end"]
    );
    assert_eq!(
        lines(&run, "trace.jsonl").last().unwrap()["data"]["reason"],
        "quit"
    );
    let inputs = lines(&run, "inputs.jsonl");
    assert_eq!(
        inputs,
        [
            serde_json::json!({"buttons":["right"],"frames":40}),
            serde_json::json!({"buttons":["jump"],"frames":1})
        ]
    );
    let ticks: Vec<u64> = lines(&run, "hashes.jsonl")
        .iter()
        .map(|h| h["tick"].as_u64().unwrap())
        .collect();
    // Every committed step carries the hash at its last tick: both `hold` calls end hashed.
    assert_eq!(ticks, [0, 30, 40, 41]);

    assert_eq!(
        ok(&["replay", &run]).trim(),
        "ok: replayed 41 ticks, verified 4 hashes and every tick's events"
    );
    let (_, err) = fails(&["act", &run, "look"]);
    assert!(err.contains("is closed"), "{err}");
}

#[test]
fn press_counts_and_releases_a_held_button_first() {
    let g = game("press_counts", &[]);
    let run = run_dir(&ok(&["new", g.to_str().unwrap(), "--start", "level1"]));
    let rows = || {
        lines(&run, "inputs.jsonl")
            .iter()
            .map(|i| {
                (
                    i["buttons"].as_array().map_or(0, Vec::len),
                    i["frames"].as_u64().unwrap(),
                )
            })
            .collect::<Vec<_>>()
    };
    ok(&["act", &run, "hold right 5"]);
    // still held: release before the press, or the first tick would be more of the hold
    let out = ok(&["act", &run, "press right"]);
    assert!(out.contains("pressed right"), "{out}");
    assert_eq!(rows(), [(1, 5), (0, 1), (1, 1), (0, 1)]);
    // `tap --max` without `--until` used to press once
    ok(&["act", &run, "tap right --max 3"]);
    assert_eq!(rows().len(), 10);
    ok(&["act", &run, "press right 2"]);
    assert_eq!(rows().len(), 14);
    // the release before a press counts against the cap on one action
    ok(&["act", &run, "hold right 5"]);
    let rate = 60;
    let cap = rate * 600;
    fails(&["act", &run, &format!("press right --release {}", cap - 1)]);
    assert_eq!(rows().len(), 15);

    // stopped during that first release: nothing was pressed, and it says so
    let run = run_dir(&ok(&["new", g.to_str().unwrap(), "--start", "pages"]));
    ok(&["act", &run, "hold jump 5"]);
    let out = ok(&["act", &run, "stop-if say; press jump --release 20"]);
    assert!(out.contains("jump was not pressed"), "{out}");
}

#[test]
fn a_turn_based_game_takes_presses() {
    let g = game("turn_based", &["--turn-based"]);
    let out = ok(&["new", g.to_str().unwrap(), "--start", "level1"]);
    assert!(out.contains("the game is turn-based"), "{out}");
    let run = run_dir(&out);
    let help = ok(&["act", &run, "help"]);
    assert!(
        help.contains("press <button> [times]") && !help.contains("hold <button>"),
        "{help}"
    );
    ok(&["act", &run, "press right 3; press jump"]);
    ok(&["act", &run, "hold right 1"]);
    let rows: Vec<_> = lines(&run, "inputs.jsonl")
        .iter()
        .map(|i| i["frames"].as_u64().unwrap())
        .collect();
    assert_eq!(rows, [3, 1, 1], "one held tick per press, no releases");
    for (cmd, want) in [
        ("hold right 3", "use `press right 3`"),
        ("hold right jump 1", "one button at a time"),
        ("press right --release 2", "takes no --press"),
    ] {
        let (code, err) = fails(&["act", &run, cmd]);
        assert_eq!(code, 2, "{cmd}: {err}");
        assert!(err.contains(want), "{cmd}: {err}");
    }
    ok(&["replay", &run]);
}

#[test]
fn wait_counts_ticks() {
    let g = game("wait_counts_ticks", &[]);
    let run = run_dir(&ok(&["new", g.to_str().unwrap(), "--start", "level1"]));
    let out = ok(&["act", &run, "wait 7"]);
    assert!(out.starts_with("tick 7\n"), "{out}");
    let inputs = lines(&run, "inputs.jsonl");
    assert_eq!(inputs.len(), 1, "one input");
    assert_eq!(
        (
            inputs[0]["frames"].as_u64(),
            inputs[0]["buttons"].as_array().map(Vec::len)
        ),
        (Some(7), Some(0))
    );
}

#[test]
fn removed_words_and_non_inputs_in_an_action_are_usage_errors_before_anything_runs() {
    let g = game("grammar_usage", &[]);
    let run = run_dir(&ok(&["new", g.to_str().unwrap(), "--start", "level1"]));
    ok(&["act", &run, "hold right 3"]);
    let before = (
        fs::read_to_string(Path::new(&run).join("inputs.jsonl")).unwrap(),
        fs::read_to_string(Path::new(&run).join("trace.jsonl")).unwrap(),
    );
    for (cmd, want) in [
        ("press nosuch", "unknown button"),
        (
            "step 5",
            "use `press <button>` or `hold <button>... <ticks>`",
        ),
        ("hold right", "usage: hold <button>... <ticks>"),
        ("hold 5", "usage: hold <button>... <ticks>"),
        ("hold right 2; look", "`look` is not an input"),
        ("look; hold right 2", "`look` is not an input"),
        ("hold right 2; help", "`help` is not an input"),
        ("hold right 2; hash", "`hash` is not an input"),
        ("hold right 2; layout", "`layout` is not an input"),
        ("hold right 2; quit", "`quit` is not an input"),
    ] {
        let (code, err) = fails(&["act", &run, cmd]);
        assert_eq!(code, 2, "{cmd}: {err}");
        assert!(err.contains(want), "{cmd}: {err}");
        let after = (
            fs::read_to_string(Path::new(&run).join("inputs.jsonl")).unwrap(),
            fs::read_to_string(Path::new(&run).join("trace.jsonl")).unwrap(),
        );
        assert_eq!(before, after, "{cmd}: nothing appended");
    }
    assert!(
        ok(&["act", &run, "look"]).contains("You stand"),
        "standalone look still works"
    );
}

#[test]
fn wait_until_default_max_is_named_in_ticks() {
    let g = game("wait_until_default", &[]);
    let run = run_dir(&ok(&["new", g.to_str().unwrap(), "--start", "level1"]));
    let out = ok(&["act", &run, "wait-until", "actor_enter"]);
    assert!(out.contains("no actor_enter within 3600 ticks"), "{out}");
    assert!(ok(&["act", &run, "help"]).contains("--max defaults to 3600 ticks, 60 s"));
}

#[test]
fn help_states_ticks_per_second() {
    let g = game("help_hz", &[]);
    let run = run_dir(&ok(&["new", g.to_str().unwrap(), "--start", "level1"]));
    let out = ok(&["act", &run, "help"]);
    assert!(
        out.contains("This game runs at 60 ticks per second; every duration below is in ticks."),
        "{out}"
    );
    assert!(
        out.contains("hold <button>... <ticks>")
            && out.contains("press <button> [times]")
            && !out.contains("step <frames>"),
        "{out}"
    );
}

#[test]
fn act_resumes_one_command_per_process() {
    let g = game("act_resumes", &[]);
    let run = run_dir(&ok(&["new", g.to_str().unwrap(), "--start", "level2"]));
    let out = ok(&["act", &run, "hold", "right", "15"]);
    assert!(
        out.starts_with("tick 15\nevent 10 coin [level] {\"at\":120}\n"),
        "{out}"
    );
    ok(&["act", &run, "wait", "10"]);
    ok(&["act", &run, "look"]);
    let out = ok(&["act", &run, "hold", "right", "10"]);
    assert!(
        out.starts_with("tick 35\nevent 30 coin [level] {\"at\":140}"),
        "{out}"
    );

    // resuming replays silently: no duplicated events, inputs or hashes
    assert_eq!(kinds(&run), ["act", "coin", "act", "act", "coin"]);
    assert_eq!(lines(&run, "inputs.jsonl").len(), 3);
    let ticks: Vec<u64> = lines(&run, "hashes.jsonl")
        .iter()
        .map(|h| h["tick"].as_u64().unwrap())
        .collect();
    assert_eq!(ticks, [0, 15, 25, 30, 35]);

    // usage errors exit 2 and record nothing
    let (code, err) = fails(&["act", &run, "wait", "0"]);
    assert_eq!(code, 2, "{err}");
    assert_eq!(lines(&run, "inputs.jsonl").len(), 3);

    // --game overrides discovery (before or after the run dir)
    let gs = g.to_str().unwrap();
    assert!(ok(&["act", "--game", gs, &run, "look"]).contains("You stand at x=150"));
    assert!(ok(&["replay", &run, "--game", gs]).starts_with("ok:"));

    // replay is deterministic: twice in a row, same result
    for _ in 0..2 {
        assert_eq!(
            ok(&["replay", &run]).trim(),
            "ok: replayed 35 ticks, verified 5 hashes and every tick's events"
        );
    }
}

#[test]
fn replay_reports_first_diverging_tick() {
    let g = game("replay_mismatch", &[]);
    let run = run_dir(&ok(&["new", g.to_str().unwrap()]));
    ok(&["act", &run, "hold", "right", "40"]);
    ok(&["replay", &run]);
    // same length, different input from tick 21: hash at 0 matches, 30 is the first to differ
    let inputs = "{\"buttons\":[\"right\"],\"frames\":20}\n{\"buttons\":[],\"frames\":20}\n";
    fs::write(Path::new(&run).join("inputs.jsonl"), inputs).unwrap();
    let (code, err) = fails(&["replay", &run]);
    assert_eq!(code, 1);
    assert!(
        err.contains("event mismatch at tick 30"),
        "the coin at x=60 is missing: {err}"
    );
    // hashes alone: restore the inputs, corrupt the hash at 30
    fs::write(
        Path::new(&run).join("inputs.jsonl"),
        "{\"buttons\":[\"right\"],\"frames\":40}\n",
    )
    .unwrap();
    let hashes = fs::read_to_string(Path::new(&run).join("hashes.jsonl")).unwrap();
    let mut h: Vec<serde_json::Value> = hashes
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    h[1]["hash"] = "00".into();
    fs::write(
        Path::new(&run).join("hashes.jsonl"),
        h.iter().map(|v| v.to_string() + "\n").collect::<String>(),
    )
    .unwrap();
    let (_, err) = fails(&["replay", &run]);
    assert!(
        err.contains("hash mismatch at tick 30 (last match: tick 0)"),
        "{err}"
    );
    // a stray gruesight.toml higher up is never picked up
    let moved = g.parent().unwrap().join("replay_mismatch_moved");
    let _ = fs::remove_dir_all(&moved);
    fs::create_dir_all(moved.join("a/b")).unwrap();
    fs::rename(&run, moved.join("a/b/run")).unwrap();
    fs::copy(g.join("gruesight.toml"), moved.join("gruesight.toml")).unwrap();
    let (_, err2) = fails(&["replay", moved.join("a/b/run").to_str().unwrap()]);
    assert!(err2.contains("pass --game"), "{err2}");
}

/// A failing step closes the run with run_end; the recorded prefix still replays.
fn assert_closed_by_failure(run: &str, attempted_frames: u64) {
    let last = lines(run, "trace.jsonl").last().unwrap().clone();
    assert_eq!(last["kind"], "run_end");
    assert_eq!(last["data"]["reason"], "adapter_error");
    // Rebuilt from the run store: the closing row stores neither the message nor the attempted step.
    assert!(
        last["data"]["attempted"].is_null() && last["data"]["message"].is_null(),
        "{last}"
    );
    let _ = attempted_frames;
    assert_eq!(
        lines(run, "inputs.jsonl").len(),
        1,
        "the failed step is not an input"
    );
    assert_eq!(
        ok(&["replay", run]).trim(),
        "ok: replayed 3 ticks, verified 2 hashes and every tick's events"
    );
}

fn failing_run(name: &str, flags: &[&str]) -> (String, String) {
    let g = game(name, flags);
    let run = run_dir(&ok(&["new", g.to_str().unwrap()]));
    ok(&["act", &run, "hold", "right", "3"]);
    let (code, err) = fails(&["act", &run, "hold", "right", "10"]);
    assert_eq!(code, 1);
    (run, err)
}

#[test]
fn undeclared_event_kind_rejected() {
    let (run, err) = failing_run("bad_kind", &["--bad-kind-at", "5"]);
    assert!(
        err.contains("undeclared event kind \"bogus\" at tick 5"),
        "{err}"
    );
    assert_closed_by_failure(&run, 10);
}

#[test]
fn reserved_event_kind_in_hello_rejected() {
    let g = game("reserved_kind", &["--reserved-kind"]);
    let (_, err) = fails(&["new", g.to_str().unwrap()]);
    assert!(
        err.contains("core-reserved event kind \"run_end\""),
        "{err}"
    );
    assert!(!g.join("runs").exists(), "no run dir for a refused adapter");
}

#[test]
fn adapter_error_response_closes_run() {
    let (run, err) = failing_run("adapter_error", &["--error-at", "5"]);
    assert!(
        err.contains("adapter error on step (internal): boom at tick 5"),
        "{err}"
    );
    assert_closed_by_failure(&run, 10);
}

#[test]
fn adapter_crash_closes_run() {
    let (run, err) = failing_run("adapter_crash", &["--crash-at", "5"]);
    assert!(
        err.contains("adapter exited unexpectedly during step"),
        "{err}"
    );
    assert_closed_by_failure(&run, 10);
}

#[test]
fn committed_schema_is_current() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("schema_check");
    let _ = fs::remove_dir_all(&dir);
    ok(&["schema", dir.to_str().unwrap()]);
    let committed = Path::new(env!("CARGO_MANIFEST_DIR")).join("schema");
    let mut names: Vec<_> = fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    names.sort();
    assert_eq!(
        names.len(),
        fs::read_dir(&committed)
            .unwrap()
            .filter(|e| e
                .as_ref()
                .unwrap()
                .path()
                .extension()
                .is_some_and(|x| x == "json"))
            .count()
    );
    for n in names {
        assert_eq!(
            fs::read_to_string(dir.join(&n)).unwrap(),
            fs::read_to_string(committed.join(&n)).unwrap(),
            "schema/{n:?} is stale: run `cargo run -- schema`"
        );
    }
}

/// The mock's `story` start: walk into the wall, jump it, pass the guard.
fn story_run(name: &str) -> String {
    let g = game(name, &[]);
    let script = "hold right 25\nhold jump right 1\nhold right 40\nquit\n";
    let out = pt(
        &["session", g.to_str().unwrap(), "--start", "story"],
        script,
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    run_dir(&String::from_utf8(out.stdout).unwrap())
}

#[test]
fn screenplay_projection() {
    let run = story_run("screenplay");
    let sp = ok(&["project", &run, "screenplay"]);
    for want in [
        "start `story` (jump-in, mid-story)",
        "## 1. MARKET STREET — MORNING\n\n`0:00.0` · Present: Hero.",
        "_Objective: Reach the gate_",
        "**GUARD** enters from the right edge.",
        "**GUARD**  \n> Halt! Who goes there?",
        "The player fails at **wall**: ran into the wall.",
        "The player clears **wall**.",
        "CHOICE: bribe / **talk** → the guard lets you pass",
        "**GUARD** exits to the gate.",
        "CHOICE: bribe / **talk** → the guard lets you pass\n\n♪ _street stops._\n\n**GUARD** exits to the gate.\n\n## 2. THE GATE\n\n`0:00.7` · Present: Hero.\n",
        "## 1. MARKET STREET — MORNING\n\n`0:00.0` · Present: Hero.\n\n_Objective: Reach the gate_\n\n♪ _street starts._\n\nThe player holds RIGHT for 0.4 s.\n\n**GUARD** enters",
        "The player taps JUMP+RIGHT.\n\nThe player takes on **wall**.",
    ] {
        assert!(sp.contains(want), "missing {want:?} in:\n{sp}");
    }
    assert!(
        !sp.contains("## 0."),
        "the run opens on a scene: no synthetic opening heading"
    );
    // the guard is on screen in scene 1 once entered, and gone at scene 2: present comes from replayed perception
    let late = ok(&[
        "project",
        &run,
        "screenplay",
        "--from-tick",
        "15",
        "--detail",
        "full",
    ]);
    assert!(
        late.contains(
            "## 0. MARKET STREET (CONTINUED) — MORNING\n\n`0:00.2` · Present: Hero, Guard."
        ),
        "{late}"
    );
    assert!(
        late.contains("`0:00.4` The player taps JUMP+RIGHT"),
        "full detail timestamps every line: {late}"
    );
    assert!(
        !late.contains("enters from"),
        "events before --from-tick are dropped"
    );
}

#[test]
fn gameplay_and_timeline_projections() {
    let run = story_run("gameplay");
    let gp = ok(&["project", &run, "gameplay"]);
    assert!(
        gp.contains("| wall (inferred) | 1 | 2 | 2 | 0:00.5 | 0.1 s |"),
        "{gp}"
    );
    assert!(
        gp.contains("- Challenges: 1 seen, 1 cleared; 1 attempts, 2 fails, 2 retries."),
        "{gp}"
    );
    assert!(gp.contains("with 3 input changes"), "{gp}");
    let tl = ok(&["project", &run, "timeline", "--to-tick", "10"]);
    assert!(
        tl.contains("     1 area=scene[story] {\"place\":\"MARKET STREET\",\"time\":\"MORNING\"}"),
        "{tl}"
    );
    assert!(tl.contains("    10 say=dialogue_line[story]"), "{tl}");
    assert!(!tl.contains("    20 "), "--to-tick bounds the timeline");
    let (_, err) = fails(&["project", &run, "music-cues"]);
    assert!(err.contains("not built yet: it needs"), "{err}");
}

#[test]
fn perfetto_export() {
    let run = story_run("perfetto");
    let path = ok(&["export-perfetto", &run]);
    let v: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(path.trim()).unwrap()).unwrap();
    let evs = v["traceEvents"].as_array().unwrap();
    let slices = |tid: u64| -> Vec<String> {
        evs.iter()
            .filter(|e| e["ph"] == "X" && e["tid"] == tid)
            .map(|e| e["name"].as_str().unwrap().to_string())
            .collect()
    };
    // coins are span "level", story beats "story"; null-span acts never split a slice
    assert_eq!(
        slices(1),
        [
            "story", "level", "story", "level", "story", "level", "story"
        ]
    );
    assert_eq!(slices(2), ["right", "jump+right", "right"]);
    let instants = evs.iter().filter(|e| e["ph"] == "i").count();
    assert_eq!(instants, kinds(&run).iter().filter(|k| *k != "act").count());
}

#[test]
fn replay_compares_events_per_tick_as_multiset() {
    let run = story_run("event_multiset");
    let path = Path::new(&run).join("trace.jsonl");
    let text = fs::read_to_string(&path).unwrap();
    // reverse the order of events within each tick: still the same run
    let mut lines: Vec<&str> = text.lines().collect();
    let tick = |l: &str| serde_json::from_str::<serde_json::Value>(l).unwrap()["tick"].as_u64();
    lines[1..]
        .chunk_by_mut(|a, b| tick(a) == tick(b))
        .for_each(|c| c.reverse());
    fs::write(&path, lines.join("\n") + "\n").unwrap();
    ok(&["replay", &run]);
    // a changed event is caught at its tick
    fs::write(&path, text.replace("Halt! Who goes there?", "Hello.")).unwrap();
    let (_, err) = fails(&["replay", &run]);
    assert!(err.contains("event mismatch at tick 10"), "{err}");
}

#[test]
fn mapped_event_with_bad_data_rejected() {
    let (run, err) = failing_run("bad_std", &["--bad-std-at", "5"]);
    assert!(
        err.contains("adapter emitted \"area\" (standard \"scene\") at tick 5"),
        "{err}"
    );
    assert!(err.contains("missing field `place`"), "{err}");
    assert_closed_by_failure(&run, 10);
}

#[test]
fn settings_merge_over_adapter_defaults() {
    let g = game("settings", &[]);
    let toml = fs::read_to_string(g.join("gruesight.toml")).unwrap();
    fs::write(g.join("gruesight.toml"), toml.replace("speed = 2", "")).unwrap();
    let run = run_dir(&ok(&["new", g.to_str().unwrap()]));
    let header = &lines(&run, "trace.jsonl")[0];
    assert_eq!(
        header["settings"],
        serde_json::json!({"speed": 2}),
        "defaults recorded"
    );
    assert_eq!(header["event_kinds"].as_array().unwrap().len(), 14);
    fs::write(
        g.join("gruesight.toml"),
        toml.replace("speed = 2", "spede = 3"),
    )
    .unwrap();
    let (_, err) = fails(&["new", g.to_str().unwrap()]);
    assert!(err.contains("unknown setting \"spede\""), "{err}");
}

const STORY: &str = "hold right 25\nhold jump right 1\nhold right 40\nwait 60\nquit\n";

/// A story run under mock `flags` (assisted: the mock only sends ui and sounds there).
fn assisted_story(name: &str, flags: &[&str]) -> (PathBuf, String) {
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
    let run = run_dir(&String::from_utf8(out.stdout).unwrap());
    (g, run)
}

/// `gruesight check <run> args...`: (exit code, stdout, stderr).
fn check(run: &str, args: &[&str]) -> (i32, String, String) {
    let mut a = vec!["check", run];
    a.extend(args);
    let out = pt(&a, "");
    (
        out.status.code().unwrap(),
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

fn report(run: &str) -> serde_json::Value {
    serde_json::from_str(&fs::read_to_string(Path::new(run).join("checks.json")).unwrap()).unwrap()
}

fn check_failed(run: &str) -> Vec<serde_json::Value> {
    lines(run, "trace.jsonl")
        .into_iter()
        .filter(|e| e["kind"] == "check_failed")
        .collect()
}

/// The named check's entry in checks.json.
fn entry(rep: &serde_json::Value, name: &str) -> serde_json::Value {
    rep["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == name)
        .unwrap_or_else(|| panic!("no check {name}"))
        .clone()
}

#[test]
fn clean_story_passes_every_check() {
    let (_, run) = assisted_story("check_clean", &[]);
    let (code, out, err) = check(&run, &[]);
    assert_eq!(code, 0, "{out}{err}");
    let rep = report(&run);
    let checks = rep["checks"].as_array().unwrap();
    assert!(checks.len() >= 11, "{out}");
    for c in checks {
        let name = c["name"].as_str().unwrap();
        assert_eq!(c["status"], "pass", "{name}: {out}");
        assert!(
            out.contains(&format!("{name} ")) && out.contains("pass"),
            "{out}"
        );
    }
    assert!(check_failed(&run).is_empty());
}

#[test]
fn each_check_fires_on_its_mock_fault() {
    // (flags, check that must fire, reason substring, expected exit code)
    let cases: [(&[&str], &str, &str, i32); 11] = [
        (
            &["--teleport-at", "80"],
            "teleport",
            "Hero moved 500 world units",
            1,
        ),
        (
            &["--vanish-at", "20"],
            "story_active",
            "Guard must be on screen but is not drawn",
            1,
        ),
        (
            &["--pop-in"],
            "entrances",
            "Guard claims to enter from the right edge but appears at (150,164)",
            1,
        ),
        (
            &["--overlap"],
            "overlap",
            "'Press X' sits on the face of player",
            1,
        ),
        (
            &["--low-contrast"],
            "contrast",
            "contrast 1.20:1, below 4.5",
            1,
        ),
        (
            &["--grow-at", "30"],
            "proportions",
            "Guard is drawn 16px to 32px tall",
            1,
        ),
        (
            &["--target-offscreen"],
            "objective_target",
            "objective points at gate-key",
            1,
        ),
        (
            &["--banner-stays"],
            "banner",
            "banner 'Watch out!' from scene MARKET STREET outlived it into scene THE GATE",
            1,
        ),
        (
            &["--claim"],
            "claims",
            "line claims two guards; 1 on screen",
            0,
        ),
        (&["--orphan-item"], "coverage", "layout item 'ghost'", 1),
        (
            &["--silent-music"],
            "coverage",
            "sound: music cue 'street'",
            1,
        ),
    ];
    for (i, (flags, name, reason, want_code)) in cases.iter().enumerate() {
        let (_, run) = assisted_story(&format!("check_fault_{i}"), flags);
        let (code, out, err) = check(&run, &[]);
        assert_eq!(code, *want_code, "{flags:?}: {out}{err}");
        let e = entry(&report(&run), name);
        let want_status = if *want_code == 0 { "report" } else { "fail" };
        assert_eq!(e["status"], want_status, "{flags:?}: {out}");
        let findings = e["findings"].as_array().unwrap();
        assert!(
            findings
                .iter()
                .any(|f| f["reason"].as_str().unwrap().contains(reason)),
            "{flags:?}: {findings:?}"
        );
        assert!(
            out.contains(&format!("{name} ")) && out.contains(want_status),
            "{flags:?}: {out}"
        );
        // fail-severity findings are recorded as check_failed events; report-only ones are not
        let evs: Vec<_> = check_failed(&run)
            .into_iter()
            .filter(|e| e["data"]["check"] == *name)
            .collect();
        if *want_code == 0 {
            assert!(evs.is_empty(), "{flags:?}");
        } else {
            assert_eq!(evs.len(), findings.len(), "{flags:?}");
            assert!(
                evs.iter()
                    .any(|e| e["data"]["reason"].as_str().unwrap().contains(reason)
                        && e["data"].get("evidence").is_some()),
                "{flags:?}"
            );
        }
    }
}

#[test]
fn dead_walk_and_stuck_use_checks_config() {
    let g = game("check_thresholds", &[]);
    let toml = fs::read_to_string(g.join("gruesight.toml")).unwrap();
    let gs = g.to_str().unwrap();
    let run = run_dir(&ok(&["new", gs]));
    ok(&["act", &run, "hold", "right", "120"]);
    ok(&["act", &run, "wait", "120"]);

    fs::write(
        g.join("gruesight.toml"),
        format!("{toml}\n[checks]\ndead_walk_px = 30\nstuck_s = 1\n"),
    )
    .unwrap();
    let (code, out, err) = check(&run, &["--only", "dead_walk", "--only", "stuck"]);
    assert_eq!(code, 1, "{out}{err}");
    let rep = report(&run);
    for name in ["dead_walk", "stuck"] {
        assert_eq!(entry(&rep, name)["status"], "fail", "{out}");
        assert!(
            check_failed(&run)
                .iter()
                .any(|e| e["data"]["check"] == name),
            "{name}"
        );
    }

    fs::write(
        g.join("gruesight.toml"),
        format!("{toml}\n[checks]\ndead_walk_pixels = 30\n"),
    )
    .unwrap();
    let (code, _, err) = check(&run, &[]);
    assert_ne!(code, 0);
    assert!(
        err.contains("dead_walk_pixels") || err.contains("unknown field"),
        "{err}"
    );
}

#[test]
fn only_filters_and_check_failed_events_are_replaced() {
    let (_, run) = assisted_story("check_only", &["--low-contrast"]);
    let (code, out, _) = check(&run, &["--only", "contrast"]);
    assert_eq!(code, 1, "{out}");
    assert_eq!(report(&run)["checks"].as_array().unwrap().len(), 1);
    let n = check_failed(&run).len();
    assert!(n > 0);
    check(&run, &["--only", "contrast"]);
    assert_eq!(
        check_failed(&run).len(),
        n,
        "re-running replaces, never duplicates"
    );
    check(&run, &[]);
    let n_all = check_failed(&run).len();
    check(&run, &[]);
    assert_eq!(check_failed(&run).len(), n_all);

    let (code, _, err) = check(&run, &["--only", "nope"]);
    assert_ne!(code, 0);
    assert!(
        err.contains("unknown check \"nope\"")
            && err.contains("teleport")
            && err.contains("coverage"),
        "{err}"
    );
}

#[test]
fn closed_run_with_check_events_still_replays_and_refuses_act() {
    let (_, run) = assisted_story("check_closed", &["--low-contrast"]);
    let (code, ..) = check(&run, &[]);
    assert_eq!(code, 1);
    assert!(!check_failed(&run).is_empty());
    assert!(ok(&["replay", &run]).starts_with("ok:"));
    let (_, err) = fails(&["act", &run, "look"]);
    assert!(err.contains("is closed"), "{err}");
}

#[test]
fn counterfactual_flags_inert_challenge() {
    let (_, run) = assisted_story("check_counterfactual", &["--inert-challenge"]);
    let (code, out, err) = check(&run, &["--counterfactual"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(
        out.contains("song: player input changed no outcome during song (ticks 5..15)"),
        "{out}"
    );
    assert!(out.contains("wall: input mattered (ticks 26..30)"), "{out}");
    assert!(Path::new(&run).join("counterfactual.json").exists());
    let (_, out, _) = check(&run, &["--counterfactual", "26..30"]);
    assert!(out.contains("range: input mattered"), "{out}");
}

#[test]
fn frozen_time_note_and_batching_tip() {
    let g = game("batching_tip", &[]);
    let out = ok(&["new", g.to_str().unwrap()]);
    assert!(
        out.contains("the game is frozen between commands") && out.contains("send one `wait 600`"),
        "{out}"
    );
    let run = run_dir(&out);
    let mut tips = vec![];
    for i in 1..=21 {
        let out = ok(&["act", &run, "wait", "1"]);
        if out.contains("tip: ") {
            tips.push(i);
        }
    }
    assert_eq!(
        tips,
        [11, 21],
        "the tip shows after 10 tiny waits, then every 10th"
    );
    assert!(
        ok(&["act", &run, "hold", "right", "1"])
            .lines()
            .all(|l| !l.starts_with("tip:")),
        "a button press breaks the streak"
    );
    let acts: Vec<_> = lines(&run, "trace.jsonl")
        .into_iter()
        .filter(|e| e["kind"] == "act")
        .collect();
    let tipped: Vec<usize> = acts
        .iter()
        .enumerate()
        .filter(|(_, e)| e["data"]["tip"] == "batch_steps")
        .map(|(i, _)| i + 1)
        .collect();
    assert_eq!(tipped, [11, 21], "the trace records when the tip was shown");
    let help = String::from_utf8(pt(&["--help"], "").stdout).unwrap();
    assert!(
        help.contains("The game is frozen between commands"),
        "{help}"
    );
}

#[test]
fn wait_ticks_and_wait_until() {
    // story + inert challenge: music_cue at tick 1, attempt "song" at 5, success at 15, independent of input
    let g = game("wait_until", &["--inert-challenge"]);
    let run = run_dir(&ok(&["new", g.to_str().unwrap(), "--start", "story"]));
    let out = ok(&["act", &run, "wait-until", "music_cue"]);
    assert!(
        out.starts_with("tick 1\n") && out.contains("stopped by tune at tick 1"),
        "standard kind: {out}"
    );
    let out = ok(&["act", &run, "wait-until", "attempt"]);
    assert!(out.contains("stopped by try at tick 5"), "{out}");
    let out = ok(&["act", &run, "wait-until", "cleared"]);
    assert!(
        out.contains("stopped by cleared at tick 15"),
        "game kind: {out}"
    );
    let out = ok(&["act", &run, "wait-until", "actor_enter", "--max", "60"]);
    assert!(
        out.contains("no actor_enter within 60 ticks (stopped at tick 75)"),
        "{out}"
    );
    let out = ok(&["act", &run, "wait", "30"]);
    assert!(out.starts_with("tick 105\n"), "wait is ticks: {out}");
    let (code, err) = fails(&["act", &run, "wait-until", "nope"]);
    assert_eq!(code, 2);
    assert!(
        err.contains("unknown event kind \"nope\"") && err.contains("standard kinds:"),
        "{err}"
    );
    // recorded as plain buttonless steps, so replay is unchanged
    let frames: Vec<u64> = lines(&run, "inputs.jsonl")
        .iter()
        .map(|i| i["frames"].as_u64().unwrap())
        .collect();
    assert_eq!(frames, [1, 4, 10, 60, 30]);
    assert!(
        lines(&run, "inputs.jsonl")
            .iter()
            .all(|i| i["buttons"] == serde_json::json!([]))
    );
    assert!(ok(&["replay", &run]).starts_with("ok:"));
    let acts: Vec<_> = lines(&run, "trace.jsonl")
        .into_iter()
        .filter(|e| e["kind"] == "act")
        .collect();
    assert_eq!(
        acts[1]["data"]["until"], "attempt",
        "the act event says what it waited for"
    );
}

/// Edit `file` of a fresh story run and replay it: the error text.
fn tampered(name: &str, file: &str, edit: impl Fn(Vec<String>) -> Vec<String>) -> String {
    let run = story_run(name);
    let path = Path::new(&run).join(file);
    let lines: Vec<String> = fs::read_to_string(&path)
        .unwrap()
        .lines()
        .map(String::from)
        .collect();
    fs::write(&path, edit(lines).join("\n") + "\n").unwrap();
    fails(&["replay", &run]).1
}

#[test]
fn replay_fails_on_deleted_hash_lines() {
    // the interval hash at tick 30 (not the first line: every step also ends hashed, so line 2 is its own tick)
    let mid = tampered("tamper_hash_mid", "hashes.jsonl", |l| {
        l.into_iter()
            .filter(|s| !s.starts_with(r#"{"tick":30,"#))
            .collect()
    });
    assert!(mid.contains("no hash recorded at tick"), "{mid}");
    let last = tampered("tamper_hash_last", "hashes.jsonl", |mut l| {
        l.pop();
        l
    });
    assert!(last.contains("not hash-verified"), "{last}");
}

#[test]
fn replay_fails_on_changed_or_added_input() {
    let tail = tampered("tamper_input_tail", "inputs.jsonl", |mut l| {
        l.push(r#"{"buttons":[],"frames":3}"#.into());
        l
    });
    assert!(tail.contains("disagree"), "{tail}");
    let act = tampered("tamper_act", "trace.jsonl", |l| {
        l.into_iter()
            .map(|s| s.replacen(r#""frames":25"#, r#""frames":24"#, 1))
            .collect()
    });
    assert!(act.contains("act at tick"), "{act}");
}

#[test]
fn look_and_quit_add_no_act() {
    // the cycle scripts run `act look` and `act quit` after the player: neither may enter the agent's acts or inputs
    let g = game("look_quit_no_act", &[]);
    let run = run_dir(&ok(&["new", g.to_str().unwrap()]));
    ok(&["act", &run, "hold", "right", "40"]);
    let count = |f: &str, kind: Option<&str>| {
        lines(&run, f)
            .iter()
            .filter(|e| kind.is_none_or(|k| e["kind"] == k))
            .count()
    };
    let before = (
        count("trace.jsonl", Some("act")),
        count("inputs.jsonl", None),
        count("wall.jsonl", None),
    );
    ok(&["act", &run, "look"]);
    ok(&["act", &run, "quit"]);
    assert_eq!(before, (1, 1, 1));
    assert_eq!(
        (
            count("trace.jsonl", Some("act")),
            count("inputs.jsonl", None),
            count("wall.jsonl", None)
        ),
        before
    );
    assert_eq!(
        lines(&run, "trace.jsonl").last().unwrap()["kind"],
        "run_end"
    );
    ok(&["replay", &run]);
}
