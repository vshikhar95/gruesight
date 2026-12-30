//! `playtrace export-imitation` against the mock adapter, policy and planner.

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
    let cmd = |script: &str| {
        format!(
            "{:?}, {:?}",
            "python3",
            tests.join(script).to_str().unwrap()
        )
    };
    let toml = format!(
        "adapter = [{}]\nhash_interval = 30\n\n[settings]\nspeed = 2\n\n[policies.mock]\ncmd = [{}]\nmodel = \"mock-1\"\n\n[planners.mock]\ncmd = [{}]\n",
        cmd("mock_adapter.py"),
        cmd("mock_policy.py"),
        cmd("mock_planner.py"),
    );
    fs::write(dir.join("playtrace.toml"), toml).unwrap();
    dir
}

fn pt(args: &[&str]) -> Output {
    let o = Command::new(BIN).args(args).output().unwrap();
    assert!(
        o.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    o
}

fn run_line(o: &Output) -> PathBuf {
    String::from_utf8_lossy(&o.stdout)
        .lines()
        .find_map(|l| l.strip_prefix("run "))
        .map(PathBuf::from)
        .unwrap()
}

fn core(run: &Path, kind: &str) -> Vec<(u64, Value)> {
    fs::read_to_string(run.join("trace.jsonl"))
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .filter(|v| v["type"] == "event" && v["kind"] == kind)
        .map(|v| (v["tick"].as_u64().unwrap(), v["data"].clone()))
        .collect()
}

fn examples(out: &Path) -> Vec<Value> {
    fs::read_to_string(out.join("examples.jsonl"))
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn autoplay_run(g: &Path) -> PathBuf {
    let o = pt(&[
        "autoplay",
        g.to_str().unwrap(),
        "--action-space",
        "combos",
        "--start",
        "story",
        "--mode",
        "assisted",
        "--policy",
        "mock",
        "--planner",
        "mock",
        "--planner-every",
        "1s",
        "--max-time",
        "5s",
    ]);
    run_line(&o)
}

fn act_run(g: &Path) -> PathBuf {
    let o = pt(&[
        "new",
        g.to_str().unwrap(),
        "--start",
        "story",
        "--mode",
        "assisted",
    ]);
    let run = run_line(&o);
    for c in ["hold right 20", "wait 5", "hold right jump 30"] {
        let mut a = vec!["act", run.to_str().unwrap()];
        a.extend(c.split(' '));
        pt(&a);
    }
    run
}

#[test]
fn autoplay_examples_match_decisions() {
    let g = setup("im_autoplay");
    let run = autoplay_run(&g);
    let out = g.join("out");
    pt(&[
        "export-imitation",
        run.to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
    ]);
    let ex = examples(&out);
    let decisions = core(&run, "decision");
    let goals = core(&run, "goal");
    assert_eq!(ex.len(), decisions.len());
    for (e, (t, d)) in ex.iter().zip(&decisions) {
        assert_eq!(e["source"], "autoplay");
        assert_eq!(e["tick"], *t);
        assert_eq!(e["observation"]["tick"], if *t == 0 { 0 } else { t - 12 });
        assert!(e["observation"]["text"].is_string() && e["observation"]["ui"].is_object());
        let want = goals
            .iter()
            .rev()
            .find(|(gt, _)| gt <= t)
            .map(|(_, g)| g["text"].clone());
        assert_eq!(e["goal"], want.unwrap_or(Value::from("")));
        let buttons: Vec<&str> = d["buttons"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| b.as_str().unwrap())
            .collect();
        assert_eq!(e["action"], d["action"], "what the policy emitted");
        assert_eq!(e["buttons"], d["buttons"], "what was applied");
        assert_eq!(
            e["action"],
            if buttons.is_empty() {
                "none".to_string()
            } else {
                buttons.join("+")
            },
            "the mock never says keep"
        );
        assert!(e["actions"].as_array().unwrap().contains(&e["action"]));
    }
    assert!(ex.iter().any(|e| e["goal"] == "jump the wall"));
    let m: Value =
        serde_json::from_str(&fs::read_to_string(out.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(
        m["counts"][run.to_str().unwrap()]["autoplay"],
        decisions.len()
    );
    assert!(m["created"].is_string() && m["schema"].is_string());
}

#[test]
fn observation_tick_is_decision_minus_reaction() {
    // different observations at T-12 vs T: compare the export with a direct replay perception
    let g = setup("im_obs");
    let run = autoplay_run(&g);
    let out = g.join("out");
    pt(&[
        "export-imitation",
        run.to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
    ]);
    let ex = examples(&out);
    let input: Value =
        serde_json::from_str(&fs::read_to_string(run.join("autoplay/policy-input.json")).unwrap())
            .unwrap();
    let last = ex.last().unwrap();
    assert_eq!(last["observation"]["text"], input["observation"]["text"]);
    assert_eq!(
        input["observation"]["tick"].as_u64().unwrap(),
        last["tick"].as_u64().unwrap() - 12
    );
}

#[test]
fn act_examples_and_two_runs() {
    let g = setup("im_act");
    let a = act_run(&g);
    let b = autoplay_run(&g);
    let out = g.join("out");
    pt(&[
        "export-imitation",
        a.to_str().unwrap(),
        b.to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
    ]);
    let ex = examples(&out);
    let acts: Vec<&Value> = ex.iter().filter(|e| e["source"] == "act").collect();
    assert_eq!(acts.len(), 3);
    assert_eq!(
        acts.iter()
            .map(|e| e["frames"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        [20, 5, 30]
    );
    assert_eq!(
        acts.iter()
            .map(|e| e["tick"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        [0, 20, 25]
    );
    assert_eq!(acts[0]["action"], "right");
    assert_eq!(acts[1]["action"], "none");
    assert_eq!(acts[2]["action"], "right+jump");
    assert!(acts[0]["goal"].is_null() && acts[0].get("actions").is_none());
    assert!(
        ex[..3].iter().all(|e| e["source"] == "act"),
        "argument order"
    );
    assert_eq!(ex.len(), 3 + core(&b, "decision").len());
    let m: Value =
        serde_json::from_str(&fs::read_to_string(out.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(m["runs"].as_array().unwrap().len(), 2);
    assert_eq!(m["counts"][a.to_str().unwrap()]["act"], 3);
}

/// The fields an example shares with the policy input it was built from.
const SHARED: [&str; 7] = [
    "tick",
    "t_s",
    "goal",
    "summary",
    "deltas",
    "actions",
    "last_action",
];

fn assert_matches_input(e: &Value, input: &Value) {
    for k in SHARED {
        assert_eq!(e[k], input[k], "field {k}");
    }
    for k in ["tick", "text", "ui"] {
        assert_eq!(
            e["observation"][k], input["observation"][k],
            "observation.{k}"
        );
    }
}

#[test]
fn last_example_equals_the_policy_input_left_on_disk() {
    let g = setup("im_input");
    let run = autoplay_run(&g);
    let out = g.join("out");
    pt(&[
        "export-imitation",
        run.to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
    ]);
    let ex = examples(&out);
    let input: Value =
        serde_json::from_str(&fs::read_to_string(run.join("autoplay/policy-input.json")).unwrap())
            .unwrap();
    let last = ex.last().unwrap();
    assert_matches_input(last, &input);
    // the shared fields are not vacuous: a window of deltas, a goal and a previous action were given
    assert!(
        input["deltas"].as_array().unwrap().len() == 8
            && input["goal"].as_str().unwrap() != ""
            && input["last_action"] != "none"
    );
    assert!(
        input["deltas"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d.get("events").is_some()
                || d.get("entities").is_some()
                || d.get("lines").is_some())
    );
    // labelled lines ride along on the exported observation only
    assert!(input["observation"].get("lines").is_none());
}

#[test]
fn every_example_equals_what_its_policy_call_saw() {
    // run the mock policy with --record so every input it was given is kept, then compare all
    let g = setup("im_input_all");
    let toml = fs::read_to_string(g.join("playtrace.toml")).unwrap();
    fs::write(
        g.join("playtrace.toml"),
        toml.replace("mock_policy.py\"]", "mock_policy.py\", \"--record\"]"),
    )
    .unwrap();
    let run = autoplay_run(&g);
    let out = g.join("out");
    pt(&[
        "export-imitation",
        run.to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
    ]);
    let ex = examples(&out);
    let seen: Vec<Value> = fs::read_to_string(run.join("autoplay/policy-inputs.jsonl"))
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(seen.len(), ex.len());
    for (e, input) in ex.iter().zip(&seen) {
        assert_matches_input(e, input);
    }
}

#[test]
fn resumed_segments_with_their_own_window_and_cadence_match_too() {
    let g = setup("im_input_resume");
    let toml = fs::read_to_string(g.join("playtrace.toml")).unwrap();
    fs::write(
        g.join("playtrace.toml"),
        toml.replace("mock_policy.py\"]", "mock_policy.py\", \"--record\"]"),
    )
    .unwrap();
    let run = autoplay_run(&g);
    pt(&[
        "autoplay",
        run.to_str().unwrap(),
        "--action-space",
        "combos",
        "--policy",
        "mock",
        "--planner",
        "mock",
        "--interval",
        "0.5s",
        "--reaction",
        "0.1s",
        "--window",
        "3",
        "--max-time",
        "4s",
    ]);
    let out = g.join("out");
    pt(&[
        "export-imitation",
        run.to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
    ]);
    let ex = examples(&out);
    let seen: Vec<Value> = fs::read_to_string(run.join("autoplay/policy-inputs.jsonl"))
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(seen.len(), 20 + 8);
    assert_eq!(ex.len(), seen.len());
    for (e, input) in ex.iter().zip(&seen) {
        assert_matches_input(e, input);
    }
    assert_eq!(
        ex[20]["deltas"],
        serde_json::json!([]),
        "a resumed invocation starts with an empty window"
    );
    assert_eq!(ex[20]["last_action"], "none");
    assert_eq!(ex[27]["deltas"].as_array().unwrap().len(), 3);
}

fn header(run: &Path) -> Value {
    serde_json::from_str(
        fs::read_to_string(run.join("trace.jsonl"))
            .unwrap()
            .lines()
            .next()
            .unwrap(),
    )
    .unwrap()
}

#[test]
fn examples_carry_their_provenance() {
    let g = setup("im_prov");
    let a = autoplay_run(&g);
    let b = act_run(&g);
    let out = g.join("out");
    pt(&[
        "export-imitation",
        a.to_str().unwrap(),
        b.to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
        "--mode",
        "blind",
    ]);
    let ex = examples(&out);
    let core = &header(&a)["core"];
    assert_eq!(core["version"], env!("CARGO_PKG_VERSION"));
    for e in ex.iter().filter(|e| e["source"] == "autoplay") {
        let p = &e["provenance"];
        assert_eq!(
            (p["policy"].as_str(), p["model"].as_str()),
            (Some("mock"), Some("mock-1"))
        );
        assert_eq!(p["core"], *core);
        assert_eq!(
            (
                p["mode"].as_str(),
                p["strict"].as_bool(),
                p["seed"].as_u64(),
                p["start"].as_str()
            ),
            (Some("blind"), Some(false), Some(0), Some("story")),
            "--mode wins: the observation is blind"
        );
        assert!(
            p.get("parent").is_none() && p.get("build_commit").is_none(),
            "no fork, no git: {p}"
        );
    }
    for e in ex.iter().filter(|e| e["source"] == "act") {
        assert!(e["provenance"].get("policy").is_none() && e["provenance"].get("model").is_none());
        assert_eq!(e["provenance"]["core"], *core);
    }
}

#[test]
fn old_runs_without_core_model_or_window_still_export() {
    let g = setup("im_prov_old");
    let run = autoplay_run(&g);
    let trace = run.join("trace.jsonl");
    let text = fs::read_to_string(&trace).unwrap();
    let (first, rest) = text.split_once('\n').unwrap();
    let mut h: Value = serde_json::from_str(first).unwrap();
    h.as_object_mut().unwrap().remove("core");
    fs::write(&trace, format!("{h}\n{rest}")).unwrap();
    let cfg = run.join("autoplay/config.json");
    let mut c: Value = serde_json::from_str(&fs::read_to_string(&cfg).unwrap()).unwrap();
    for k in ["window", "policy", "model"] {
        c["segments"][0].as_object_mut().unwrap().remove(k);
    }
    fs::write(&cfg, c.to_string()).unwrap();
    let out = g.join("out");
    pt(&[
        "export-imitation",
        run.to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
    ]);
    let ex = examples(&out);
    assert_eq!(ex.len(), 20);
    let p = &ex[19]["provenance"];
    assert!(p.get("core").is_none() && p.get("model").is_none());
    assert_eq!(p["policy"], "mock", "the decision event names the policy");
    assert_eq!(
        ex[19]["deltas"].as_array().unwrap().len(),
        8,
        "default window"
    );
}

#[test]
fn forked_autoplay_runs_export_with_their_parent_and_continue_the_segments() {
    let g = setup("im_fork");
    let parent = autoplay_run(&g);
    let f = String::from_utf8_lossy(&pt(&["fork", parent.to_str().unwrap(), "--at", "100"]).stdout)
        .lines()
        .find_map(|l| l.strip_prefix("run ").map(PathBuf::from))
        .unwrap();
    pt(&[
        "autoplay",
        f.to_str().unwrap(),
        "--action-space",
        "combos",
        "--policy",
        "mock",
        "--planner",
        "mock",
        "--max-time",
        "1s",
    ]);
    let (po, fo) = (g.join("po"), g.join("fo"));
    pt(&[
        "export-imitation",
        parent.to_str().unwrap(),
        "--out",
        po.to_str().unwrap(),
    ]);
    pt(&[
        "export-imitation",
        f.to_str().unwrap(),
        "--out",
        fo.to_str().unwrap(),
    ]);
    let (pe, fe) = (examples(&po), examples(&fo));
    // decisions at 0, 15, .. 90 precede the cut; the new invocation starts at 100
    // (the child's 1 s: a death in the first hash chunk of a step now ends that step there, at tick 120, so the
    // decision after the one at 115 comes at 120 and the second falls into the same second: five, not four)
    assert_eq!(fe.len(), 7 + 5);
    assert_eq!(fe[7]["tick"], 100);
    assert_eq!(fe[7]["deltas"], serde_json::json!([]));
    for (a, b) in pe.iter().zip(&fe).take(7) {
        for k in SHARED.into_iter().chain(["action", "buttons"]) {
            assert_eq!(a[k], b[k], "{k} at tick {}", a["tick"]);
        }
    }
    let parent_name = parent.file_name().unwrap().to_str().unwrap();
    for e in &fe {
        assert_eq!(
            e["provenance"]["parent"],
            serde_json::json!({"run": parent_name, "tick": 100})
        );
    }
    assert!(pe[0]["provenance"].get("parent").is_none());
}

#[test]
fn pinned_runs_export_their_build_commit() {
    let base = Path::new(env!("CARGO_TARGET_TMPDIR")).join("im_build");
    let _ = Command::new("chmod")
        .args(["-R", "u+w"])
        .arg(&base)
        .status(); // cached snapshots are read-only
    let _ = fs::remove_dir_all(&base);
    let dir = base.join("game");
    fs::create_dir_all(&dir).unwrap();
    let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    fs::copy(tests.join("mock_adapter.py"), dir.join("adapter.py")).unwrap();
    fs::write(
        dir.join("playtrace.toml"),
        format!("adapter = [\"python3\", \"adapter.py\"]\nhash_interval = 30\n\n[policies.mock]\ncmd = [\"python3\", {:?}]\n", tests.join("mock_policy.py").to_str().unwrap()),
    )
    .unwrap();
    fs::write(dir.join(".gitignore"), "runs/\n").unwrap();
    let git = |args: &[&str]| {
        let o = Command::new("git")
            .arg("-C")
            .arg(&dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            o.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        String::from_utf8(o.stdout).unwrap()
    };
    git(&["init", "-q"]);
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "init"]);
    let head = git(&["rev-parse", "HEAD"]).trim().to_string();
    let cache = base.join("cache");
    let run = |args: &[&str]| {
        let o = Command::new(BIN)
            .args(args)
            .env("PLAYTRACE_CACHE", &cache)
            .output()
            .unwrap();
        assert!(
            o.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        String::from_utf8(o.stdout).unwrap()
    };
    let out = run(&[
        "autoplay",
        dir.to_str().unwrap(),
        "--action-space",
        "combos",
        "--start",
        "story",
        "--mode",
        "assisted",
        "--policy",
        "mock",
        "--max-time",
        "1s",
    ]);
    let r = out
        .lines()
        .find_map(|l| l.strip_prefix("run "))
        .unwrap()
        .to_string();
    let o = base.join("out");
    run(&["export-imitation", &r, "--out", o.to_str().unwrap()]);
    assert!(
        examples(&o)
            .iter()
            .all(|e| e["provenance"]["build_commit"] == head.as_str())
    );
}

fn challenge(e: &Value) -> Value {
    e["challenge"].clone()
}

#[test]
fn autoplay_examples_get_their_challenge_bracket_the_same_way_the_gameplay_projection_does() {
    let g = setup("im_chal_auto");
    let run = autoplay_run(&g);
    let out = g.join("out");
    pt(&[
        "export-imitation",
        run.to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
    ]);
    let ex = examples(&out);
    let at = |t: u64| ex.iter().find(|e| e["tick"] == t).unwrap();
    // ticks 0 and 15 precede the first fail (tick 20)
    assert!(challenge(at(0)).is_null() && challenge(at(15)).is_null());
    // a fail with no attempt opens an inferred bracket, replaced by the real attempt at tick 196
    let inferred = serde_json::json!({"name": "wall", "start_tick": 20, "inferred": true, "result": "superseded", "end_tick": 196, "retries": 1});
    assert!(
        (30..=195).step_by(15).all(|t| challenge(at(t)) == inferred),
        "{:?}",
        ex.iter().map(challenge).collect::<Vec<_>>()
    );
    // the real attempt never resolves before the run ends
    let open = serde_json::json!({"name": "wall", "start_tick": 196, "inferred": false, "result": "unresolved", "retries": 0});
    assert!((210..=285).step_by(15).all(|t| challenge(at(t)) == open));
    // the projection counts the same decisions in the same bracket
    let md = String::from_utf8_lossy(&pt(&["project", run.to_str().unwrap(), "gameplay"]).stdout)
        .into_owned();
    let n = ex
        .iter()
        .filter(|e| e["challenge"]["inferred"] == true)
        .count();
    assert_eq!(n, 12, "decisions at ticks 30, 45, .. 195");
    assert!(
        md.contains(&format!("| wall (inferred) | 1 | {n} |")),
        "{md}"
    );
}

#[test]
fn act_examples_get_success_and_fail_results_and_the_short_outcome_stays() {
    let g = setup("im_chal_act");
    let new = |g: &Path| {
        String::from_utf8_lossy(
            &pt(&[
                "new",
                g.to_str().unwrap(),
                "--start",
                "story",
                "--mode",
                "assisted",
            ])
            .stdout,
        )
        .lines()
        .find_map(|l| l.strip_prefix("run ").map(String::from))
        .unwrap()
    };
    let play = |run: &str, cmds: &[&str]| {
        for c in cmds {
            let mut a = vec!["act", run];
            a.extend(c.split(' '));
            pt(&a);
        }
    };
    // attempt at tick 1, then the wall fails it at tick 20
    let failed = new(&g);
    play(
        &failed,
        &["hold jump right 5", "hold right 60", "hold right 40"],
    );
    // fail at 20 (inferred bracket), attempt at 21 replaces it, success at 25
    let cleared = new(&g);
    play(
        &cleared,
        &[
            "hold right 20",
            "hold right jump 2",
            "hold right 1",
            "hold right 10",
            "hold right 60",
        ],
    );
    let out = g.join("out");
    pt(&[
        "export-imitation",
        &failed,
        &cleared,
        "--out",
        out.to_str().unwrap(),
    ]);
    let ex = examples(&out);
    let (f, c): (Vec<&Value>, Vec<&Value>) = (ex[..3].iter().collect(), ex[3..].iter().collect());
    assert!(
        challenge(f[0]).is_null(),
        "the attempt happens inside this act, after it starts"
    );
    assert_eq!(
        challenge(f[1]),
        serde_json::json!({"name": "wall", "start_tick": 1, "inferred": false, "result": "fail", "end_tick": 20, "retries": 0})
    );
    assert!(
        challenge(f[2]).is_null(),
        "after the fail, outside any bracket"
    );
    // a death ends the step at the end of its hash chunk (tick 30), so the walk's later falls are not part of it
    assert_eq!(
        f[1]["outcome"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|k| *k == "fall")
            .count(),
        3,
        "the short outcome is still there"
    );
    assert_eq!(
        challenge(c[1]),
        serde_json::json!({"name": "wall", "start_tick": 20, "inferred": true, "result": "superseded", "end_tick": 21, "retries": 1})
    );
    assert_eq!(
        challenge(c[2]),
        serde_json::json!({"name": "wall", "start_tick": 21, "inferred": false, "result": "success", "end_tick": 25, "retries": 0})
    );
    assert_eq!(
        challenge(c[3])["result"],
        "success",
        "tick 23 is still inside the bracket that closes at 25"
    );
    assert!(challenge(c[4]).is_null());
}

// ---- buttons action space ----

fn buttons_autoplay_run(g: &Path, policy_flags: &str) -> PathBuf {
    let toml = fs::read_to_string(g.join("playtrace.toml")).unwrap();
    fs::write(
        g.join("playtrace.toml"),
        toml.replace(
            "mock_policy.py\"]",
            &format!("mock_policy.py\", {policy_flags}]"),
        ),
    )
    .unwrap();
    run_line(&pt(&[
        "autoplay",
        g.to_str().unwrap(),
        "--start",
        "story",
        "--mode",
        "assisted",
        "--policy",
        "mock",
        "--planner",
        "mock",
        "--planner-every",
        "1s",
        "--max-time",
        "5s",
    ]))
}

#[test]
fn buttons_examples_have_the_act_format_and_equal_what_the_policy_saw() {
    let g = setup("im_btn");
    let probs = r#""--probabilities", "{\"left\": 0.1, \"right\": 0.8, \"jump\": 0.4}""#;
    let run = buttons_autoplay_run(&g, &format!("\"--record\", {probs}"));
    let out = g.join("out");
    pt(&[
        "export-imitation",
        run.to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
    ]);
    let ex = examples(&out);
    let seen: Vec<Value> = fs::read_to_string(run.join("autoplay/policy-inputs.jsonl"))
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(seen.len(), ex.len());
    let d = core(&run, "decision");
    for ((e, input), (_, dec)) in ex.iter().zip(&seen).zip(&d) {
        for k in ["tick", "t_s", "goal", "summary", "deltas"] {
            assert_eq!(e[k], input[k], "field {k}");
        }
        for k in ["tick", "text", "ui"] {
            assert_eq!(
                e["observation"][k], input["observation"][k],
                "observation.{k}"
            );
        }
        // the input's `buttons` / `held` are the example's `allowed_buttons` / `held_before`; no combo fields
        assert_eq!(e["allowed_buttons"], input["buttons"]);
        assert_eq!(e["held_before"], input["held"]);
        assert!(
            input.get("actions").is_none()
                && e.get("actions").is_none()
                && e.get("last_action").is_none()
        );
        // the answer: held set joined "+" in hello.buttons order, as an act example writes it
        let held: Vec<&str> = e["held"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| b.as_str().unwrap())
            .collect();
        assert_eq!(
            e["action"],
            if held.is_empty() {
                "none".to_string()
            } else {
                held.join("+")
            }
        );
        assert_eq!(e["buttons"], e["held"]);
        assert_eq!(e["held"], dec["held"]);
        assert_eq!(
            e["probabilities"],
            serde_json::json!({"left": 0.1, "right": 0.8, "jump": 0.4})
        );
        // MIN over buttons of p(chosen answer): p_hold if held, else 1 - p_hold
        let want = [("left", 0.1), ("right", 0.8), ("jump", 0.4)]
            .iter()
            .map(|(b, p): &(&str, f64)| if held.contains(b) { *p } else { 1.0 - p })
            .fold(1.0, f64::min);
        assert_eq!(e["confidence"], want);
    }
    assert_eq!(ex[0]["held_before"], serde_json::json!([]));
    assert_eq!(ex[1]["held_before"], ex[0]["held"]);
}

#[test]
fn old_combo_runs_without_action_space_export_unchanged() {
    let g = setup("im_oldcombo");
    let run = run_line(&pt(&[
        "autoplay",
        g.to_str().unwrap(),
        "--action-space",
        "combos",
        "--start",
        "story",
        "--mode",
        "assisted",
        "--policy",
        "mock",
        "--planner",
        "mock",
        "--max-time",
        "3s",
    ]));
    let (a, b) = (g.join("a"), g.join("b"));
    pt(&[
        "export-imitation",
        run.to_str().unwrap(),
        "--out",
        a.to_str().unwrap(),
    ]);
    // make the config look like one written before action_space/buttons existed
    let path = run.join("autoplay/config.json");
    let mut cfg: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    for s in cfg["segments"].as_array_mut().unwrap() {
        s.as_object_mut().unwrap().remove("action_space");
        s.as_object_mut().unwrap().remove("buttons");
    }
    fs::write(&path, serde_json::to_string(&cfg).unwrap()).unwrap();
    pt(&[
        "export-imitation",
        run.to_str().unwrap(),
        "--out",
        b.to_str().unwrap(),
    ]);
    let (ea, eb) = (examples(&a), examples(&b));
    assert!(
        !ea.is_empty()
            && ea[0]["actions"]
                .as_array()
                .unwrap()
                .contains(&Value::from("keep"))
            && ea[0].get("held").is_none()
    );
    assert_eq!(ea, eb);
    pt(&["replay", run.to_str().unwrap()]);
}
