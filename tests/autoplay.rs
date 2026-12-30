//! `playtrace autoplay` against the mock adapter, policy and planner.

use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_playtrace");

/// A game dir with the mock adapter and `[policies.mock]` / `[planners.mock]` plugins.
fn setup(name: &str, policy_flags: &[&str], planner_flags: &[&str], extra_toml: &str) -> PathBuf {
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
        "adapter = [{}]\nhash_interval = 30\n\n[settings]\nspeed = 2\n\n[policies.mock]\ncmd = [{}]\nmodel = \"mock-1\"\n\n[planners.mock]\ncmd = [{}]\n\n{extra_toml}",
        cmd("mock_adapter.py", &[]),
        cmd("mock_policy.py", policy_flags),
        cmd("mock_planner.py", planner_flags),
    );
    fs::write(dir.join("playtrace.toml"), toml).unwrap();
    dir
}

fn pt(args: &[&str]) -> Output {
    Command::new(BIN).args(args).output().unwrap()
}

fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

fn ok(o: &Output) {
    assert!(o.status.success(), "{}", err(o));
}

/// Autoplay on the story start; returns the run dir (from the `run` line).
fn autoplay(target: &Path, extra: &[&str]) -> (Output, PathBuf) {
    let mut a = vec![
        "autoplay",
        target.to_str().unwrap(),
        "--start",
        "story",
        "--mode",
        "assisted",
        "--policy",
        "mock",
    ];
    if !extra.contains(&"--action-space") {
        a.extend(["--action-space", "combos"]); // the old tests are combos tests; buttons tests pass --action-space buttons
    }
    a.extend(extra);
    let o = pt(&a);
    let stdout = String::from_utf8_lossy(&o.stdout).into_owned();
    let run = stdout
        .lines()
        .find_map(|l| l.strip_prefix("run "))
        .map(PathBuf::from)
        .unwrap_or_else(|| target.to_path_buf());
    (o, run)
}

/// Core events of one kind from the trace, as (tick, data).
fn core(run: &Path, kind: &str) -> Vec<(u64, Value)> {
    fs::read_to_string(run.join("trace.jsonl"))
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .filter(|v| v["type"] == "event" && v["kind"] == kind)
        .map(|v| (v["tick"].as_u64().unwrap(), v["data"].clone()))
        .collect()
}

fn json(p: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(p).unwrap_or_else(|e| panic!("{}: {e}", p.display())))
        .unwrap()
}

fn replays(run: &Path) {
    ok(&pt(&["replay", run.to_str().unwrap()]));
}

#[test]
fn cadence_and_stale_observation() {
    let g = setup("ap_cadence", &[], &[], "");
    // 5 s at 0.25 s = 20 decisions; reaction 0.2 s = 12 frames of 15.
    let (o, run) = autoplay(&g, &["--max-time", "5s"]);
    ok(&o);
    let d = core(&run, "decision");
    assert_eq!(d.len(), 20);
    let ticks: Vec<u64> = d.iter().map(|(t, _)| *t).collect();
    assert_eq!(ticks, (0..20).map(|i| i * 15).collect::<Vec<u64>>());
    assert_eq!(d[0].1["action"], "right");
    assert_eq!(d[0].1["policy"], "mock");
    assert!(d[0].1["latency_ms"].is_u64());
    let last = *ticks.last().unwrap();
    let input = json(&run.join("autoplay/policy-input.json"));
    assert_eq!(input["tick"], last);
    assert_eq!(input["observation"]["tick"], last - 12);
    assert_eq!(input["actions"][0], "none");
    assert_eq!(input["actions"][1], "keep");
    assert!(
        input["actions"]
            .as_array()
            .unwrap()
            .contains(&Value::from("right+jump"))
    );
    // inputs are ordinary steps: 3 frames then 12 per interval; the run is open and replays
    let inputs = fs::read_to_string(run.join("inputs.jsonl")).unwrap();
    assert_eq!(inputs.lines().count(), 40);
    assert!(inputs.starts_with(
        "{\"buttons\":[\"right\"],\"frames\":3}\n{\"buttons\":[\"right\"],\"frames\":12}"
    ));
    replays(&run);
    let stdout = String::from_utf8_lossy(&o.stdout);
    assert!(
        stdout.contains("autoplay: 20 decisions (0 invalid"),
        "{stdout}"
    );
}

#[test]
fn invalid_output_keeps_the_last_action() {
    let g = setup("ap_invalid", &["--invalid-every", "3"], &[], "");
    let (o, run) = autoplay(&g, &["--max-time", "5s"]);
    ok(&o);
    let d = core(&run, "decision");
    assert_eq!(d.len(), 20);
    let bad: Vec<usize> = d
        .iter()
        .enumerate()
        .filter(|(_, (_, x))| x["invalid"] == true)
        .map(|(i, _)| i)
        .collect();
    assert_eq!(bad, [2, 5, 8, 11, 14, 17]);
    for i in bad {
        assert_eq!(d[i].1["action"], "keep");
        // the raw reply may hold reasoning text: only its length is kept by default
        assert_eq!(d[i].1["invalid_len"], "{\"action\": \"fly\"}".len());
        assert!(d[i].1.get("invalid_raw").is_none());
        assert_eq!(
            d[i].1["buttons"],
            d[i - 1].1["buttons"],
            "keep repeats the last applied action"
        );
    }
    assert!(String::from_utf8_lossy(&o.stdout).contains("6 invalid"));
    replays(&run);
}

#[test]
fn every_plugin_reply_is_a_stored_turn_once_the_run_is_closed() {
    let usage = r#"{"model":"m-1","input_tokens":9,"output_tokens":1,"cost_usd":0.00002}"#;
    let g = setup(
        "ap_turns",
        &["--usage", usage, "--invalid-every", "3"],
        &[],
        "",
    );
    let (o, run) = autoplay(&g, &["--max-time", "1s", "--planner", "mock"]);
    ok(&o);
    // the code that asks the model is kept with the run, and the segment names it
    let seg = &serde_json::from_str::<Value>(
        &fs::read_to_string(run.join("autoplay/config.json")).unwrap(),
    )
    .unwrap()["segments"][0];
    for (cmd, script) in [
        (&seg["policy_cmd"], "mock_policy.py"),
        (&seg["planner"]["cmd"], "mock_planner.py"),
    ] {
        let kept = cmd[1].as_str().unwrap();
        assert!(
            cmd[0] == "python3" && kept.starts_with("plugins/") && kept.ends_with(script),
            "{cmd}"
        );
        assert_eq!(
            fs::read(run.join("autoplay").join(kept)).unwrap(),
            fs::read(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("tests")
                    .join(script)
            )
            .unwrap()
        );
    }
    let f = pt(&["fork", run.to_str().unwrap(), "--at", "30"]);
    ok(&f);
    let child = String::from_utf8_lossy(&f.stdout)
        .lines()
        .find_map(|l| l.strip_prefix("run ").map(PathBuf::from))
        .unwrap();
    assert!(
        child
            .join("autoplay")
            .join(seg["policy_cmd"][1].as_str().unwrap())
            .is_file(),
        "a fork keeps the scripts its segments name"
    );
    type Row = (
        String,
        u64,
        Option<String>,
        Option<u64>,
        Option<String>,
        Option<u64>,
    );
    let rows = || -> Vec<Row> {
        let c = rusqlite::Connection::open(g.join("runs/playtrace.db")).unwrap();
        let mut q = c.prepare("SELECT role, tick, model_reported, cost_micro_usd, reply_text, step_seq FROM model_turns ORDER BY n").unwrap();
        q.query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
    };
    assert!(rows().is_empty(), "the run is still open");
    ok(&pt(&["close", run.to_str().unwrap(), "--reason", "quit"]));
    let t = rows();
    let policy: Vec<_> = t.iter().filter(|t| t.0 == "policy").collect();
    assert_eq!((policy.len(), t[0].0.as_str(), t[0].1), (4, "planner", 0));
    assert!(
        t[0].4.as_ref().unwrap().contains("walk right") && t[0].5.is_none(),
        "a goal steps nothing"
    );
    assert_eq!(
        (policy[1].1, policy[1].2.as_deref(), policy[1].3),
        (15, Some("m-1"), Some(20))
    );
    assert!(
        policy[1].4.as_ref().unwrap().starts_with("{\"action\":")
            && !policy[1].4.as_ref().unwrap().contains("usage")
    );
    assert_eq!(
        policy[2].4, None,
        "an unusable reply is counted, its text is not kept"
    );
    // each decision points at the step that began on its tick
    let c = rusqlite::Connection::open(g.join("runs/playtrace.db")).unwrap();
    for p in policy {
        assert_eq!(
            c.query_row(
                "SELECT tick_before FROM steps WHERE seq = ?1",
                [p.5.unwrap()],
                |r| r.get::<_, u64>(0)
            )
            .unwrap(),
            p.1
        );
    }
}

#[test]
fn planner_triggers_goal_events_and_projection() {
    let g = setup("ap_planner", &[], &[], "");
    let (o, run) = autoplay(
        &g,
        &[
            "--max-time",
            "5s",
            "--planner",
            "mock",
            "--planner-every",
            "1s",
        ],
    );
    ok(&o);
    let goals = core(&run, "goal");
    let triggers: Vec<&str> = goals
        .iter()
        .map(|(_, d)| d["trigger"].as_str().unwrap())
        .collect();
    assert_eq!(triggers[0], "start");
    assert_eq!(goals[0].0, 0);
    assert_eq!(goals[0].1["text"], "walk right to the gate");
    assert_eq!(goals[0].1["planner"], "mock");
    // the story's scene event at tick 1 fires `scene` at the next decision
    assert_eq!(triggers[1], "scene");
    assert_eq!(goals[1].0, 15);
    assert!(triggers.contains(&"every"));
    // a fall seen in the deltas turns the goal into "jump the wall", and the policy follows it
    assert!(goals.iter().any(|(_, d)| d["text"] == "jump the wall"));
    assert!(
        goals
            .iter()
            .all(|(_, d)| d["summary"].as_str().unwrap().starts_with("seen"))
    );
    let plan = json(&run.join("autoplay/planner-input.json"));
    assert!(
        plan["observation"]["tick"].as_u64().unwrap() == plan["tick"].as_u64().unwrap(),
        "the planner sees the current perception"
    );
    assert!(plan["recent_decisions"].as_array().unwrap().len() <= 20);
    assert_eq!(
        plan["hints"][0],
        "the hero moves 2 px per frame while right is held"
    );
    let decisions = core(&run, "decision");
    assert!(decisions.iter().any(|(_, d)| d["action"] == "jump"));
    replays(&run);

    let o = pt(&["project", run.to_str().unwrap(), "gameplay"]);
    ok(&o);
    let md = String::from_utf8_lossy(&o.stdout);
    assert!(md.contains("## Decisions per challenge"), "{md}");
    assert!(
        md.contains("| wall (inferred) | 1 |"),
        "the fall precedes the first attempt: {md}"
    );
    assert!(
        md.contains("autoplay decisions,") && md.contains("outside any challenge"),
        "{md}"
    );
    assert!(md.contains("goal (start): walk right to the gate"), "{md}");
    assert!(md.contains("goal (every): jump the wall"), "{md}");
    let o = pt(&["project", run.to_str().unwrap(), "timeline"]);
    let tl = String::from_utf8_lossy(&o.stdout);
    assert!(tl.contains(" decision {") && tl.contains(" goal {"));
}

#[test]
fn stuck_trigger() {
    let g = setup(
        "ap_stuck",
        &["--const", "none"],
        &[],
        "[checks]\nstuck_s = 0.5\n",
    );
    let (o, run) = autoplay(
        &g,
        &[
            "--max-time",
            "3s",
            "--planner",
            "mock",
            "--planner-on",
            "stuck",
            "--planner-every",
            "0",
        ],
    );
    ok(&o);
    let triggers: Vec<String> = core(&run, "goal")
        .iter()
        .map(|(_, d)| d["trigger"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(triggers[0], "start");
    assert!(
        triggers[1..].iter().all(|t| t == "stuck") && triggers.len() > 1,
        "{triggers:?}"
    );
    // the same run without the planner never calls one
    let (o, run) = autoplay(&g, &["--max-time", "1s"]);
    ok(&o);
    assert!(core(&run, "goal").is_empty());
}

#[test]
fn resume_a_run_dir() {
    let g = setup("ap_resume", &[], &[], "");
    let (o, run) = autoplay(&g, &["--max-time", "1s"]);
    ok(&o);
    let o = pt(&[
        "autoplay",
        run.to_str().unwrap(),
        "--action-space",
        "combos",
        "--policy",
        "mock",
        "--max-time",
        "1s",
        "--mode",
        "assisted",
    ]);
    ok(&o);
    let ticks: Vec<u64> = core(&run, "decision").iter().map(|(t, _)| *t).collect();
    assert_eq!(ticks, [0, 15, 30, 45, 60, 75, 90, 105]);
    replays(&run);
    // a closed run is refused
    ok(&pt(&["act", run.to_str().unwrap(), "quit"]));
    let o = pt(&[
        "autoplay",
        run.to_str().unwrap(),
        "--action-space",
        "combos",
        "--policy",
        "mock",
        "--max-time",
        "1s",
    ]);
    assert!(
        !o.status.success() && err(&o).contains("closed"),
        "{}",
        err(&o)
    );
}

#[test]
fn plugin_failures_are_recorded_and_the_loop_continues() {
    let g = setup("ap_crash", &["--crash"], &["--crash"], "");
    let (o, run) = autoplay(
        &g,
        &[
            "--max-time",
            "2s",
            "--planner",
            "mock",
            "--planner-every",
            "1s",
        ],
    );
    ok(&o);
    let d = core(&run, "decision");
    assert_eq!(d.len(), 8);
    assert!(
        d.iter()
            .all(|(_, x)| x["action"] == "keep" && x["buttons"].as_array().unwrap().is_empty())
    );
    assert!(
        d[0].1["error"]
            .as_str()
            .unwrap()
            .contains("mock policy crashing"),
        "{:?}",
        d[0].1
    );
    let goals = core(&run, "goal");
    assert!(
        goals.len() >= 2
            && goals
                .iter()
                .all(|(_, x)| x["error"].is_string() && x["text"] == "")
    );
    replays(&run);
}

#[test]
fn twenty_consecutive_failures_abort() {
    let g = setup("ap_abort", &["--crash"], &[], "");
    let (o, run) = autoplay(&g, &["--max-time", "10s"]);
    assert!(!o.status.success());
    assert!(
        err(&o).contains("20 consecutive policy failures"),
        "{}",
        err(&o)
    );
    assert_eq!(core(&run, "decision").len(), 20);
    // the run is detached, not closed: it replays and continues
    replays(&run);
    ok(&pt(&["act", run.to_str().unwrap(), "look"]));
}

#[test]
fn unknown_plugin_creates_no_run() {
    let g = setup("ap_unknown", &[], &[], "");
    let o = pt(&[
        "autoplay",
        g.to_str().unwrap(),
        "--action-space",
        "combos",
        "--policy",
        "nope",
    ]);
    assert!(
        !o.status.success() && err(&o).contains("[policies.nope]"),
        "{}",
        err(&o)
    );
    assert!(!g.join("runs").exists());
}

fn triggers(run: &Path) -> Vec<(u64, String)> {
    core(run, "goal")
        .iter()
        .map(|(t, d)| (*t, d["trigger"].as_str().unwrap().to_string()))
        .collect()
}

#[test]
fn min_gap_spaces_summarize_but_not_scene_or_stuck() {
    // a tiny summarize-at would fire every decision; the gap keeps calls >= 1 s (60 ticks) apart
    let g = setup("ap_gap", &[], &[], "");
    let (o, run) = autoplay(
        &g,
        &[
            "--max-time",
            "6s",
            "--planner",
            "mock",
            "--planner-on",
            "scene",
            "--planner-every",
            "0",
            "--summarize-at",
            "0",
            "--planner-min-gap",
            "1s",
        ],
    );
    ok(&o);
    let t = triggers(&run);
    let s: Vec<u64> = t
        .iter()
        .filter(|(_, k)| k == "summarize")
        .map(|(t, _)| *t)
        .collect();
    assert!(s.len() >= 3, "{t:?}");
    for w in t.windows(2).filter(|w| w[1].1 == "summarize") {
        assert!(w[1].0 - w[0].0 >= 60, "{t:?}");
    }
    // a scene change inside the gap still triggers (scene event at tick 1 -> decision at 15, gap 10 s)
    let (o, run) = autoplay(
        &g,
        &[
            "--max-time",
            "3s",
            "--planner",
            "mock",
            "--planner-every",
            "0",
            "--summarize-at",
            "0",
            "--planner-min-gap",
            "10s",
        ],
    );
    ok(&o);
    assert_eq!(
        triggers(&run),
        [(0, "start".to_string()), (15, "scene".to_string())]
    );
    // stuck inside the gap still triggers
    let g = setup(
        "ap_gap_stuck",
        &["--const", "none"],
        &[],
        "[checks]\nstuck_s = 0.5\n",
    );
    let (o, run) = autoplay(
        &g,
        &[
            "--max-time",
            "3s",
            "--planner",
            "mock",
            "--planner-on",
            "stuck",
            "--planner-every",
            "0",
            "--summarize-at",
            "0",
            "--planner-min-gap",
            "10s",
        ],
    );
    ok(&o);
    let t = triggers(&run);
    assert!(
        t.len() > 1 && t[1..].iter().all(|(_, k)| k == "stuck"),
        "{t:?}"
    );
}

#[test]
fn gameplay_infers_a_bracket_from_a_fail_without_attempt() {
    // always `right`: the mock story emits fall/again for "wall" and never an attempt
    let g = setup("ap_inferred", &["--const", "right"], &[], "");
    let (o, run) = autoplay(&g, &["--max-time", "3s"]);
    ok(&o);
    assert!(core(&run, "try").is_empty() && !core(&run, "decision").is_empty());
    let o = pt(&["project", run.to_str().unwrap(), "gameplay"]);
    ok(&o);
    let md = String::from_utf8_lossy(&o.stdout);
    assert!(md.contains("| wall (inferred) | 0 |"), "{md}");
    assert!(
        md.contains("| wall (inferred) | 1 |"),
        "one bracket open from the first fail to the end: {md}"
    );
    assert!(
        md.contains("FAIL — ran into the wall (inferred: no attempt seen)"),
        "{md}"
    );
    let outside: u32 = md
        .split("autoplay decisions, ")
        .nth(1)
        .unwrap()
        .split(' ')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    assert!(
        outside < 12,
        "decisions after the first fail are inside the bracket: {md}"
    );
}

#[test]
fn confidence_is_recorded_and_exported_when_in_range() {
    let g = setup("ap_conf", &["--confidence", "0.7"], &[], "");
    let (o, run) = autoplay(&g, &["--max-time", "2s"]);
    ok(&o);
    let d = core(&run, "decision");
    assert_eq!(d.len(), 8);
    assert!(
        d.iter()
            .all(|(_, x)| x["confidence"] == 0.7 && x.get("invalid_raw").is_none())
    );
    assert!(!err(&o).contains("confidence"), "{}", err(&o));
    let out = g.join("out");
    ok(&pt(&[
        "export-imitation",
        run.to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
    ]));
    let ex: Vec<Value> = fs::read_to_string(out.join("examples.jsonl"))
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(ex.len(), 8);
    assert!(ex.iter().all(|e| e["confidence"] == 0.7));
}

#[test]
fn bounds_are_inclusive_and_bad_confidence_is_dropped_with_a_warning() {
    for (name, flag, kept) in [
        ("ap_conf0", "0", true),
        ("ap_conf1", "1", true),
        ("ap_conf_hi", "1.5", false),
        ("ap_conf_neg", "-0.1", false),
        ("ap_conf_str", "\"high\"", false),
        ("ap_conf_null", "null", false),
    ] {
        let g = setup(name, &["--confidence", flag], &[], "");
        let (o, run) = autoplay(&g, &["--max-time", "1s"]);
        ok(&o);
        let d = core(&run, "decision");
        assert_eq!(d.len(), 4, "{name}");
        // the action stays valid whatever the confidence says
        assert!(
            d.iter()
                .all(|(_, x)| x.get("invalid_raw").is_none() && x["action"] != "keep"),
            "{name}"
        );
        assert_eq!(
            d.iter().all(|(_, x)| x.get("confidence").is_some()),
            kept,
            "{name}"
        );
        if !kept {
            assert!(
                d.iter().all(|(_, x)| x.get("confidence").is_none()),
                "{name}"
            );
        }
        let warned = err(&o).matches("is not a number in 0..=1; ignored").count();
        assert_eq!(
            warned,
            if kept || flag == "null" { 0 } else { 4 },
            "{name}: {}",
            err(&o)
        );
        assert!(
            String::from_utf8_lossy(&o.stdout).contains("0 invalid"),
            "{name}"
        );
    }
}

#[test]
fn keep_invalid_raw_stores_the_text_and_export_skips_invalid_decisions_by_default() {
    let g = setup("ap_invalid_raw", &["--invalid-every", "3"], &[], "");
    let (o, run) = autoplay(&g, &["--max-time", "2s", "--keep-invalid-raw"]);
    ok(&o);
    let d = core(&run, "decision");
    let bad: Vec<&Value> = d
        .iter()
        .map(|(_, x)| x)
        .filter(|x| x["invalid"] == true)
        .collect();
    assert_eq!(bad.len(), 2);
    assert!(
        bad.iter()
            .all(|x| x["invalid_raw"].as_str().unwrap().contains("fly") && x["invalid_len"] == 17)
    );
    let ex = |extra: &[&str], out: &str| -> Vec<Value> {
        let out = g.join(out);
        let mut a = vec![
            "export-imitation",
            run.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
        ];
        a.extend(extra);
        ok(&pt(&a));
        fs::read_to_string(out.join("examples.jsonl"))
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    };
    let plain = ex(&[], "plain");
    assert_eq!(plain.len(), 6);
    assert!(plain.iter().all(|e| e.get("invalid").is_none()));
    let all = ex(&["--include-invalid"], "all");
    assert_eq!(all.len(), 8);
    let flagged: Vec<&Value> = all.iter().filter(|e| e["invalid"] == true).collect();
    assert_eq!(flagged.len(), 2);
    assert!(flagged.iter().all(|e| e["action"] == "keep"));
}

#[test]
fn old_decisions_with_invalid_raw_are_still_invalid_on_export() {
    let g = setup("ap_invalid_old", &["--invalid-every", "3"], &[], "");
    let (o, run) = autoplay(&g, &["--max-time", "2s"]);
    ok(&o);
    // rewrite the trace as an older core wrote it: `invalid_raw` text, no `invalid` / `invalid_len`
    let path = run.join("trace.jsonl");
    let text = fs::read_to_string(&path).unwrap();
    let old: String = text
        .lines()
        .map(|l| {
            let mut v: Value = serde_json::from_str(l).unwrap();
            if v["data"]["invalid"] == true {
                let d = v["data"].as_object_mut().unwrap();
                d.remove("invalid");
                d.remove("invalid_len");
                d.insert("invalid_raw".into(), "{\"action\": \"fly\"}".into());
            }
            format!("{v}\n")
        })
        .collect();
    fs::write(&path, old).unwrap();
    let out = g.join("out");
    ok(&pt(&[
        "export-imitation",
        run.to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
    ]));
    assert_eq!(
        fs::read_to_string(out.join("examples.jsonl"))
            .unwrap()
            .lines()
            .count(),
        6
    );
}

/// A plugins dir holding copies of the mock policy and planner, plus a `plugins.toml` naming them by relative cmd.
fn plugin_file(name: &str, table_names: (&str, &str)) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    for f in ["mock_policy.py", "mock_planner.py"] {
        fs::copy(tests.join(f), dir.join(f)).unwrap();
    }
    let (p, pl) = table_names;
    let toml = format!(
        "[policies.{p}]\ncmd = [\"python3\", \"mock_policy.py\"]\nmodel = \"from-file\"\n\n[planners.{pl}]\ncmd = [\"python3\", \"mock_planner.py\"]\n"
    );
    let f = dir.join("plugins.toml");
    fs::write(&f, toml).unwrap();
    f
}

#[test]
fn plugins_file_merges_and_resolves_cmds_from_any_cwd() {
    let g = setup("ap_plugins", &[], &[], "");
    let f = plugin_file("ap_plugins_file", ("filepol", "fileplan"));
    let elsewhere = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let a = [
        "autoplay",
        g.to_str().unwrap(),
        "--action-space",
        "combos",
        "--start",
        "story",
        "--mode",
        "assisted",
        "--max-time",
        "2s",
        "--policy",
        "filepol",
        "--planner",
        "fileplan",
    ];
    // flag, from a cwd unrelated to the plugin file
    let o = Command::new(BIN)
        .args(a)
        .args(["--plugins", f.to_str().unwrap()])
        .current_dir(elsewhere)
        .output()
        .unwrap();
    ok(&o);
    let stdout = String::from_utf8_lossy(&o.stdout);
    let run = PathBuf::from(stdout.lines().find_map(|l| l.strip_prefix("run ")).unwrap());
    assert!(
        core(&run, "decision")
            .iter()
            .all(|(_, d)| d["policy"] == "filepol")
    );
    assert!(!core(&run, "goal").is_empty());
    // env default, no flag
    let o = Command::new(BIN)
        .args(a)
        .env("PLAYTRACE_PLUGINS", &f)
        .current_dir(elsewhere)
        .output()
        .unwrap();
    ok(&o);
    // without either, the names are unknown
    let o = Command::new(BIN)
        .args(a)
        .env_remove("PLAYTRACE_PLUGINS")
        .output()
        .unwrap();
    assert!(
        !o.status.success() && err(&o).contains("filepol"),
        "{}",
        err(&o)
    );
}

#[test]
fn plugins_file_name_clash_is_an_error() {
    let g = setup("ap_plugins_clash", &[], &[], "");
    let f = plugin_file("ap_plugins_clash_file", ("mock", "other"));
    let o = pt(&[
        "autoplay",
        g.to_str().unwrap(),
        "--action-space",
        "combos",
        "--start",
        "story",
        "--policy",
        "mock",
        "--plugins",
        f.to_str().unwrap(),
    ]);
    assert!(!o.status.success());
    assert!(err(&o).contains("[policies.mock]"), "{}", err(&o));
    // a typo'd table is rejected rather than ignored
    fs::write(&f, "[policy.x]\ncmd = [\"a\"]\n").unwrap();
    let o = pt(&[
        "autoplay",
        g.to_str().unwrap(),
        "--action-space",
        "combos",
        "--policy",
        "mock",
        "--plugins",
        f.to_str().unwrap(),
    ]);
    assert!(
        !o.status.success() && err(&o).contains("parsing plugins file"),
        "{}",
        err(&o)
    );
}

const MOCK_SYSTEMONE: &str = r#"
import http.server, json, sys
class H(http.server.BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def do_POST(self):
        b = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        crit = b["questions"]["action"]["criteria"]
        assert "right+jump" in crit and b["questions"]["action"]["type"] == "choice" and "Goal:" in b["state"]
        if b["model"] == "bad":
            ans = {"type": "choice", "choice": "fly"}
        else:  # shaped like Laya's real reply: confidence is NOT the chosen probability
            ans = {"type": "choice", "choice": "right", "confidence": 0.0592, "answer_confidence": 0.3257,
                   "probabilities": {"right": 0.3257, "left": 0.1635, "none": 0.5108}}
        out = json.dumps({"model": b["model"], "answers": {"action": ans}}).encode()
        self.send_response(200); self.send_header("Content-Length", str(len(out))); self.end_headers(); self.wfile.write(out)
s = http.server.HTTPServer(("127.0.0.1", 0), H)
print(s.server_port, flush=True)
s.serve_forever()
"#;

#[test]
fn systemone_policy_against_a_mock_server() {
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;
    let mut srv = Command::new("python3")
        .args(["-c", MOCK_SYSTEMONE])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut port = String::new();
    BufReader::new(srv.stdout.take().unwrap())
        .read_line(&mut port)
        .unwrap();
    let url = format!("http://127.0.0.1:{}/v1/systemone", port.trim());
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("plugins/systemone_policy.py");
    let extra = |name: &str| {
        format!(
            "[policies.{name}]\ncmd = [\"python3\", {:?}, \"--url\", {url:?}]\nmodel = {name:?}\n",
            script.to_str().unwrap()
        )
    };
    let g = setup("ap_systemone", &[], &[], &(extra("good") + &extra("bad")));
    let a = [
        "autoplay",
        g.to_str().unwrap(),
        "--action-space",
        "combos",
        "--start",
        "story",
        "--mode",
        "assisted",
        "--max-time",
        "2s",
    ];
    let o = Command::new(BIN)
        .args(a)
        .args(["--policy", "good"])
        .output()
        .unwrap();
    ok(&o);
    let run = PathBuf::from(
        String::from_utf8_lossy(&o.stdout)
            .lines()
            .find_map(|l| l.strip_prefix("run "))
            .unwrap(),
    );
    let d = core(&run, "decision");
    assert_eq!(d.len(), 8);
    // the recorded confidence is the probability of the applied option, not the vendor's `confidence`
    assert!(
        d.iter().all(|(_, x)| x["action"] == "right"
            && x["confidence"] == 0.3257
            && x.get("invalid").is_none()),
        "{d:?}"
    );
    assert!(
        d.iter()
            .all(|(_, x)| x["probabilities"]["right"] == 0.3257
                && x["probabilities"]["none"] == 0.5108),
        "{d:?}"
    );
    replays(&run);
    let o = Command::new(BIN)
        .args(a)
        .args(["--policy", "bad"])
        .output()
        .unwrap();
    ok(&o);
    assert!(
        String::from_utf8_lossy(&o.stdout).contains("8 decisions (8 invalid"),
        "{}",
        String::from_utf8_lossy(&o.stdout)
    );
    srv.kill().unwrap();
    let _ = srv.wait();
}

#[test]
fn probabilities_are_recorded_exported_and_set_confidence() {
    let g = setup(
        "ap_probs",
        &[
            "--const",
            "right",
            "--probabilities",
            r#"{"right": 0.7, "none": 0.3}"#,
        ],
        &[],
        "",
    );
    let (o, run) = autoplay(&g, &["--max-time", "2s"]);
    ok(&o);
    assert!(!err(&o).contains("probabilities"), "{}", err(&o));
    let d = core(&run, "decision");
    // confidence is the probability of the applied action, whatever the policy said
    assert!(
        d.iter().all(|(_, x)| x["confidence"] == 0.7
            && x["probabilities"] == serde_json::json!({"right": 0.7, "none": 0.3})),
        "{d:?}"
    );
    let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join("ap_probs_export");
    let _ = fs::remove_dir_all(&out);
    ok(&pt(&[
        "export-imitation",
        run.to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
    ]));
    let ex: Vec<Value> = fs::read_to_string(out.join("examples.jsonl"))
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(ex.len(), d.len());
    assert!(
        ex.iter()
            .all(|e| e["confidence"] == 0.7 && e["probabilities"]["none"] == 0.3),
        "{:?}",
        ex[0]
    );
}

#[test]
fn invalid_probabilities_are_dropped_and_the_action_kept() {
    for (i, bad) in [
        r#"{"right": 0.5, "none": 0.2}"#,
        r#"{"right": 1.5, "none": -0.5}"#,
        r#"{"right": 0.5, "fly": 0.5}"#,
        r#"[0.5, 0.5]"#,
        r#""x""#,
    ]
    .iter()
    .enumerate()
    {
        let g = setup(
            &format!("ap_badprobs{i}"),
            &["--const", "right", "--probabilities", bad],
            &[],
            "",
        );
        let (o, run) = autoplay(&g, &["--max-time", "1s"]);
        ok(&o);
        assert_eq!(
            err(&o).matches("warning: policy mock at tick").count(),
            4,
            "{bad}: {}",
            err(&o)
        );
        let d = core(&run, "decision");
        assert!(
            d.iter().all(|(_, x)| x["action"] == "right"
                && x.get("probabilities").is_none()
                && x.get("invalid").is_none()),
            "{bad}"
        );
        // the policy's own confidence (0.1) is then kept as given
        assert!(d.iter().all(|(_, x)| x["confidence"] == 0.1), "{bad}");
    }
}

// ---- buttons action space (the default) ----

fn buttons_run(name: &str, policy_flags: &[&str], extra: &[&str]) -> (Output, PathBuf) {
    let g = setup(name, policy_flags, &[], "");
    let mut a = vec!["--action-space", "buttons", "--max-time", "5s"];
    a.extend(extra);
    autoplay(&g, &a)
}

#[test]
fn buttons_mode_input_decisions_and_continuous_holds() {
    let (o, run) = buttons_run("ap_btn", &["--const", "jump"], &[]);
    ok(&o);
    let input = json(&run.join("autoplay/policy-input.json"));
    assert_eq!(
        input["buttons"],
        serde_json::json!(["left", "right", "jump"])
    );
    assert_eq!(input["held"], serde_json::json!(["jump"]));
    assert!(input.get("actions").is_none() && input.get("last_action").is_none());
    let d = core(&run, "decision");
    assert_eq!(d.len(), 20);
    assert!(
        d.iter()
            .all(|(_, x)| x["held"] == serde_json::json!(["jump"])
                && x["buttons"] == x["held"]
                && x["action"] == "jump"),
        "{d:?}"
    );
    let cfg = json(&run.join("autoplay/config.json"));
    assert_eq!(cfg["segments"][0]["action_space"], "buttons");
    assert_eq!(
        cfg["segments"][0]["buttons"],
        serde_json::json!(["left", "right", "jump"])
    );
    // Jump answered yes on every decision: consecutive identical held sets in inputs.jsonl, one continuous hold,
    // so the adapter (which fires `jump` on a new press) saw exactly one press.
    let inputs = fs::read_to_string(run.join("inputs.jsonl")).unwrap();
    assert!(
        inputs
            .lines()
            .all(|l| l.starts_with("{\"buttons\":[\"jump\"]")),
        "{inputs}"
    );
    let jumps = fs::read_to_string(run.join("trace.jsonl"))
        .unwrap()
        .lines()
        .filter(|l| l.starts_with("{\"type\":\"event\"") && l.contains("\"kind\":\"jump\""))
        .count();
    assert_eq!(jumps, 1);
    replays(&run);
}

#[test]
fn a_release_is_one_no_and_alternating_answers_are_new_presses() {
    // mock default: tick//15 even -> right only, odd -> right+jump
    let (o, run) = buttons_run("ap_btn_rel", &[], &[]);
    ok(&o);
    let d = core(&run, "decision");
    assert_eq!(d[0].1["held"], serde_json::json!(["right"]));
    assert_eq!(d[1].1["held"], serde_json::json!(["right", "jump"]));
    assert_eq!(d[2].1["held"], serde_json::json!(["right"]));
    assert_eq!(d[1].1["action"], "right+jump");
    let none = buttons_run("ap_btn_none", &["--const", "none"], &[]).1;
    assert!(
        core(&none, "decision")
            .iter()
            .all(|(_, x)| x["held"] == serde_json::json!([]) && x["action"] == "none")
    );
}

#[test]
fn buttons_validation_missing_unknown_and_non_bool_keys_are_invalid() {
    for (i, flags) in [
        vec!["--invalid-every", "3"],
        vec!["--invalid-every", "3", "--invalid-missing"],
    ]
    .into_iter()
    .enumerate()
    {
        let (o, run) = buttons_run(&format!("ap_btn_inv{i}"), &flags, &[]);
        ok(&o);
        let d = core(&run, "decision");
        let bad: Vec<usize> = d
            .iter()
            .enumerate()
            .filter(|(_, (_, x))| x["invalid"] == true)
            .map(|(i, _)| i)
            .collect();
        assert_eq!(bad, [2, 5, 8, 11, 14, 17], "{flags:?}");
        for i in bad {
            let dpad: Vec<&Value> = d[i - 1].1["held"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|b| *b != "jump")
                .collect();
            assert_eq!(
                d[i].1["held"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .collect::<Vec<_>>(),
                dpad,
                "an invalid answer keeps the d-pad holds only"
            );
        }
        assert!(String::from_utf8_lossy(&o.stdout).contains("6 invalid"));
    }
}

#[test]
fn hold_probabilities_set_min_confidence_and_bad_vectors_are_dropped() {
    let p = r#"{"left": 0.2, "right": 0.9, "jump": 0.6}"#;
    let (o, run) = buttons_run(
        "ap_btn_p",
        &["--const", "right+jump", "--probabilities", p],
        &[],
    );
    ok(&o);
    assert!(!err(&o).contains("probabilities"), "{}", err(&o));
    // chosen: left no (0.8), right yes (0.9), jump yes (0.6): MIN 0.6, whatever the policy's own confidence (0.1) said
    assert!(
        core(&run, "decision")
            .iter()
            .all(|(_, x)| x["confidence"] == 0.6 && x["probabilities"]["left"] == 0.2),
        "{:?}",
        core(&run, "decision")[0]
    );
    for (i, bad) in [
        r#"{"left": 0.2, "right": 0.9}"#,
        r#"{"left": 0.2, "right": 0.9, "jump": 1.5}"#,
        r#"{"left": 0.2, "right": 0.9, "jump": 0.5, "fly": 0.5}"#,
        "[0.1]",
    ]
    .iter()
    .enumerate()
    {
        let (o, run) = buttons_run(
            &format!("ap_btn_pbad{i}"),
            &["--const", "right", "--probabilities", bad],
            &[],
        );
        ok(&o);
        assert!(err(&o).contains("probabilities"), "{bad}");
        let d = core(&run, "decision");
        assert!(
            d.iter()
                .all(|(_, x)| x["held"] == serde_json::json!(["right"])
                    && x.get("probabilities").is_none()
                    && x.get("invalid").is_none()
                    && x["confidence"] == 0.1),
            "{bad}"
        );
    }
}

#[test]
fn exclude_buttons_limits_the_decision() {
    let (o, run) = buttons_run("ap_btn_ex", &[], &["--exclude-buttons", "left,jump"]);
    ok(&o);
    let input = json(&run.join("autoplay/policy-input.json"));
    assert_eq!(input["buttons"], serde_json::json!(["right"]));
    assert_eq!(
        json(&run.join("autoplay/config.json"))["segments"][0]["buttons"],
        serde_json::json!(["right"])
    );
    let bad = pt(&[
        "autoplay",
        setup("ap_btn_ex2", &[], &[], "").to_str().unwrap(),
        "--start",
        "story",
        "--policy",
        "mock",
        "--exclude-buttons",
        "fly",
    ]);
    assert!(
        !bad.status.success() && err(&bad).contains("fly"),
        "{}",
        err(&bad)
    );
}

fn with_extra_buttons(g: &Path) {
    let toml = fs::read_to_string(g.join("playtrace.toml")).unwrap();
    fs::write(
        g.join("playtrace.toml"),
        toml.replace(
            "mock_adapter.py\"]",
            "mock_adapter.py\", \"--extra-buttons\"]",
        ),
    )
    .unwrap();
}

#[test]
fn menu_buttons_are_masked_unless_allowed() {
    let g = setup("ap_btn_menu", &[], &[], "");
    with_extra_buttons(&g);
    let (o, run) = autoplay(
        &g,
        &[
            "--action-space",
            "buttons",
            "--max-time",
            "1s",
            "--exclude-buttons",
            "down",
        ],
    );
    ok(&o);
    let want = serde_json::json!(["left", "right", "jump", "up", "confirm"]);
    assert_eq!(
        json(&run.join("autoplay/policy-input.json"))["buttons"],
        want
    );
    assert_eq!(
        json(&run.join("autoplay/config.json"))["segments"][0]["buttons"],
        want
    );
    let g = setup("ap_btn_menu2", &[], &[], "");
    with_extra_buttons(&g);
    let (o, run) = autoplay(
        &g,
        &[
            "--action-space",
            "buttons",
            "--max-time",
            "1s",
            "--allow-menu-buttons",
        ],
    );
    ok(&o);
    assert_eq!(
        json(&run.join("autoplay/policy-input.json"))["buttons"],
        serde_json::json!([
            "left", "right", "jump", "up", "down", "start", "pause", "confirm"
        ])
    );
}

#[test]
fn opposite_directions_cancel_and_the_raw_answer_is_kept() {
    let (o, run) = buttons_run("ap_btn_cancel", &["--const", "left+right+jump"], &[]);
    ok(&o);
    for (_, x) in core(&run, "decision") {
        assert_eq!(x["held"], serde_json::json!(["jump"]));
        assert_eq!(x["buttons"], serde_json::json!(["jump"]));
        assert_eq!(
            x["hold"],
            serde_json::json!({"left": true, "right": true, "jump": true})
        );
        assert_eq!(x["action"], "jump");
    }
    assert!(
        fs::read_to_string(run.join("inputs.jsonl"))
            .unwrap()
            .lines()
            .all(|l| l.starts_with("{\"buttons\":[\"jump\"]"))
    );
    replays(&run);
}

#[test]
fn an_invalid_answer_keeps_only_the_dpad_holds() {
    let (o, run) = buttons_run(
        "ap_btn_dpad",
        &["--const", "right+jump", "--invalid-every", "3"],
        &[],
    );
    ok(&o);
    let d = core(&run, "decision");
    for (i, (_, x)) in d.iter().enumerate() {
        if x["invalid"] == true {
            assert_eq!(
                x["held"],
                serde_json::json!(["right"]),
                "decision {i}: jump is released, right carries on"
            );
            assert!(x.get("hold").is_none());
        } else {
            assert_eq!(x["held"], serde_json::json!(["right", "jump"]));
        }
    }
    assert!(d.iter().any(|(_, x)| x["invalid"] == true));
    // a policy crash is a failed answer too
    let (o, run) = buttons_run("ap_btn_crash", &["--crash"], &[]);
    ok(&o);
    assert!(
        core(&run, "decision")
            .iter()
            .all(|(_, x)| x["held"] == serde_json::json!([]))
    );
}

#[test]
fn the_step_budget_ends_autoplay_cleanly() {
    let g = setup("ap_budget", &[], &[], "");
    fs::write(g.join("budget.toml"), "[store]\nstep_budget = 3\n").unwrap();
    let o = pt(&[
        "new",
        g.to_str().unwrap(),
        "--start",
        "story",
        "--mode",
        "assisted",
        "--config",
        g.join("budget.toml").to_str().unwrap(),
    ]);
    ok(&o);
    let run = String::from_utf8_lossy(&o.stdout)
        .lines()
        .find_map(|l| l.strip_prefix("run "))
        .unwrap()
        .to_string();
    let o = pt(&[
        "autoplay",
        &run,
        "--action-space",
        "combos",
        "--policy",
        "mock",
        "--max-time",
        "5s",
    ]);
    ok(&o); // exit 0, not "the run is closed"
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(
        out.contains("the step budget ended the run at tick "),
        "{out}"
    );
    let trace = fs::read_to_string(Path::new(&run).join("trace.jsonl")).unwrap();
    assert!(
        trace.lines().last().unwrap().contains("step_budget"),
        "{trace}"
    );
    // a decision is two steps (to the observation point, then the reaction time): three steps end in the second decision
    assert_eq!(core(Path::new(&run), "decision").len(), 2);
    replays(Path::new(&run));
}
