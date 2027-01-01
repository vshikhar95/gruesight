//! `gruesight judge` and `review-report` against the mock adapter, renderer and judge.

use serde_json::Value;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_gruesight");
const STORY: &str = "hold right 25\nhold jump right 1\nhold right 40\nwait 60\nquit\n";

/// A game dir with the mock adapter, renderer and a `[judges.mock]` judge; returns it with a recorded story run.
fn setup(name: &str, flags: &[&str], judge_flags: &[&str]) -> (PathBuf, String) {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let q = |f: &str| format!("{:?}", tests.join(f).to_str().unwrap());
    let list = |v: &[&str]| v.iter().map(|f| format!(", {f:?}")).collect::<String>();
    let r = q("mock_renderer.py");
    let toml = format!(
        "adapter = [\"python3\", {}{}]\nhash_interval = 30\n\n[settings]\nspeed = 2\n\n[renderer]\nframes = [\"python3\", {r}, \"--frames\"]\naudio = [\"python3\", {r}, \"--audio\"]\n\n[judges.mock]\ncmd = [\"python3\", {}{}]\nmodel = \"mock-1\"\n",
        q("mock_adapter.py"),
        list(flags),
        q("mock_judge.py"),
        list(judge_flags),
    );
    fs::write(dir.join("gruesight.toml"), toml).unwrap();
    let out = pt(
        &[
            "session",
            dir.to_str().unwrap(),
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
    let stdout = String::from_utf8(out.stdout).unwrap();
    let run = stdout
        .lines()
        .next()
        .unwrap()
        .strip_prefix("run ")
        .unwrap()
        .to_string();
    (dir, run)
}

fn pt(args: &[&str], stdin: &str) -> Output {
    let mut child = Command::new(BIN)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn judge(run: &str, aspect: &str, extra: &[&str]) -> Output {
    let mut a = vec!["judge", run, "--aspect", aspect, "--judge", "mock"];
    a.extend(extra);
    pt(&a, "")
}

fn ok(o: &Output) {
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
}

fn json(p: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(p).unwrap_or_else(|e| panic!("{}: {e}", p.display())))
        .unwrap()
}

fn reviews(run: &str, aspect: &str) -> PathBuf {
    Path::new(run).join("reviews").join(aspect)
}

#[test]
fn k_reviews_summary_input_and_bundle_reuse() {
    let (_g, run) = setup("judge_k", &[], &["--score", "3"]);
    ok(&judge(&run, "story-dialogue", &["--k", "3"]));
    let d = reviews(&run, "story-dialogue");
    for i in 0..3 {
        let r = json(&d.join(format!("mock-{i}.json")));
        assert_eq!(r["aspect"], "story-dialogue");
        assert_eq!(r["judge"]["model"], "mock-1");
        assert_eq!(r["score"], if i % 2 == 1 { 4 } else { 3 });
        assert!(d.join(format!("mock-{i}.raw.json")).is_file());
    }
    let text = fs::read_to_string(d.join("mock-0.json")).unwrap();
    assert!(text.find("\"defects\"").unwrap() < text.find("\"score\"").unwrap());
    let s = json(&d.join("mock-summary.json"));
    assert_eq!(
        (
            s["k"].as_u64(),
            s["valid"].as_u64(),
            s["invalid"].as_u64(),
            s["capped"].as_u64()
        ),
        (Some(3), Some(3), Some(0), Some(0))
    );
    assert_eq!(s["scores"], serde_json::json!([3, 4, 3]));
    assert!((s["mean"].as_f64().unwrap() - 10.0 / 3.0).abs() < 1e-9);
    assert!((s["variance"].as_f64().unwrap() - 2.0 / 9.0).abs() < 1e-9);

    let input = d.join("input");
    for f in [
        "instructions.md",
        "rubric.toml",
        "projection.md",
        "review.schema.json",
        "context.json",
        "bundle/manifest.json",
    ] {
        assert!(input.join(f).is_file(), "{f}");
    }
    let ins = fs::read_to_string(input.join("instructions.md")).unwrap();
    assert!(ins.contains("defects") && ins.contains("never see the player's reasoning"));
    let ctx = json(&input.join("context.json"));
    assert_eq!(ctx["caps_in_range"], serde_json::json!([]));
    assert!(ctx["note"].as_str().unwrap().contains("no checks.json"));
    assert!(
        input.join("bundle/frames").is_dir(),
        "renderer configured, so frames are in the bundle"
    );

    // the bundle is reused on a second call
    let manifest = Path::new(&run).join(format!("bundles/0-{}/manifest.json", ctx["range"][1]));
    let before = fs::read(&manifest).unwrap();
    let marker = manifest.with_file_name("reuse-marker"); // a rebuilt bundle would not keep it
    fs::write(&marker, "x").unwrap();
    ok(&judge(&run, "story-dialogue", &[]));
    assert!(marker.is_file(), "bundle was rebuilt");
    assert_eq!(fs::read(&manifest).unwrap(), before);
    assert_eq!(json(&d.join("mock-summary.json"))["k"], 1);
}

#[test]
fn not_assessable_and_report() {
    let (g, run) = setup("judge_report", &[], &["--score", "4"]);
    ok(&judge(&run, "story-dialogue", &["--k", "2"]));
    // a second judged aspect that comes back not assessable
    let na_cfg = fs::read_to_string(g.join("gruesight.toml"))
        .unwrap()
        .replace("\"4\"", "\"not_assessable\"");
    fs::write(g.join("gruesight.toml"), na_cfg).unwrap();
    ok(&judge(&run, "pacing", &[]));
    let s = json(&reviews(&run, "pacing").join("mock-summary.json"));
    assert_eq!(
        (
            s["not_assessable"].as_u64(),
            s["valid"].as_u64(),
            s["scores"].as_array().unwrap().len()
        ),
        (Some(1), Some(1), 0)
    );
    assert!(s["mean"].is_null());
    let rep = pt(&["review-report", &run], "");
    ok(&rep);
    let rep = String::from_utf8(rep.stdout).unwrap();
    let row = |a: &str| {
        rep.lines()
            .find(|l| l.starts_with(&format!("| {a} |")))
            .unwrap_or_else(|| panic!("no row {a}:\n{rep}"))
            .to_string()
    };
    assert!(row("story-dialogue").contains("4.50 ± 0.50 (k=2)"), "{rep}");
    assert!(row("pacing").contains("not assessable"), "{rep}");
    assert!(row("overall").contains("not reviewed") && row("difficulty").contains("not reviewed"));
    assert!(
        row("story-dialogue").contains("> Halt"),
        "defect quote shown: {rep}"
    );
    assert!(rep.contains("## story-dialogue") && rep.contains("mock review 0"));
}

#[test]
fn check_failure_caps_the_score() {
    let (_g, run) = setup("judge_cap", &["--vanish-at", "20"], &["--score", "5"]);
    let c = pt(&["check", &run], "");
    assert_eq!(
        c.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&c.stdout)
    );
    ok(&judge(&run, "staging-continuity", &[]));
    let d = reviews(&run, "staging-continuity");
    let ctx = json(&d.join("input/context.json"));
    assert!(
        ctx["caps_in_range"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["check"] == "story_active" && c["findings"].as_u64().unwrap() > 0),
        "{ctx}"
    );
    let r = json(&d.join("mock-0.json"));
    assert_eq!(r["score"], 3);
    assert_eq!(r["capped"]["judge_score"], 5);
    assert!(
        r["capped"]["checks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c == "story_active")
    );
    assert_eq!(json(&d.join("mock-summary.json"))["capped"], 1);
    assert!(
        fs::read_to_string(d.join("input/instructions.md"))
            .unwrap()
            .contains("story_active")
    );
    // a range with no findings is not capped
    ok(&judge(&run, "staging-continuity", &["--range", "100-120"]));
    assert!(json(&d.join("mock-0.json"))["capped"].is_null());
}

#[test]
fn bad_judges_leave_error_files() {
    for (flag, want) in [
        ("--invalid", "neither a quote"),
        ("--score-first", "before the score"),
        ("--crash", "mock judge crashing"),
    ] {
        let (_g, run) = setup(&format!("judge_bad{flag}"), &[], &[flag]);
        let out = judge(&run, "pacing", &["--k", "2"]);
        assert_eq!(out.status.code(), Some(1), "{flag}");
        let d = reviews(&run, "pacing");
        for i in 0..2 {
            let e = fs::read_to_string(d.join(format!("mock-{i}.error.txt"))).unwrap();
            assert!(e.contains(want), "{flag}: {e}");
            assert!(!d.join(format!("mock-{i}.json")).exists());
        }
        let s = json(&d.join("mock-summary.json"));
        assert_eq!(
            (s["valid"].as_u64(), s["invalid"].as_u64()),
            (Some(0), Some(2))
        );
    }
}

#[test]
fn unknown_aspect_judge_and_rubric_override() {
    let (g, run) = setup("judge_misc", &[], &[]);
    let o = judge(&run, "nonsense", &[]);
    assert!(!o.status.success());
    let e = String::from_utf8_lossy(&o.stderr);
    assert!(
        e.contains("unknown aspect") && e.contains("story-dialogue") && e.contains("overall"),
        "{e}"
    );
    let o = pt(
        &["judge", &run, "--aspect", "pacing", "--judge", "nobody"],
        "",
    );
    assert!(!o.status.success());
    let e = String::from_utf8_lossy(&o.stderr);
    assert!(
        e.contains("configured: mock") && e.contains("[judges.nobody]"),
        "{e}"
    );

    fs::create_dir_all(g.join("rubrics")).unwrap();
    fs::write(
        g.join("rubrics/pacing.toml"),
        "aspect = \"pacing\"\nversion = \"game-7\"\ntitle = \"Game-specific pacing\"\nquestion = \"Is it brisk?\"\nprojection = \"timeline\"\nnot_assessable = \"never\"\n[anchors]\n\"1\" = \"slow\"\n\"3\" = \"ok\"\n\"5\" = \"brisk\"\n",
    )
    .unwrap();
    ok(&judge(&run, "pacing", &[]));
    let ins = fs::read_to_string(reviews(&run, "pacing").join("input/instructions.md")).unwrap();
    assert!(ins.contains("Game-specific pacing") && ins.contains("Is it brisk?"));
    assert_eq!(
        json(&reviews(&run, "pacing").join("input/context.json"))["rubric_version"],
        "game-7"
    );
}

#[test]
fn plugins_file_supplies_a_judge_with_a_relative_cmd() {
    let (_dir, run) = setup("jd_plugins", &[], &[]);
    let pdir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("jd_plugins_file");
    let _ = fs::remove_dir_all(&pdir);
    fs::create_dir_all(&pdir).unwrap();
    fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/mock_judge.py"),
        pdir.join("mock_judge.py"),
    )
    .unwrap();
    fs::write(
        pdir.join("plugins.toml"),
        "[judges.filejudge]\ncmd = [\"python3\", \"mock_judge.py\"]\nmodel = \"f-1\"\n",
    )
    .unwrap();
    let plugins = pdir.join("plugins.toml");
    let o = pt(
        &[
            "judge",
            &run,
            "--aspect",
            "story-dialogue",
            "--judge",
            "filejudge",
            "--plugins",
            plugins.to_str().unwrap(),
        ],
        "",
    );
    ok(&o);
    assert!(
        reviews(&run, "story-dialogue")
            .join("filejudge-0.json")
            .is_file()
    );
    let o = pt(
        &[
            "judge",
            &run,
            "--aspect",
            "story-dialogue",
            "--judge",
            "mock",
            "--plugins",
            plugins.to_str().unwrap(),
        ],
        "",
    );
    ok(&o); // distinct names merge fine
}
