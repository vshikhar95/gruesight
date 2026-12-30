//! W2 agent UX: batched `act`, `tap`, `[autoplay]` defaults, paged dialogue.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_playtrace");

fn game(name: &str, flags: &[&str], extra_toml: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let mut argv = vec![
        format!("{:?}", "python3"),
        format!("{:?}", tests.join("mock_adapter.py").to_str().unwrap()),
    ];
    argv.extend(flags.iter().map(|f| format!("{f:?}")));
    let toml = format!(
        "adapter = [{}]\nhash_interval = 30\n\n[settings]\nspeed = 2\n\n[policies.mock]\ncmd = [\"python3\", {:?}]\n\n{extra_toml}",
        argv.join(", "),
        tests.join("mock_policy.py").to_str().unwrap()
    );
    fs::write(dir.join("playtrace.toml"), toml).unwrap();
    dir
}

fn pt(args: &[&str]) -> Output {
    Command::new(BIN)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn ok(args: &[&str]) -> String {
    let o = pt(args);
    assert!(
        o.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8(o.stdout).unwrap()
}

fn new_run(g: &Path, start: &str) -> String {
    ok(&["new", g.to_str().unwrap(), "--start", start])
        .lines()
        .next()
        .unwrap()
        .strip_prefix("run ")
        .unwrap()
        .to_string()
}

fn file(run: &str, name: &str) -> String {
    fs::read_to_string(Path::new(run).join(name)).unwrap()
}

#[test]
fn batch_equals_separate_acts() {
    let g = game("w2_batch", &["--extra-buttons"], "");
    let (a, b) = (new_run(&g, "level1"), new_run(&g, "level1"));
    let out = ok(&["act", &a, "hold right 10; hold jump 5"]);
    ok(&["act", &b, "hold right 10"]);
    ok(&["act", &b, "hold jump 5"]);
    assert_eq!(file(&a, "inputs.jsonl"), file(&b, "inputs.jsonl"));
    // One call is one step, and every step ends hashed: the separate acts also hash the end of the first one
    // (tick 10, no interval tick), the batch only the end of its one step.
    let no_tick10 = |t: String| {
        t.lines()
            .filter(|l| !l.starts_with(r#"{"tick":10,"#))
            .map(String::from)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        no_tick10(file(&a, "hashes.jsonl")),
        no_tick10(file(&b, "hashes.jsonl"))
    );
    assert!(
        file(&b, "hashes.jsonl")
            .lines()
            .any(|l| l.starts_with(r#"{"tick":10,"#))
            && !file(&a, "hashes.jsonl")
                .lines()
                .any(|l| l.starts_with(r#"{"tick":10,"#))
    );
    // Line 1 is the header (created timestamp); the records after it are identical.
    let t = |r: &str| {
        file(r, "trace.jsonl")
            .lines()
            .skip(1)
            .map(String::from)
            .collect::<Vec<_>>()
    };
    assert_eq!(t(&a), t(&b));
    assert!(t(&a).len() > 2);
    assert!(
        out.contains("> hold right 10") && out.contains("> hold jump 5"),
        "{out}"
    );
    assert_eq!(
        out.matches("You stand at").count(),
        1,
        "perception only after the last command:\n{out}"
    );
    assert!(out.ends_with("\n\n"), "one blank line ends the response");
    ok(&["replay", &a]);
}

#[test]
fn batch_bad_command_runs_nothing() {
    let g = game("w2_batch_err", &[], "");
    let r = new_run(&g, "level1");
    let o = pt(&["act", &r, "hold right 10; hold jmp 5; hold left 3"]);
    assert_eq!(o.status.code(), Some(2));
    let e = String::from_utf8_lossy(&o.stderr);
    assert!(
        e.contains("command 2 of 3") && e.contains("nothing ran"),
        "{e}"
    );
    assert_eq!(file(&r, "inputs.jsonl"), "");
}

#[test]
fn batch_through_the_daemon_matches() {
    let g = game("w2_daemon", &[], "");
    let (a, b) = (new_run(&g, "level1"), new_run(&g, "level1"));
    ok(&["daemon", "start", &a]);
    let served = ok(&["act", &a, "hold right 10; hold jump 5"]);
    ok(&["daemon", "stop", &a]);
    let replayed = ok(&["act", &b, "hold right 10; hold jump 5"]);
    assert_eq!(served, replayed);
    assert_eq!(file(&a, "inputs.jsonl"), file(&b, "inputs.jsonl"));
}

#[test]
fn tap_waits_for_each_page_then_presses_once() {
    let g = game("w2_tap", &["--extra-buttons"], "");
    let r = new_run(&g, "pages");
    let out = ok(&["act", &r, "tap jump --until objective"]);
    for p in 1..=3 {
        assert!(
            out.contains(&format!("(page {p}/3) page text {p}")),
            "{out}"
        );
    }
    assert!(
        out.contains("Control returns") && out.contains("stopped by aim"),
        "{out}"
    );
    // Paced: a buttonless wait to each page, a release frame, then exactly one press and one release per page.
    let inputs = file(&r, "inputs.jsonl");
    let steps: Vec<serde_json::Value> = inputs
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let presses = steps
        .iter()
        .filter(|s| s["buttons"].as_array().is_some_and(|b| !b.is_empty()))
        .count();
    assert_eq!(presses, 3, "{inputs}");
    assert!(
        steps.iter().filter(|s| s["frames"] == 1).count() >= 8
            && steps[0]["buttons"].as_array().unwrap().is_empty()
            && steps[0]["frames"].as_u64() > Some(1)
    );
    ok(&["replay", &r]);
    // The same story played page by page by hand: identical inputs (the last release never happens) and screenplay.
    let r2 = new_run(&g, "pages");
    let hand = "wait-until say --max 300; wait 1; hold jump 1; wait 1; wait-until say --max 300; wait 1; hold jump 1; wait 1; wait-until say --max 300; wait 1; hold jump 1";
    ok(&["act", &r2, hand]);
    assert_eq!(inputs, file(&r2, "inputs.jsonl"));
    let sp = |r: &str| {
        let id = Path::new(r).file_name().unwrap().to_str().unwrap();
        let text = ok(&["project", r, "screenplay"]).replace(id, "RUN");
        text.lines()
            .filter(|l| !l.contains("recorded"))
            .collect::<Vec<_>>()
            .join("\n") // the header line holds a timestamp
    };
    assert_eq!(sp(&r), sp(&r2));
    assert!(sp(&r).contains("(page 2/3)"));
    // --mash presses every other frame without waiting: more presses than pages.
    let r3 = new_run(&g, "pages");
    ok(&["act", &r3, "tap jump --until objective --mash --max 100"]);
    assert!(file(&r3, "inputs.jsonl").lines().count() > steps.len());
}

#[test]
fn tap_never_picks_a_choice_and_max_bounds_it() {
    let g = game("w2_tap_choice", &["--extra-buttons", "--paged-choice"], "");
    let r = new_run(&g, "pages");
    let out = ok(&["act", &r, "tap jump --until objective"]);
    assert!(
        out.contains("stopped at a choice (pick)") && out.contains("pick it yourself"),
        "{out}"
    );
    assert!(!out.contains("Control returns"));
    let r = new_run(&game("w2_tap_max", &["--extra-buttons"], ""), "pages");
    let out = ok(&[
        "act",
        &r,
        "tap jump --until music_cue --max 2 --press 2 --release 3 --mash",
    ]);
    assert!(out.contains("no music_cue within 2 taps"), "{out}");
    assert_eq!(file(&r, "inputs.jsonl").lines().count(), 4);
    let o = pt(&["act", &r, "tap jump --until nope"]);
    assert_eq!(o.status.code(), Some(2));
}

#[test]
fn autoplay_interval_comes_from_the_toml_and_the_flag_wins() {
    let g = game(
        "w2_autoplay",
        &[],
        "[autoplay]\ninterval = \"0.1s\"\nreaction = \"50ms\"\n",
    );
    let cfg = |run: &str| -> serde_json::Value {
        let v: serde_json::Value =
            serde_json::from_str(&file(run, "autoplay/config.json")).unwrap();
        v["segments"][0].clone()
    };
    let go = |extra: &[&str]| {
        let mut a = vec![
            "autoplay",
            g.to_str().unwrap(),
            "--start",
            "story",
            "--policy",
            "mock",
            "--action-space",
            "combos",
            "--max-time",
            "1s",
        ];
        a.extend(extra);
        let out = ok(&a);
        out.lines()
            .find_map(|l| l.strip_prefix("run "))
            .unwrap()
            .to_string()
    };
    let c = cfg(&go(&[]));
    assert_eq!(
        (c["interval_ticks"].as_u64(), c["reaction_ticks"].as_u64()),
        (Some(6), Some(3)),
        "{c}"
    );
    let c = cfg(&go(&["--interval", "0.5s"]));
    assert_eq!(c["interval_ticks"].as_u64(), Some(30));
    fs::write(
        g.join("playtrace.toml"),
        fs::read_to_string(g.join("playtrace.toml"))
            .unwrap()
            .replace("0.1s", "fast"),
    )
    .unwrap();
    let o = pt(&["autoplay", g.to_str().unwrap(), "--policy", "mock"]);
    assert!(!o.status.success() && String::from_utf8_lossy(&o.stderr).contains("duration"));
}
