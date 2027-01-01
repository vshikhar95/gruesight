//! Fact channels: the told filter, the genre primer, EXPERIENCE lines,
//! the data predicate of `wait-until`/`tap --until` and `autoplay --auto-advance`, against the mock adapter.

use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_gruesight");

/// A game dir: the mock adapter with `flags`, a recording mock policy and the mock planner.
fn setup(name: &str, flags: &[&str]) -> PathBuf {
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
        cmd("mock_adapter.py", flags),
        cmd("mock_policy.py", &["--record"]),
        cmd("mock_planner.py", &[]),
    );
    fs::write(dir.join("gruesight.toml"), toml).unwrap();
    dir
}

fn pt(args: &[&str]) -> Output {
    Command::new(BIN).args(args).output().unwrap()
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn ok(args: &[&str]) -> String {
    let o = pt(args);
    assert!(
        o.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    out(&o)
}

fn run_of(stdout: &str) -> String {
    stdout
        .lines()
        .find_map(|l| l.strip_prefix("run "))
        .unwrap()
        .to_string()
}

fn header(run: &str) -> Value {
    serde_json::from_str(
        fs::read_to_string(Path::new(run).join("trace.jsonl"))
            .unwrap()
            .lines()
            .next()
            .unwrap(),
    )
    .unwrap()
}

fn events(run: &str, kind: &str) -> Vec<Value> {
    fs::read_to_string(Path::new(run).join("trace.jsonl"))
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .filter(|v| v["type"] == "event" && v["kind"] == kind)
        .collect()
}

fn jsonl(p: &Path) -> Vec<Value> {
    fs::read_to_string(p)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

const TOLD_HINT: &str = "told: the hero jumps 15 units high";
const TOLD_LINE: &str = "Ledge reach: about 1.5 tiles.";
const PRIMER: &str =
    "In platformers, holding jump longer usually goes higher; try things to learn the controls.";

#[test]
fn told_text_shows_only_with_the_told_channel_and_the_primer_always() {
    let g = setup("facts_told", &["--flights", "--told"]);
    let g = g.to_str().unwrap();
    let new = |extra: &[&str]| {
        let mut a = vec!["new", g, "--start", "level1"];
        a.extend(extra);
        out(&pt(&a))
    };
    // blind: neither the told hint nor the told line; the interface hint and the primer stay
    let blind = new(&["--mode", "blind"]);
    assert!(
        blind.contains("hint: the hero moves 2 px per frame"),
        "{blind}"
    );
    assert!(
        !blind.contains(TOLD_HINT) && !blind.contains(TOLD_LINE),
        "{blind}"
    );
    assert!(
        blind.contains(&format!("primer [profile]: {PRIMER}")),
        "{blind}"
    );
    assert_eq!(
        header(&run_of(&blind))["facts"],
        serde_json::json!(["experience"])
    );
    assert_eq!(header(&run_of(&blind))["profile"], "platformer/0");
    // assisted: on by default
    let assisted = new(&["--mode", "assisted"]);
    assert!(
        assisted.contains(&format!("hint: {TOLD_HINT}")) && assisted.contains(TOLD_LINE),
        "{assisted}"
    );
    assert_eq!(
        header(&run_of(&assisted))["facts"],
        serde_json::json!(["experience", "told"])
    );
    // strict: no hints at all (authored by definition), no told line, the primer stays (it is `profile`, not authored)
    let strict = new(&["--mode", "assisted", "--strict"]);
    assert!(
        !strict.contains("hint:") && !strict.contains(TOLD_LINE),
        "{strict}"
    );
    assert!(strict.contains("primer [profile]"), "{strict}");
    // overrides: --facts told in blind shows them, --facts none in assisted hides them and the EXPERIENCE channel
    let blind_told = new(&["--mode", "blind", "--facts", "told"]);
    assert!(
        blind_told.contains(TOLD_HINT) && blind_told.contains(TOLD_LINE),
        "{blind_told}"
    );
    let none = new(&["--mode", "assisted", "--facts", "none"]);
    assert!(
        !none.contains(TOLD_HINT) && !none.contains(TOLD_LINE) && !none.contains("EXPERIENCE"),
        "{none}"
    );
    assert!(none.contains("primer [profile]"));
    assert_eq!(header(&run_of(&none))["facts"], serde_json::json!([]));
    assert!(!pt(&["new", g, "--facts", "oracle"]).status.success());
    assert!(!pt(&["new", g, "--facts", "bogus"]).status.success());

    // act reads the run's recorded channels; --facts overrides one call
    let run = run_of(&blind);
    assert!(!ok(&["act", &run, "look"]).contains(TOLD_LINE));
    assert!(ok(&["act", &run, "--facts", "told", "look"]).contains(TOLD_LINE));
    // look json drops the hidden line too
    let json = ok(&["act", &run, "look", "json"]);
    assert!(
        !json.contains("Ledge reach") && json.contains("EXPERIENCE jumps: none yet"),
        "{json}"
    );
}

#[test]
fn told_file_replaces_told_hints_and_help_shows_the_preamble_on_forks_and_resumes() {
    let g = setup("facts_told_file", &["--flights", "--told"]);
    let g = g.to_str().unwrap();
    let tf = Path::new(env!("CARGO_TARGET_TMPDIR")).join("facts_told_file.txt");
    fs::write(&tf, "the hero jumps 5 units high\n\ntold: and is slow\n").unwrap();
    let wrong = "told: the hero jumps 5 units high";
    let new = ok(&[
        "new",
        g,
        "--start",
        "level1",
        "--facts",
        "told",
        "--told-file",
        tf.to_str().unwrap(),
    ]);
    assert!(
        new.contains(&format!("hint: {wrong}")) && new.contains("hint: told: and is slow"),
        "{new}"
    );
    assert!(
        !new.contains(TOLD_HINT) && new.contains("hint: the hero moves 2 px per frame"),
        "{new}"
    );
    let run = run_of(&new);
    let h = header(&run);
    assert_eq!(h["told_override"]["lines"], 2);
    assert_eq!(h["told_override"]["sha256"].as_str().unwrap().len(), 64);
    assert_eq!(h["hints"][1], wrong, "{h}");
    // a resume re-spawns the adapter with its real hints; `help` still shows the override, plus the primer
    let help = ok(&["act", &run, "help"]);
    assert!(
        help.contains(&format!("hint: {wrong}"))
            && !help.contains(TOLD_HINT)
            && help.contains("primer [profile]"),
        "{help}"
    );
    // the adapter's own told perception line states the true number, so the override hides it (also under --facts told)
    assert!(
        !ok(&["act", &run, "look"]).contains(TOLD_LINE)
            && !ok(&["act", &run, "--facts", "told", "look"]).contains(TOLD_LINE)
    );
    // a fork inherits the header, so the override and the facts
    ok(&["act", &run, "wait 3"]);
    let f = run_of(&ok(&[
        "fork",
        &run,
        "--at",
        "3",
        "--out",
        &format!("{run}-f3"),
    ]));
    assert_eq!(header(&f)["told_override"], h["told_override"]);
    assert!(ok(&["act", &f, "help"]).contains(&format!("hint: {wrong}")));
    // without told the override stays hidden; without a file nothing is tagged
    let n = run_of(&ok(&[
        "new",
        g,
        "--start",
        "level1",
        "--told-file",
        tf.to_str().unwrap(),
    ]));
    let nh = ok(&["act", &n, "help"]);
    assert!(
        !nh.contains("jumps 5 units") && nh.contains("hint: the hero moves 2 px per frame"),
        "{nh}"
    );
    let plain = run_of(&ok(&["new", g, "--start", "level1", "--facts", "told"]));
    assert!(
        header(&plain).get("told_override").is_none()
            && ok(&["act", &plain, "look"]).contains(TOLD_LINE)
    );
    assert!(ok(&["act", &plain, "help"]).contains(TOLD_HINT));
    assert!(
        !pt(&["new", g, "--told-file", "/nonexistent/x.txt"])
            .status
            .success()
    );
}

#[test]
fn a_game_without_the_flight_kinds_shows_no_primer_and_no_experience() {
    let g = setup("facts_plain", &[]);
    let o = out(&pt(&["new", g.to_str().unwrap(), "--start", "level1"]));
    assert!(!o.contains("primer") && !o.contains("EXPERIENCE"), "{o}");
    assert!(header(&run_of(&o)).get("profile").is_none());
    // an explicit profile key turns the primer on without the flight kinds
    fs::write(
        g.join("gruesight.toml"),
        format!(
            "profile = \"platformer/0\"\n{}",
            fs::read_to_string(g.join("gruesight.toml")).unwrap()
        ),
    )
    .unwrap();
    let o = out(&pt(&["new", g.to_str().unwrap(), "--start", "level1"]));
    assert!(
        o.contains("primer [profile]") && !o.contains("EXPERIENCE"),
        "{o}"
    );
}

#[test]
fn experience_lines_count_frames_buckets_and_mark_the_best() {
    let g = setup("facts_exp", &["--flights"]);
    let run = run_of(&ok(&["new", g.to_str().unwrap(), "--start", "level1"]));
    assert!(ok(&["act", &run, "look"]).contains("EXPERIENCE jumps: none yet"));
    // a 1-frame tap, then a 6-frame hold with right held; every flight is 11 ticks long in the mock
    ok(&["act", &run, "wait 10"]);
    ok(&["act", &run, "hold jump 1"]);
    ok(&["act", &run, "wait 20"]);
    // the flight is not closed yet at the takeoff tick: not shown
    let mid = ok(&["act", &run, "hold right jump 3"]);
    assert!(mid.contains("EXPERIENCE jumps (3 per hold, best marked *): held 1 frame: rose 1.5 tiles*, 0.0 tiles across."), "{mid}");
    let text = ok(&["act", &run, "wait 30"]);
    assert!(
        text.contains("EXPERIENCE jumps (3 per hold, best marked *): held 1 frame: rose 1.5 tiles*, 0.0 tiles across; held 3 frames: rose 1.5 tiles, 0.6 tiles across."),
        "{text}"
    );
    // the flight events are not printed: they are the EXPERIENCE line's business
    assert!(
        !text.contains("event ") || !text.contains("takeoff"),
        "{text}"
    );
    ok(&["replay", &run]);
    // the run line: the grounded stretch between a landing and the next takeoff, with one constant horizontal button
    let run = run_of(&ok(&["new", g.to_str().unwrap(), "--start", "level1"]));
    let text = ok(&[
        "act",
        &run,
        "hold jump 1; wait 10; hold right 12; hold right jump 1; wait 15",
    ]);
    assert!(
        text.contains("EXPERIENCE run: 12 frames covered 2.4 tiles"),
        "{text}"
    );
    // a stretch with idle ticks in it is not a constant run: the line is absent
    let run = run_of(&ok(&["new", g.to_str().unwrap(), "--start", "level1"]));
    let text = ok(&[
        "act",
        &run,
        "hold jump 1; wait 40 ; hold right 12; hold right jump 1; wait 15",
    ]);
    assert!(!text.contains("EXPERIENCE run: 12"), "{text}");
}

/// Flights are not progress: the projections, the stuck/activity checks, export `outcome` and the deltas leave them out.
#[test]
fn experience_kinds_are_excluded_from_progress_consumers() {
    let g = setup("facts_excl", &["--flights"]);
    let g = g.to_str().unwrap();
    let run = run_of(&ok(&["new", g, "--start", "level1"]));
    ok(&["act", &run, "hold jump 1; wait 30"]);
    let kinds: Vec<String> = ["takeoff", "apex", "land"]
        .iter()
        .filter(|k| !events(&run, k).is_empty())
        .map(|k| k.to_string())
        .collect();
    assert_eq!(
        kinds,
        ["takeoff", "apex", "land"],
        "the flights are in the trace"
    );
    for proj in ["timeline", "gameplay"] {
        let md = ok(&["project", &run, proj]);
        assert!(
            !md.contains("takeoff") && !md.contains("\"flight\""),
            "{proj}: {md}"
        );
    }
    let exp = Path::new(env!("CARGO_TARGET_TMPDIR")).join("facts_excl_export");
    ok(&["export-imitation", &run, "--out", exp.to_str().unwrap()]);
    let ex = jsonl(&exp.join("examples.jsonl"));
    assert!(
        ex.iter()
            .all(|e| !e["outcome"].to_string().contains("takeoff")
                && !e["outcome"].to_string().contains("land")),
        "{ex:?}"
    );
    assert!(
        ex[0]["outcome"].to_string().contains("jump"),
        "game events stay: {}",
        ex[0]["outcome"]
    );
    // autoplay: deltas carry no flight events
    let a = ok(&[
        "autoplay",
        g,
        "--start",
        "level1",
        "--policy",
        "mock",
        "--max-time",
        "3s",
    ]);
    let ar = run_of(&a);
    let inputs = jsonl(&Path::new(&ar).join("autoplay/policy-inputs.jsonl"));
    let deltas = inputs
        .iter()
        .map(|i| i["deltas"].to_string())
        .collect::<String>();
    assert!(
        deltas.contains("jump")
            && !deltas.contains("takeoff")
            && !deltas.contains("land")
            && !deltas.contains("apex"),
        "{deltas}"
    );
}

/// The test the spec asks for: the text the policy was given live equals the text rebuilt by replay, at a
/// fork point and across an autoplay resume.
#[test]
fn live_experience_text_equals_the_replay_rebuilt_text() {
    let g = setup("facts_live", &["--flights"]);
    let g = g.to_str().unwrap();
    let a = ok(&[
        "autoplay",
        g,
        "--start",
        "level1",
        "--policy",
        "mock",
        "--max-time",
        "4s",
    ]);
    let run = run_of(&a);
    // resume: a second invocation continues the same run (a new config segment)
    ok(&["autoplay", &run, "--policy", "mock", "--max-time", "3s"]);
    let live = jsonl(&Path::new(&run).join("autoplay/policy-inputs.jsonl"));
    let exp = Path::new(env!("CARGO_TARGET_TMPDIR")).join("facts_live_export");
    ok(&["export-imitation", &run, "--out", exp.to_str().unwrap()]);
    let rebuilt = jsonl(&exp.join("examples.jsonl"));
    assert_eq!(live.len(), rebuilt.len());
    assert!(live.len() > 20);
    for (l, r) in live.iter().zip(&rebuilt) {
        assert_eq!(l["tick"], r["tick"]);
        assert_eq!(
            l["observation"]["text"], r["observation"]["text"],
            "tick {}",
            l["tick"]
        );
        assert_eq!(l["primer"]["text"], r["primer"]);
    }
    let texts: String = live
        .iter()
        .map(|l| l["observation"]["text"].as_str().unwrap().to_string())
        .collect();
    assert!(
        texts.contains("EXPERIENCE jumps (3 per hold, best marked *): held ")
            && texts.contains("yes at 0.25 s"),
        "{texts}"
    );
    // the cold start is also in the log: before the first flight lands
    assert!(
        live[0]["observation"]["text"]
            .as_str()
            .unwrap()
            .contains("EXPERIENCE jumps: none yet")
    );
}

/// A fork keeps the inherited window: at every fork point the fork's `look` equals what the parent showed live at that tick.
#[test]
fn fork_point_text_equals_the_live_text() {
    let g = setup("facts_fork", &["--flights"]);
    let run = run_of(&ok(&["new", g.to_str().unwrap(), "--start", "level1"]));
    let mut seen: Vec<(u64, String)> = vec![];
    for cmd in [
        "wait 4",
        "hold jump 1",
        "wait 20",
        "hold right jump 4",
        "wait 25",
        "hold jump 8",
        "hold right 20",
    ] {
        ok(&["act", &run, cmd]);
        let look = ok(&["act", &run, "look"]);
        let tick: u64 = ok(&["act", &run, "hash"])
            .split_whitespace()
            .nth(1)
            .unwrap()
            .parse()
            .unwrap();
        seen.push((tick, look));
    }
    assert!(
        seen.iter().any(|(_, t)| t.contains("held 1 frame")),
        "{seen:?}"
    );
    for (tick, live) in seen {
        let f = run_of(&ok(&[
            "fork",
            &run,
            "--at",
            &tick.to_string(),
            "--out",
            &format!("{run}-f{tick}"),
        ]));
        assert_eq!(ok(&["act", &f, "look"]), live, "fork at {tick}");
        ok(&["replay", &f]);
    }
}

#[test]
fn replay_against_head_counts_new_flight_events_as_added() {
    let g = setup("facts_head", &[]);
    let run = run_of(&ok(&["new", g.to_str().unwrap(), "--start", "level1"]));
    ok(&["act", &run, "hold jump 1; wait 30"]);
    // HEAD's adapter now emits the experimental events; the recording does not declare them
    let toml = fs::read_to_string(g.join("gruesight.toml"))
        .unwrap()
        .replace("mock_adapter.py\"", "mock_adapter.py\", \"--flights\"");
    fs::write(g.join("gruesight.toml"), toml).unwrap();
    let o = ok(&["replay", &run, "--against-head"]);
    assert!(
        o.contains("ok (against HEAD")
            && o.contains("added (not a regression)")
            && o.contains("takeoff x1")
            && o.contains("land x1"),
        "{o}"
    );
    // a recording that declares them compares them like any event
    let run2 = run_of(&ok(&["new", g.to_str().unwrap(), "--start", "level1"]));
    ok(&["act", &run2, "hold jump 1; wait 30"]);
    let o = ok(&["replay", &run2, "--against-head"]);
    assert!(!o.contains("added"), "{o}");
}

#[test]
fn a_data_predicate_stops_wait_until_and_tap() {
    let g = setup("facts_pred", &[]);
    let g = g.to_str().unwrap();
    // the second coin is at 40: x reaches it after 20 ticks of walking
    let run = run_of(&ok(&["new", g, "--start", "pages"]));
    let hit = ok(&["act", &run, "wait-until", "say[page=1]", "--max", "300"]);
    assert!(hit.contains("stopped by say at tick"), "{hit}");
    let miss = ok(&["act", &run, "wait-until", "say[page=9]", "--max", "30"]);
    assert!(miss.contains("no say[page=9] within"), "{miss}");
    // a malformed condition is a usage error: nothing recorded
    assert_eq!(
        pt(&["act", &run, "wait-until", "say[page]"]).status.code(),
        Some(2)
    );
    assert_eq!(
        pt(&["act", &run, "wait-until", "nosuch[page=1]"])
            .status
            .code(),
        Some(2)
    );
    // tap --until with a condition: the pages start says page 1, 2, 3 and stops at page 2
    let run = run_of(&ok(&["new", g, "--start", "pages"]));
    let t = ok(&["act", &run, "tap", "jump", "--until", "say[page=2]"]);
    assert!(t.contains("(page 2)") || t.contains("(page 2/3)"), "{t}");
    assert!(t.contains("stopped by say at tick"), "{t}");
    assert!(!t.contains("(page 3"), "{t}");
}

#[test]
fn a_step_budget_spent_during_auto_advance_ends_autoplay_cleanly() {
    let g = setup("facts_adv_budget", &["--dialogue-ui"]);
    fs::write(g.join("budget.toml"), "[store]\nstep_budget = 4\n").unwrap();
    let g = g.to_str().unwrap();
    let cfg = format!("{g}/budget.toml");
    let a = pt(&[
        "autoplay",
        g,
        "--start",
        "pages",
        "--policy",
        "mock",
        "--max-time",
        "2s",
        "--auto-advance",
        "jump",
        "--action-space",
        "buttons",
        "--config",
        &cfg,
    ]);
    assert!(a.status.success(), "{}", String::from_utf8_lossy(&a.stderr));
    assert!(
        out(&a).contains("the step budget ended the run at tick "),
        "{}",
        out(&a)
    );
    let run = run_of(&out(&a));
    let last = fs::read_to_string(Path::new(&run).join("trace.jsonl"))
        .unwrap()
        .lines()
        .last()
        .unwrap()
        .to_string();
    assert!(last.contains("step_budget"), "{last}");
}

#[test]
fn auto_advance_presses_through_dialogue_but_makes_no_decisions_there() {
    let g = setup("facts_adv", &["--dialogue-ui"]);
    let g = g.to_str().unwrap();
    let a = pt(&[
        "autoplay",
        g,
        "--start",
        "pages",
        "--policy",
        "mock",
        "--max-time",
        "2s",
        "--auto-advance",
        "jump",
        "--action-space",
        "buttons",
    ]);
    assert!(a.status.success(), "{}", String::from_utf8_lossy(&a.stderr));
    let stdout = out(&a);
    let run = run_of(&stdout);
    assert!(stdout.contains("auto-advance:"), "{stdout}");
    // the opening dialogue ran by itself: control returns, then the policy decides
    let objective: u64 = events(&run, "aim")
        .iter()
        .find(|e| e["data"]["text"] == "Control returns")
        .unwrap()["tick"]
        .as_u64()
        .unwrap();
    let decisions = events(&run, "decision");
    assert_eq!(decisions.len(), 8, "2 s of policy time at 0.25 s");
    assert!(
        decisions
            .iter()
            .all(|d| d["tick"].as_u64().unwrap() >= objective),
        "no decision before control returns ({objective})"
    );
    // the harness's presses are acts tagged as such; the policy's are not
    let acts = events(&run, "act");
    let harness = acts
        .iter()
        .filter(|a| a["data"]["source"] == "harness")
        .count();
    assert!(harness > 5 && acts.len() > harness);
    // (the last press's release frame still belongs to the harness)
    assert!(
        acts.iter()
            .filter(|a| a["tick"].as_u64().unwrap() >= objective + 2)
            .all(|a| a["data"]["source"].is_null())
    );
    // recorded as a mode in the header and every segment
    assert_eq!(header(&run)["auto_advance"], "jump");
    let cfg: Value = serde_json::from_str(
        &fs::read_to_string(Path::new(&run).join("autoplay/config.json")).unwrap(),
    )
    .unwrap();
    let segs = cfg["segments"].as_array().unwrap();
    assert!(segs.len() >= 2 && segs.iter().all(|s| s["auto_advance"] == "jump"));
    let from = segs.last().unwrap()["from_tick"].as_u64().unwrap();
    assert!(
        (objective..=objective + 2).contains(&from),
        "{from} vs {objective}"
    );
    // export: one example per decision, none for harness presses
    let exp = Path::new(env!("CARGO_TARGET_TMPDIR")).join("facts_adv_export");
    ok(&["export-imitation", &run, "--out", exp.to_str().unwrap()]);
    let ex = jsonl(&exp.join("examples.jsonl"));
    assert_eq!(ex.len(), 8);
    assert!(ex.iter().all(|e| e["source"] == "autoplay"));
    // and the live policy inputs equal the rebuilt ones (a segment boundary behaves like a resume)
    let live = jsonl(&Path::new(&run).join("autoplay/policy-inputs.jsonl"));
    assert_eq!(live.len(), ex.len());
    for (l, r) in live.iter().zip(&ex) {
        assert_eq!(l["observation"]["text"], r["observation"]["text"]);
        assert_eq!(l["goal"], r["goal"]);
    }
    ok(&["replay", &run]);
    // off by default: without the flag the policy plays the dialogue itself and decides from tick 0
    let b = pt(&[
        "autoplay",
        g,
        "--start",
        "pages",
        "--policy",
        "mock",
        "--max-time",
        "1s",
        "--action-space",
        "buttons",
    ]);
    assert!(b.status.success());
    let r2 = run_of(&out(&b));
    assert_eq!(events(&r2, "decision")[0]["tick"], 0);
    assert!(header(&r2).get("auto_advance").is_none());
    assert!(
        events(&r2, "act")
            .iter()
            .all(|a| a["data"]["source"].is_null())
    );
}

#[test]
fn lint_warns_about_told_tags_without_failing() {
    let g = setup("facts_lint", &["--bad-told"]);
    let o = pt(&["lint", g.to_str().unwrap()]);
    let text = out(&o);
    assert!(o.status.success(), "{text}");
    // the near-miss hint, the near-miss rule, and the untagged "2 px per frame" hint
    assert!(
        text.contains("! warning: hint \"Told: the hero is quick\" looks like a tag"),
        "{text}"
    );
    assert!(
        text.contains("line rule \" told: from constants\" looks like a tag"),
        "{text}"
    );
    assert!(
        text.contains(
            "hint \"the hero moves 2 px per frame while right is held\" has a number next to a unit"
        ),
        "{text}"
    );
    // a clean, tagged adapter has none of them
    let g = setup("facts_lint_ok", &["--told"]);
    let text = out(&pt(&["lint", g.to_str().unwrap()]));
    assert!(
        !text.contains("looks like a tag") && !text.contains("told: the hero jumps"),
        "{text}"
    );
}

#[test]
fn adapter_stderr_goes_to_the_file_named_by_the_env_var() {
    let g = setup("facts_stderr", &["--noisy"]);
    let g = g.to_str().unwrap();
    let log = Path::new(env!("CARGO_TARGET_TMPDIR")).join("facts_stderr.log");
    let _ = fs::remove_file(&log);
    let quiet = Command::new(BIN)
        .env("GRUESIGHT_ADAPTER_STDERR", &log)
        .args(["new", g, "--start", "level1"])
        .output()
        .unwrap();
    assert!(quiet.status.success() && !String::from_utf8_lossy(&quiet.stderr).contains("NOISE"));
    assert!(
        fs::read_to_string(&log)
            .unwrap()
            .contains("NOISE from the adapter")
    );
    // default: inherited
    let loud = pt(&["new", g, "--start", "level1"]);
    assert!(String::from_utf8_lossy(&loud.stderr).contains("NOISE"));
}

/// `act --experience-since-fork`: a fork shows only its own jumps (replay and daemon paths); off, nothing changes.
#[test]
fn since_fork_hides_inherited_jumps() {
    let g = setup("facts_since", &["--flights"]);
    let run = run_of(&ok(&["new", g.to_str().unwrap(), "--start", "level1"]));
    ok(&["act", &run, "wait 4"]);
    ok(&["act", &run, "hold jump 1"]);
    ok(&["act", &run, "wait 20"]);
    let tick: u64 = ok(&["act", &run, "hash"])
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let f = run_of(&ok(&[
        "fork",
        &run,
        "--at",
        &tick.to_string(),
        "--out",
        &format!("{run}-f"),
    ]));
    assert!(ok(&["act", &f, "look"]).contains("held 1 frame"));
    let flagged = ok(&["act", &f, "--experience-since-fork", "look"]);
    assert!(flagged.contains("EXPERIENCE jumps: none yet"), "{flagged}");
    // own jump after the fork: only it shows, with the flag
    ok(&["act", &f, "hold right jump 4"]);
    ok(&["act", &f, "wait 25"]);
    let (plain, flagged) = (
        ok(&["act", &f, "look"]),
        ok(&["act", &f, "--experience-since-fork", "look"]),
    );
    assert!(
        plain.contains("held 1 frame") && plain.contains("held 4 frames"),
        "{plain}"
    );
    assert!(
        !flagged.contains("held 1 frame") && flagged.contains("held 4 frames"),
        "{flagged}"
    );
    // not a fork: the flag changes nothing
    assert_eq!(
        ok(&["act", &run, "look"]),
        ok(&["act", &run, "--experience-since-fork", "look"])
    );
    // through the daemon: same text as replay
    ok(&["daemon", "start", &f]);
    let via = ok(&["act", &f, "--experience-since-fork", "look"]);
    let _ = pt(&["daemon", "stop", &f]);
    assert_eq!(via, flagged);
}
