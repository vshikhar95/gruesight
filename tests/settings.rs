//! Run settings: header fields, presets, the run config file,
//! fork tightening, per-call overrides, GRUESIGHT_RUN and the data policy, against the mock adapter.

mod common;
use common::{BIN, err, game_with_toml, ok, pt, run_of, test_script};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn setup(name: &str) -> PathBuf {
    let extra = format!(
        "[policies.mock]\ncmd = [\"python3\", {:?}, \"--record\"]\n",
        test_script("mock_policy.py").to_str().unwrap()
    );
    game_with_toml(name, &["--flights"], &extra)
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

fn new_run(g: &Path, extra: &[&str]) -> String {
    let mut a = vec!["new", g.to_str().unwrap(), "--start", "level1"];
    a.extend(extra);
    run_of(&ok(&a))
}

/// A run with a tap and a hold, as notebook.rs's.
fn played(g: &Path, extra: &[&str]) -> String {
    let run = new_run(g, extra);
    ok(&[
        "act",
        &run,
        "hold jump 1; wait 20; hold right jump 3; wait 30",
    ]);
    run
}

fn write(dir: &Path, name: &str, text: &str) -> PathBuf {
    let p = dir.join(name);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(&p, text).unwrap();
    p
}

const NEW_KEYS: [&str; 6] = [
    "experience_window",
    "memory",
    "who",
    "preset",
    "config",
    "overrides",
];

#[test]
fn a_run_without_new_flags_records_none_of_the_new_fields_and_v1_combinations_stay_accepted() {
    let g = setup("set_legacy");
    let run = new_run(&g, &[]);
    let h = header(&run);
    assert!(NEW_KEYS.iter().all(|k| h.get(k).is_none()), "{h}");
    assert!(!ok(&["new", g.to_str().unwrap(), "--start", "level1"]).contains("settings:"));
    // v1 only: --strict --facts told stays accepted (the rejection applies to runs that use the new settings)
    let both = new_run(&g, &["--strict", "--facts", "told"]);
    assert_eq!(header(&both)["facts"], json!(["experience", "told"]));
    // v1 per-call flags stay authoritative: --facts told is a full override, --notes needs no header field
    ok(&["act", &run, "--facts", "told", "--notes", "look"]);
    assert!(NEW_KEYS.iter().all(|k| header(&run).get(k).is_none()));
    // `--notes` / `--notebook` alone are v1 flags: they do not switch the new fields on
    let nb = g.join("arm.jsonl");
    let r = new_run(&g, &["--notes=both", "--notebook", nb.to_str().unwrap()]);
    assert!(NEW_KEYS.iter().all(|k| header(&r).get(k).is_none()));
}

#[test]
fn presets_round_trip_into_the_header_and_print_the_effective_settings() {
    let g = setup("set_presets");
    let out = ok(&[
        "new",
        g.to_str().unwrap(),
        "--start",
        "level1",
        "--preset",
        "learn",
    ]);
    assert!(out.contains("settings: mode=blind strict=false facts=experience window=run memory=on/reflect-self notebook=default lexicon=none"), "{out}");
    let h = header(&run_of(&out));
    assert_eq!(h["preset"], "learn");
    assert_eq!(h["facts"], json!(["experience"]));
    assert_eq!(h["experience_window"], "run");
    assert_eq!(
        h["memory"],
        json!({"read": "on", "write": "reflect-self", "shown": 5})
    );
    assert!(h.get("config").is_none() && h.get("who").is_none());
    // the assisted preset sets mode and told; told and learn-free differ in the channels and the write setting
    let a = header(&new_run(&g, &["--preset", "assisted"]));
    assert_eq!(
        (a["mode"].as_str(), &a["facts"], &a["memory"]["read"]),
        (
            Some("assisted"),
            &json!(["experience", "told"]),
            &json!("off")
        )
    );
    let t = header(&new_run(&g, &["--preset", "told"]));
    assert_eq!(
        (
            t["mode"].as_str(),
            &t["facts"],
            &t["memory"]["read"],
            &t["memory"]["write"]
        ),
        (
            Some("blind"),
            &json!(["experience", "told"]),
            &json!("on"),
            &json!("off")
        )
    );
    assert_eq!(
        header(&new_run(&g, &["--preset", "learn-free"]))["memory"]["write"],
        "free"
    );
    let p = header(&new_run(&g, &["--preset", "play"]));
    assert_eq!(
        (&p["memory"]["read"], &p["memory"]["write"]),
        (&json!("off"), &json!("off"))
    );
    // labels and a model pair
    let w = header(&new_run(
        &g,
        &[
            "--preset",
            "read",
            "--player-model",
            "m1",
            "--writer-model",
            "m2",
        ],
    ));
    assert_eq!(
        w["who"],
        json!({"player_model": "m1", "writer_model": "m2"})
    );
    assert!(err(&["new", g.to_str().unwrap(), "--preset", "nope"]).contains("unknown preset"));
    // a flag alone (no preset) also writes the fields, with the defaults
    let m = header(&new_run(&g, &["--memory", "on"]));
    assert_eq!(
        (&m["mode"], &m["facts"], &m["memory"]),
        (
            &json!("blind"),
            &json!(["experience"]),
            &json!({"read": "on", "write": "off", "shown": 5})
        )
    );
}

#[test]
fn precedence_is_flag_over_config_over_preset_over_default_and_the_config_is_hashed_and_copied() {
    let g = setup("set_config");
    let c = g.join("runs/cfg"); // a config notebook must resolve under the runs dir
    let _ = fs::remove_dir_all(&c);
    let cfg = write(
        &c,
        "run.toml",
        "# a comment\npreset = \"learn\"\n[memory]\nshown = 3\nnotebook = \"nbs/arm.jsonl\"\n[who]\nplayer_model = \"claude-x\"\n[limits]\nrecap_last_turns = 10\n",
    );
    let out = ok(&[
        "new",
        g.to_str().unwrap(),
        "--start",
        "level1",
        "--config",
        cfg.to_str().unwrap(),
        "--notes-shown",
        "2",
        "--memory-write",
        "free",
    ]);
    let run = run_of(&out);
    let h = header(&run);
    assert_eq!(h["preset"], "learn");
    assert_eq!(h["memory"]["shown"], 2, "flag over config");
    assert_eq!(h["memory"]["write"], "free", "flag over preset");
    assert_eq!(h["memory"]["read"], "on", "preset over default");
    assert!(
        h["memory"]["notebook"]
            .as_str()
            .unwrap()
            .ends_with("nbs/arm.jsonl"),
        "{h}"
    );
    assert_eq!(h["who"]["player_model"], "claude-x");
    assert_eq!(
        h["overrides"],
        json!([{"field": "memory.shown", "config": "3", "flag": "2"}])
    );
    // the config travels with the run, byte for byte; its recorded sha ignores comments and order
    assert_eq!(
        fs::read(Path::new(&run).join("config.toml")).unwrap(),
        fs::read(&cfg).unwrap()
    );
    let sha = h["config"]["sha256"].as_str().unwrap().to_string();
    assert_eq!(
        (h["config"]["file"].as_str(), sha.len()),
        (Some("run.toml"), 64)
    );
    let same = write(&c, "same.toml", "[limits]\nrecap_last_turns = 10\n[who]\nplayer_model = \"claude-x\"\n[memory]\nnotebook = \"nbs/arm.jsonl\"\nshown = 3\npreset_unused = 0\n".replace("preset_unused = 0\n", "").as_str());
    let _ = same; // (a reordered file without the `preset` line differs in value, so only the next two files are compared)
    let a = write(&c, "a.toml", "# one\nstrict = false\nmode = \"blind\"\n");
    let b = write(
        &c,
        "b.toml",
        "mode = \"blind\"\n\n   strict = false # two\n",
    );
    let sha_of = |p: &Path| {
        header(&run_of(&ok(&[
            "new",
            g.to_str().unwrap(),
            "--start",
            "level1",
            "--config",
            p.to_str().unwrap(),
        ])))["config"]["sha256"]
            .clone()
    };
    assert_eq!(sha_of(&a), sha_of(&b));
    assert_ne!(sha_of(&a), json!(sha));
    // no override is recorded when the flag agrees with the config, or when only the preset supplies the value
    let h2 = header(&run_of(&ok(&[
        "new",
        g.to_str().unwrap(),
        "--start",
        "level1",
        "--config",
        cfg.to_str().unwrap(),
        "--notes-shown",
        "3",
        "--memory-write",
        "free",
    ])));
    assert!(h2.get("overrides").is_none(), "{h2}");
    // mode: flag > config
    let m = write(&c, "mode.toml", "mode = \"assisted\"\n");
    let h3 = header(&run_of(&ok(&[
        "new",
        g.to_str().unwrap(),
        "--start",
        "level1",
        "--config",
        m.to_str().unwrap(),
        "--mode",
        "blind",
    ])));
    assert_eq!(
        (&h3["mode"], &h3["overrides"]),
        (
            &json!("blind"),
            &json!([{"field": "mode", "config": "assisted", "flag": "blind"}])
        )
    );
    // unknown keys, the reserved lexicon and a disagreeing duplicate are errors
    for (name, text, want) in [
        ("bad.toml", "bogus = 1\n", "unknown field"),
        (
            "lex.toml",
            "[lexicon]\nfile = \"missing.toml\"\n",
            "lexicon",
        ),
        (
            "shown.toml",
            "[limits]\nnotes_shown = 4\n",
            "use memory.shown",
        ),
        (
            "flights.toml",
            "[limits]\nexperience_window_flights = 6\n",
            "never had an effect",
        ),
        ("empty.toml", "", "sets nothing"),
        ("comments.toml", "# goal to come\n\n", "sets nothing"),
    ] {
        let p = write(&c, name, text);
        let e = err(&["new", g.to_str().unwrap(), "--config", p.to_str().unwrap()]);
        assert!(e.contains(want), "{name}: {e}");
    }
}

#[test]
fn memory_shown_sets_the_notes_count_and_the_filter_matches_only_labelled_notes() {
    let g = setup("set_shown");
    let gd = g.to_str().unwrap();
    let seed = played(&g, &[]);
    for i in 0..4 {
        ok(&[
            "save-note",
            "--run",
            &seed,
            "--notebook",
            g.join("runs/notebook.jsonl").to_str().unwrap(),
            &format!("fact {i}"),
        ]);
    }
    // the default is 5; this run shows 2 without any per-call flag (memory.read=on is in the header)
    let r5 = played(&g, &["--preset", "read"]);
    assert!(ok(&["act", &r5, "look"]).contains("NOTES (yours, may be wrong) 4 of 4:"));
    let r2 = played(&g, &["--preset", "read", "--notes-shown", "2"]);
    let shown = ok(&["act", &r2, "look"]);
    assert!(
        shown.contains("NOTES (yours, may be wrong) 2 of 4:")
            && shown.contains("fact 3")
            && !shown.contains("fact 1"),
        "{shown}"
    );
    // a run with memory off shows nothing, whatever the notebook holds
    assert!(!ok(&["act", &played(&g, &["--preset", "play"]), "look"]).contains("NOTES"));
    // notes carry no source/model yet, so a filter never matches them
    let f = played(
        &g,
        &[
            "--preset",
            "read",
            "--notes-from",
            "source=reflect-self,model=m",
        ],
    );
    assert!(!ok(&["act", &f, "look"]).contains("NOTES"));
    assert_eq!(
        header(&f)["memory"]["filter"],
        json!({"source": "reflect-self", "model": "m"})
    );
    assert!(err(&["new", gd, "--notes-from", "colour=red"]).contains("--notes-from"));
    // autoplay reads the same fields: both notes, 2 shown
    let a = ok(&[
        "autoplay",
        gd,
        "--start",
        "level1",
        "--policy",
        "mock",
        "--preset",
        "read",
        "--notes-shown",
        "2",
        "--max-time",
        "1s",
    ]);
    let cfg: Value = serde_json::from_str(
        &fs::read_to_string(Path::new(&run_of(&a)).join("autoplay/config.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        (
            cfg["segments"][0]["notes"].as_str(),
            cfg["segments"][0]["notes_snapshot"]["n"].as_u64()
        ),
        (Some("both"), Some(4))
    );
}

#[test]
fn a_run_with_new_fields_takes_only_tighter_calls_and_a_v1_run_is_unchanged() {
    let g = setup("set_act");
    let nb = g.join("runs/arm.jsonl");
    let seed = played(&g, &[]);
    ok(&[
        "save-note",
        "--run",
        &seed,
        "--notebook",
        g.join("runs/notebook.jsonl").to_str().unwrap(),
        "arm-less fact",
    ]);
    // facts: a looser call is refused; a tighter or equal one is applied
    let play = played(&g, &["--preset", "play"]);
    assert!(
        err(&["act", &play, "--facts", "told", "look"])
            .contains("run fixes facts=experience; fork to change it")
    );
    assert!(ok(&["act", &play, "--facts", "none", "look"]).contains("You stand"));
    assert!(ok(&["act", &play, "--strict", "look"]).contains("You stand"));
    assert!(ok(&["act", &play, "--facts", "experience", "look"]).contains("You stand"));
    // memory: --notes on a memory-off run is looser; the notebook is fixed by the run
    assert!(
        err(&["act", &play, "--notes", "look"])
            .contains("run fixes memory.read=off; fork to change it")
    );
    let read = played(&g, &["--preset", "read"]);
    assert!(ok(&["act", &read, "--notes", "look"]).contains("NOTES"));
    assert!(
        err(&["act", &read, "--notebook", nb.to_str().unwrap(), "look"])
            .contains("run fixes memory.notebook=default; fork to change it")
    );
    // window run -> fork is tighter (the flag is accepted)
    assert!(ok(&["act", &read, "--experience-since-fork", "look"]).contains("You stand"));
    // a fixed notebook other than the default: the same path is accepted, another refused
    let arm = played(
        &g,
        &["--preset", "learn-free", "--notebook", nb.to_str().unwrap()],
    );
    assert!(
        !ok(&["act", &arm, "look"]).contains("NOTES"),
        "the arm notebook is empty"
    );
    assert!(ok(&["act", &arm, "--notebook", nb.to_str().unwrap(), "look"]).contains("You stand"));
    assert!(
        err(&[
            "act",
            &arm,
            "--notebook",
            g.join("other.jsonl").to_str().unwrap(),
            "look"
        ])
        .contains("run fixes memory.notebook=")
    );
    ok(&["save-note", "--run", &arm, "arm fact"]); // `note` follows the run's notebook
    assert!(fs::read_to_string(&nb).unwrap().contains("arm fact"));
    assert!(ok(&["act", &arm, "look"]).contains("arm fact"));
    // a v1 run: --facts told is a full override and --notes decides per call (tests/facts.rs, tests/notebook.rs hold the rest)
    let v1 = played(&g, &[]);
    assert!(ok(&["act", &v1, "--facts", "told", "look"]).contains("You stand"));
    assert!(ok(&["act", &v1, "--notes", "look"]).contains("NOTES"));
}

#[test]
fn fork_may_change_memory_window_and_who_and_only_tighten_strict_and_facts() {
    let g = setup("set_fork");
    let c = g.parent().unwrap().join("set_fork_cfg");
    let _ = fs::remove_dir_all(&c);
    let cfg = write(&c, "run.toml", "[data_policy.\"p/m\"]\ntrain = true\n");
    let p = played(
        &g,
        &["--preset", "assisted", "--config", cfg.to_str().unwrap()],
    );
    let out = ok(&[
        "fork",
        &p,
        "--at",
        "30",
        "--memory",
        "on",
        "--notes-shown",
        "2",
        "--player-model",
        "m1",
        "--experience-window",
        "fork",
    ]);
    assert!(
        out.contains(
            "settings: mode=assisted strict=false facts=experience,told window=fork memory=on/off"
        ),
        "{out}"
    );
    let f = run_of(&out);
    let h = header(&f);
    assert_eq!(
        (
            &h["memory"]["read"],
            &h["memory"]["shown"],
            &h["who"]["player_model"],
            &h["experience_window"]
        ),
        (&json!("on"), &json!(2), &json!("m1"), &json!("fork"))
    );
    assert_eq!(h["preset"], "assisted", "inherited");
    assert_eq!(h["config"], header(&p)["config"]);
    assert!(
        Path::new(&f).join("config.toml").is_file(),
        "the config travels with the fork"
    );
    assert!(ok(&["replay", &f]).starts_with("ok: replayed 30 ticks"));
    // tightening: strict together with dropping told, or just a subset of the facts
    let t = ok(&["fork", &p, "--at", "30", "--strict", "--facts", "none"]);
    let th = header(&run_of(&t));
    assert_eq!((&th["strict"], &th["facts"]), (&json!(true), &json!([])));
    assert!(
        err(&["fork", &p, "--at", "30", "--strict"]).contains("strict hides every authored line")
    );
    ok(&["fork", &p, "--at", "30", "--facts", "experience"]);
    // loosening or changing the mode is refused, from a tightened parent too
    let play = played(&g, &["--preset", "play"]);
    assert!(
        err(&["fork", &play, "--at", "30", "--facts", "told"])
            .contains("run fixes facts=experience")
    );
    assert!(
        err(&["fork", &play, "--at", "30", "--preset", "assisted"])
            .contains("run fixes mode=blind")
    );
    assert!(
        err(&["fork", &play, "--at", "30", "--preset", "told"])
            .contains("run fixes facts=experience")
    );
    let strict = played(&g, &["--preset", "play", "--strict"]);
    assert!(err(&["fork", &strict, "--at", "30", "--preset", "told"]).contains("run fixes"));
    // a fork of a v1 run with no new flag is untouched; --strict alone tightens its header
    let v1 = played(&g, &[]);
    assert!(
        header(&run_of(&ok(&["fork", &v1, "--at", "30"])))
            .get("memory")
            .is_none()
    );
    let s = header(&run_of(&ok(&["fork", &v1, "--at", "30", "--strict"])));
    assert_eq!(s["strict"], true);
    assert!(s.get("memory").is_none());
}

#[test]
fn new_settings_reject_nonsense_combinations_that_v1_accepts() {
    let g = setup("set_reject");
    let gd = g.to_str().unwrap();
    let told = write(&g, "told.txt", "a hint\n");
    assert!(
        err(&["new", gd, "--preset", "assisted", "--strict"])
            .contains("strict hides every authored line")
    );
    assert!(
        err(&[
            "new",
            gd,
            "--preset",
            "play",
            "--told-file",
            told.to_str().unwrap()
        ])
        .contains("--told-file needs the told channel")
    );
    assert!(
        err(&[
            "new",
            gd,
            "--preset",
            "play",
            "--facts",
            "none",
            "--experience-window",
            "fork"
        ])
        .contains("window=fork needs the experience channel")
    );
    assert!(err(&["new", gd, "--preset", "play", "--facts", "oracle"]).contains("oracle"));
    // the same flags without any new setting are v1 and stay accepted
    ok(&["new", gd, "--strict", "--facts", "told"]);
    ok(&[
        "new",
        gd,
        "--facts",
        "none",
        "--told-file",
        told.to_str().unwrap(),
    ]);
}

#[test]
fn gruesight_run_supplies_the_run_and_a_first_word_that_is_no_run_dir_joins_the_command() {
    let g = setup("set_env");
    let run = new_run(&g, &[]);
    let at = |args: &[&str]| {
        let o = Command::new(BIN)
            .args(args)
            .env("GRUESIGHT_RUN", &run)
            .output()
            .unwrap();
        assert!(
            o.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        String::from_utf8_lossy(&o.stdout).into_owned()
    };
    at(&["act", "hold", "right", "5"]);
    assert!(ok(&["replay", &run]).starts_with("ok: replayed 5 ticks"));
    assert!(at(&["act", "look"]).contains("You stand"));
    // an explicit run dir still wins over the variable
    let other = new_run(&g, &[]);
    at(&["act", &other, "wait", "3"]);
    assert!(
        ok(&["replay", &other]).starts_with("ok: replayed 3 ticks")
            && ok(&["replay", &run]).starts_with("ok: replayed 5 ticks")
    );
    // the note commands take the run, and through it the game
    assert!(
        at(&[
            "save-note",
            "--notebook",
            g.join("runs/notebook.jsonl").to_str().unwrap(),
            "found it"
        ])
        .starts_with("noted ")
    );
    let seen = at(&["list-notes"]);
    assert!(seen.contains("found it"), "{seen}");
    // without the variable a missing run is an error
    let o = Command::new(BIN)
        .args(["act"])
        .env_remove("GRUESIGHT_RUN")
        .output()
        .unwrap();
    assert!(!o.status.success() && String::from_utf8_lossy(&o.stderr).contains("GRUESIGHT_RUN"));
}

#[test]
fn notes_with_a_space_names_the_equals_spelling() {
    let g = setup("set_notes_word");
    let run = new_run(&g, &[]);
    for word in ["planner", "both", "off"] {
        let e = err(&["act", "--notes", word, &run, "look"]);
        assert!(e.contains(&format!("--notes={word}")), "{e}");
    }
    assert!(err(&["new", g.to_str().unwrap(), "--notes", "planner"]).contains("--notes=planner"));
    assert!(ok(&["act", "--notes=planner", &run, "look"]).contains("You stand"));
    assert!(
        ok(&["act", "--notes", &run, "look"]).contains("You stand"),
        "bare --notes still means both"
    );
}

#[test]
fn export_imitation_refuses_a_run_whose_data_policy_withholds_training() {
    let g = setup("set_policy");
    let c = g.parent().unwrap().join("set_policy_cfg");
    let _ = fs::remove_dir_all(&c);
    let out = |n: &str| Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("set_policy_out_{n}"));
    let deny = write(
        &c,
        "deny.toml",
        "[data_policy.\"anthropic/claude-haiku-5-5\"]\ntrain = false\n",
    );
    let allow = write(
        &c,
        "allow.toml",
        "[data_policy.\"local/open-model\"]\ntrain = true\n",
    );
    let export =
        |run: &str, n: &str| pt(&["export-imitation", run, "--out", out(n).to_str().unwrap()]);

    let denied = played(
        &g,
        &[
            "--config",
            deny.to_str().unwrap(),
            "--player-model",
            "claude-haiku-5-5",
        ],
    );
    let o = export(&denied, "a");
    assert!(
        !o.status.success()
            && String::from_utf8_lossy(&o.stderr).contains("train=false for claude-haiku-5-5"),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    // a model the policy does not list defaults to train=false; so does a run that records no model
    let unlisted = played(
        &g,
        &[
            "--config",
            allow.to_str().unwrap(),
            "--player-model",
            "other",
        ],
    );
    assert!(
        String::from_utf8_lossy(&export(&unlisted, "b").stderr).contains("train=false for other")
    );
    let nomodel = played(&g, &["--config", allow.to_str().unwrap()]);
    assert!(
        String::from_utf8_lossy(&export(&nomodel, "c").stderr).contains("records no player_model")
    );
    // the permitted model exports; so does a run with no config (legacy)
    let allowed = played(
        &g,
        &[
            "--config",
            allow.to_str().unwrap(),
            "--player-model",
            "open-model",
        ],
    );
    assert!(export(&allowed, "d").status.success());
    assert!(export(&played(&g, &[]), "e").status.success());
    // a config.toml edited after the run no longer matches its recorded sha
    fs::write(
        Path::new(&allowed).join("config.toml"),
        "[data_policy.\"local/open-model\"]\ntrain = true\nview = false\n",
    )
    .unwrap();
    assert!(String::from_utf8_lossy(&export(&allowed, "f").stderr).contains("does not match"));
}

#[test]
fn notebook_paths_must_stay_under_the_runs_dir() {
    let g = setup("set_confine");
    let gd = g.to_str().unwrap();
    let c = g.parent().unwrap().join("set_confine_cfg");
    let _ = fs::remove_dir_all(&c);
    let outside = g.parent().unwrap().join("set_confine_outside");
    fs::create_dir_all(&outside).unwrap();
    let outside_nb = outside.join("nb.jsonl");
    let cfg_with = |nb: &str| write(&c, "run.toml", &format!("[memory]\nnotebook = {nb:?}\n"));
    let refused = |e: String| assert!(e.contains("resolves outside"), "{e}");
    // config: an absolute path, a `..` escape and a symlink escape
    refused(err(&[
        "new",
        gd,
        "--config",
        cfg_with(outside_nb.to_str().unwrap()).to_str().unwrap(),
    ]));
    refused(err(&[
        "new",
        gd,
        "--config",
        cfg_with("../set_confine_outside/nb.jsonl")
            .to_str()
            .unwrap(),
    ]));
    std::os::unix::fs::symlink(&outside, c.join("link")).unwrap();
    refused(err(&[
        "new",
        gd,
        "--config",
        cfg_with("link/nb.jsonl").to_str().unwrap(),
    ]));
    // flags: the same, relative to the runs dir
    new_run(&g, &[]); // creates runs/
    refused(err(&[
        "new",
        gd,
        "--preset",
        "read",
        "--notebook",
        outside_nb.to_str().unwrap(),
    ]));
    refused(err(&[
        "new",
        gd,
        "--preset",
        "read",
        "--notebook",
        g.join("runs/../x.jsonl").to_str().unwrap(),
    ]));
    std::os::unix::fs::symlink(&outside, g.join("runs/link")).unwrap();
    refused(err(&[
        "new",
        gd,
        "--preset",
        "read",
        "--notebook",
        g.join("runs/link/nb.jsonl").to_str().unwrap(),
    ]));
    refused(err(&[
        "fork",
        &new_run(&g, &[]),
        "--at",
        "0",
        "--notebook",
        outside_nb.to_str().unwrap(),
    ]));
    // inside is fine (a file that does not exist yet too), and v1 `--notebook` is unchecked
    ok(&[
        "new",
        gd,
        "--preset",
        "read",
        "--notebook",
        g.join("runs/new-dir/nb.jsonl").to_str().unwrap(),
    ]);
    ok(&[
        "new",
        gd,
        "--notes=both",
        "--notebook",
        outside_nb.to_str().unwrap(),
    ]);
}

/// An experiment keeps its notebooks in its directory under the workspace, which need not be the runs dir: with GRUESIGHT_WORKSPACE naming it, a
/// notebook there is accepted and read back; without it, or anywhere else, it is refused as before.
#[test]
fn a_notebook_in_the_workspace_is_accepted_when_the_workspace_is_named() {
    let g = setup("set_ws_nb");
    let ws = g.parent().unwrap().join("set_ws_nb_workspace");
    let _ = fs::remove_dir_all(&ws);
    fs::create_dir_all(&ws).unwrap();
    let with_ws = |args: &[&str]| {
        Command::new(BIN)
            .args(args)
            .env("GRUESIGHT_WORKSPACE", &ws)
            .output()
            .unwrap()
    };
    assert!(with_ws(&["workspace", "init"]).status.success());
    let nb = ws.join("experiments/game/e/notebooks/a.jsonl");
    fs::create_dir_all(nb.parent().unwrap()).unwrap();
    fs::write(&nb, "").unwrap();
    let gd = g.to_str().unwrap();
    assert!(
        err(&[
            "new",
            gd,
            "--preset",
            "read",
            "--notebook",
            nb.to_str().unwrap()
        ])
        .contains("resolves outside"),
        "no workspace named: refused"
    );
    let o = with_ws(&[
        "new",
        gd,
        "--start",
        "level1",
        "--preset",
        "read",
        "--notebook",
        nb.to_str().unwrap(),
    ]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let run = run_of(&String::from_utf8_lossy(&o.stdout));
    let look = with_ws(&["act", &run, "look"]);
    assert!(
        look.status.success(),
        "read back through the header: {}",
        String::from_utf8_lossy(&look.stderr)
    );
    let outside = g.parent().unwrap().join("set_ws_nb_outside.jsonl");
    let o = with_ws(&[
        "new",
        gd,
        "--start",
        "level1",
        "--preset",
        "read",
        "--notebook",
        outside.to_str().unwrap(),
    ]);
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("resolves outside"),
        "a path outside both roots is refused"
    );
}

/// A workspace root that makes the confinement vacuous (`/`, the home folder) is refused as a workspace and adds no notebook root; a `..` and a symlink escape from a real
/// workspace root are refused like the ones from the runs dir.
#[test]
fn a_vacuous_workspace_is_refused_and_escapes_from_a_real_one_are_too() {
    let g = setup("set_vacuous_ws");
    let gd = g.to_str().unwrap();
    let outside = g.parent().unwrap().join("set_vacuous_outside");
    fs::create_dir_all(&outside).unwrap();
    let outside_nb = outside.join("nb.jsonl");
    let with_ws = |ws: &Path, args: &[&str]| {
        Command::new(BIN)
            .args(args)
            .env("GRUESIGHT_WORKSPACE", ws)
            .output()
            .unwrap()
    };
    let home = std::env::var("HOME").unwrap();
    for bad in [Path::new("/"), Path::new(&home)] {
        let o = with_ws(bad, &["workspace", "init"]);
        assert!(
            !o.status.success()
                && String::from_utf8_lossy(&o.stderr)
                    .contains("home folder or a folder that contains it"),
            "{bad:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        // as a notebook root it adds nothing: a notebook outside the runs dir is refused though it is "inside" `/`
        let o = with_ws(
            bad,
            &[
                "new",
                gd,
                "--start",
                "level1",
                "--preset",
                "read",
                "--notebook",
                outside_nb.to_str().unwrap(),
            ],
        );
        assert!(
            !o.status.success() && String::from_utf8_lossy(&o.stderr).contains("resolves outside"),
            "{bad:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
    }
    // a real workspace: a notebook through `..` or a symlink that leaves it is refused
    let ws = g.parent().unwrap().join("set_vacuous_realws");
    let _ = fs::remove_dir_all(&ws);
    fs::create_dir_all(&ws).unwrap();
    assert!(with_ws(&ws, &["workspace", "init"]).status.success());
    std::os::unix::fs::symlink(&outside, ws.join("link")).unwrap();
    // and so is any file of it but an experiment's notebooks
    for nb in [
        ws.join("../set_vacuous_outside/nb.jsonl"),
        ws.join("link/nb.jsonl"),
        ws.join("experiments/e/nb.jsonl"),
        ws.join("gruesight.db"),
    ] {
        let o = with_ws(
            &ws,
            &[
                "new",
                gd,
                "--start",
                "level1",
                "--preset",
                "read",
                "--notebook",
                nb.to_str().unwrap(),
            ],
        );
        assert!(
            !o.status.success() && String::from_utf8_lossy(&o.stderr).contains("resolves outside"),
            "{nb:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
    }
    let inside = ws.join("experiments/g/e/notebooks/nb.jsonl");
    let o = with_ws(
        &ws,
        &[
            "new",
            gd,
            "--start",
            "level1",
            "--preset",
            "read",
            "--notebook",
            inside.to_str().unwrap(),
        ],
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
}

/// A path-bearing refusal reads differently to a player: the table's entry with no path slot, whatever the path looks like (spaces, a relative form, `key=/x`).
#[test]
fn a_player_reads_no_path_in_a_notebook_refusal() {
    let g = setup("set_player_paths");
    let gd = g.to_str().unwrap();
    let odd = g
        .parent()
        .unwrap()
        .join("set_player paths outside/with spaces");
    fs::create_dir_all(&odd).unwrap();
    let nb = odd.join("nb file.jsonl");
    let as_role = |role: Option<&str>| {
        let mut c = Command::new(BIN);
        c.args([
            "new",
            gd,
            "--start",
            "level1",
            "--preset",
            "read",
            "--notebook",
            nb.to_str().unwrap(),
        ]);
        if let Some(r) = role {
            c.env("GRUESIGHT_ROLE", r);
        }
        String::from_utf8_lossy(&c.output().unwrap().stderr).into_owned()
    };
    let op = as_role(None);
    assert!(
        op.contains("resolves outside") && op.contains("with spaces"),
        "the operator sees the path: {op}"
    );
    let pl = as_role(Some("player"));
    assert!(
        pl.contains("that path is not allowed")
            && !pl.contains("with spaces")
            && !pl.contains("nb file")
            && !pl.contains("set_player")
            && !pl.contains('/'),
        "a player sees no path: {pl}"
    );
}

#[test]
fn a_crafted_header_notebook_fails_loudly_when_read_back() {
    let g = setup("set_crafted");
    let run = new_run(&g, &["--preset", "read"]);
    let trace = Path::new(&run).join("trace.jsonl");
    let orig = fs::read_to_string(&trace).unwrap();
    for bad in ["../x.jsonl", "/etc/x.jsonl", "a/../../x.jsonl"] {
        let mut lines: Vec<String> = orig.lines().map(String::from).collect();
        let mut h: Value = serde_json::from_str(&lines[0]).unwrap();
        h["memory"]["notebook"] = json!(bad);
        lines[0] = h.to_string();
        fs::write(&trace, lines.join("\n") + "\n").unwrap();
        for cmd in [
            vec!["act", &run, "look"],
            vec!["save-note", "--run", &run, "x"],
        ] {
            let e = err(&cmd);
            assert!(e.contains("memory.notebook"), "{bad}: {e}");
        }
    }
}

#[test]
fn config_check_matches_new_validation_and_recorded_sha256() {
    let g = setup("config_check_parity");
    let dir = tempfile::tempdir().unwrap();

    for (name, body) in [
        (
            "read_custom.toml",
            "preset = \"read\"\n[store]\nnote_limit = 750\nbudget_shown = \"start\"\n",
        ),
        (
            "assisted_explicit.toml",
            "mode = \"assisted\"\nfacts = [\"told\", \"experience\"]\n",
        ),
    ] {
        let cfg = write(dir.path(), name, body);
        let cfg_str = cfg.to_str().unwrap();
        let checked_out = pt(&["config", "check", cfg_str, "--json"]);
        assert!(
            checked_out.status.success(),
            "{name}: {}",
            String::from_utf8_lossy(&checked_out.stderr)
        );
        let checked: Value = serde_json::from_slice(&checked_out.stdout).unwrap();
        let run = new_run(&g, &["--config", cfg_str]);
        assert_eq!(
            header(&run)["config"]["sha256"],
            checked["config_sha256"],
            "{name}"
        );
    }

    for (name, body) in [
        (
            "preset_told_strict.toml",
            "preset = \"told\"\nstrict = true\n",
        ),
        (
            "fork_window_no_facts.toml",
            "window = \"fork\"\nfacts = []\n",
        ),
        ("zero_step_budget.toml", "[store]\nstep_budget = 0\n"),
    ] {
        let cfg = write(dir.path(), name, body);
        let cfg_str = cfg.to_str().unwrap();
        let checked_out = pt(&["config", "check", cfg_str, "--json"]);
        assert!(
            !checked_out.status.success(),
            "{name}: config check should fail"
        );
        let new_out = pt(&[
            "new",
            g.to_str().unwrap(),
            "--start",
            "level1",
            "--config",
            cfg_str,
        ]);
        assert!(!new_out.status.success(), "{name}: new should fail");
    }
}

#[test]
fn stale_playtrace_workspace_is_refused_when_gruesight_workspace_is_unset() {
    let g = setup("set_stale_ws");
    let stale = g.parent().unwrap().join("stale_ws");
    let out = Command::new(BIN)
        .args(["new", g.to_str().unwrap(), "--start", "level1"])
        .env_remove("GRUESIGHT_WORKSPACE")
        .env("PLAYTRACE_WORKSPACE", &stale)
        .output()
        .unwrap();
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("PLAYTRACE_WORKSPACE") && err.contains("GRUESIGHT_WORKSPACE"),
        "{err}"
    );
}
