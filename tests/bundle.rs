//! `playtrace bundle` against the mock adapter and mock renderer.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_playtrace");
const STORY: &str = "hold right 25\nhold jump right 1\nhold right 40\nwait 60\nquit\n";

/// A game dir with the mock adapter and (optionally) the mock renderer; returns it with a recorded story run.
fn setup(name: &str, renderer: bool) -> (PathBuf, String) {
    setup_with(name, renderer, &[])
}

fn setup_with(name: &str, renderer: bool, flags: &[&str]) -> (PathBuf, String) {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let mut toml = format!(
        "adapter = [\"python3\", {:?}{}]\nhash_interval = 30\n\n[settings]\nspeed = 2\n",
        tests.join("mock_adapter.py").to_str().unwrap(),
        flags.iter().map(|f| format!(", {f:?}")).collect::<String>()
    );
    if renderer {
        let r = tests.join("mock_renderer.py");
        let r = r.to_str().unwrap();
        toml += &format!(
            "\n[renderer]\nframes = [\"python3\", {r:?}, \"--frames\"]\naudio = [\"python3\", {r:?}, \"--audio\"]\n"
        );
    }
    fs::write(dir.join("playtrace.toml"), toml).unwrap();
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
        &[],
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

fn pt(args: &[&str], stdin: &str, env: &[(&str, &str)]) -> Output {
    let mut child = Command::new(BIN)
        .args(args)
        .envs(env.iter().copied())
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

/// Run `playtrace bundle`, returning the bundle dir.
fn bundle(run: &str, args: &[&str]) -> PathBuf {
    let mut a = vec!["bundle", run];
    a.extend(args);
    let out = pt(&a, "", &[]);
    assert!(
        out.status.success(),
        "{a:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    PathBuf::from(String::from_utf8(out.stdout).unwrap().trim())
}

fn jsonl(path: &Path) -> Vec<serde_json::Value> {
    fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn manifest(b: &Path) -> serde_json::Value {
    serde_json::from_str(&fs::read_to_string(b.join("manifest.json")).unwrap()).unwrap()
}

fn kinds<'a>(m: &'a serde_json::Value, kind: &str) -> Vec<&'a serde_json::Value> {
    m["files"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["kind"] == kind)
        .collect()
}

#[test]
fn frames_every_with_audio() {
    let (_g, run) = setup("bundle_every", true);
    let b = bundle(&run, &["0-60", "--frames-every", "10", "--audio"]);
    assert_eq!(b, Path::new(&run).join("bundles/0-60"));

    // trace slice: header + only in-range events
    let trace = jsonl(&b.join("trace.jsonl"));
    assert_eq!(trace[0]["type"], "header");
    let full = jsonl(&Path::new(&run).join("trace.jsonl"));
    let want = full[1..]
        .iter()
        .filter(|e| e["tick"].as_u64().unwrap() <= 60)
        .count();
    assert_eq!(trace.len() - 1, want);
    assert!(want < full.len() - 1, "the run has events after tick 60");
    assert!(trace[1..].iter().all(|e| e["tick"].as_u64().unwrap() <= 60));

    // perception/layout at the frame ticks
    let ticks: Vec<u64> = (0..=60).step_by(10).collect();
    let perc: Vec<u64> = jsonl(&b.join("perception.jsonl"))
        .iter()
        .map(|p| p["tick"].as_u64().unwrap())
        .collect();
    assert_eq!(perc, ticks);
    assert_eq!(jsonl(&b.join("layout.jsonl")).len(), ticks.len());
    for t in &ticks {
        assert!(b.join(format!("frames/{t}.png")).is_file(), "frame {t}");
    }
    assert!(b.join("audio.wav").is_file());

    // manifest lists every file with its size
    let m = manifest(&b);
    assert_eq!(m["sampled_ticks"], serde_json::json!(ticks));
    assert_eq!(
        (
            m["from"].as_u64(),
            m["to"].as_u64(),
            m["tick_rate"].as_u64()
        ),
        (Some(0), Some(60), Some(60))
    );
    assert_eq!(m["to_s"], 1.0);
    assert_eq!(kinds(&m, "frame").len(), 7);
    assert_eq!(kinds(&m, "audio").len(), 1);
    let mut listed: Vec<String> = vec![];
    for f in m["files"].as_array().unwrap() {
        let p = f["path"].as_str().unwrap();
        assert_eq!(
            f["bytes"].as_u64().unwrap(),
            fs::metadata(b.join(p)).unwrap().len(),
            "{p}"
        );
        assert!(!f["description"].as_str().unwrap().is_empty());
        listed.push(p.to_string());
    }
    let mut on_disk: Vec<String> = vec!["manifest.json".into()];
    for sub in ["", "frames"] {
        for e in fs::read_dir(b.join(sub)).unwrap() {
            let e = e.unwrap();
            if e.path().is_file() {
                on_disk.push(
                    Path::new(sub)
                        .join(e.file_name())
                        .to_str()
                        .unwrap()
                        .to_string(),
                );
            }
        }
    }
    listed.push("manifest.json".into());
    listed.sort();
    on_disk.sort();
    on_disk.dedup();
    assert_eq!(listed, on_disk);
    assert!(
        m["notes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n.as_str().unwrap().contains("no checks.json"))
    );
    println!("{}", fs::read_to_string(b.join("manifest.json")).unwrap());

    // a rerun replaces the bundle
    fs::write(b.join("stale.txt"), "x").unwrap();
    bundle(&run, &["0-60", "--frames-every", "10"]);
    assert!(!b.join("stale.txt").exists() && !b.join("audio.wav").exists());
}

#[test]
fn frames_at_events() {
    let (_g, run) = setup("bundle_events", true);
    let b = bundle(&run, &["0-150", "--frames-at-events"]);
    let m = manifest(&b);
    let ticks: Vec<u64> = m["sampled_ticks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t.as_u64().unwrap())
        .collect();
    assert_eq!(
        (ticks[0], *ticks.last().unwrap()),
        (0, 126),
        "run ends at tick 126, range clamped"
    );
    assert!(ticks.windows(2).all(|w| w[0] < w[1]));
    assert!(ticks.len() > 2, "story events between the ends: {ticks:?}");
    let frames: Vec<u64> = kinds(&m, "frame")
        .iter()
        .map(|f| f["tick"].as_u64().unwrap())
        .collect();
    assert_eq!(frames, ticks);
    for t in &ticks {
        assert!(b.join(format!("frames/{t}.png")).is_file());
    }
    assert!(
        m["notes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n.as_str().unwrap().contains("clamped"))
    );
}

#[test]
fn video() {
    if Command::new("ffmpeg").arg("-version").output().is_err() {
        eprintln!("skipping video test: ffmpeg is not on PATH");
        return;
    }
    let (_g, run) = setup("bundle_video", true);
    let b = bundle(&run, &["0-60", "--video"]);
    assert!(fs::metadata(b.join("video.mp4")).unwrap().len() > 0);
    let m = manifest(&b);
    let v = kinds(&m, "video");
    assert_eq!(v.len(), 1);
    assert!(v[0]["description"].as_str().unwrap().contains("with audio"));
    assert_eq!(kinds(&m, "frame").len(), 31, "every 2nd tick of 0..=60");
    assert!(!b.join("list.txt").exists());
}

#[test]
fn includes_check_findings_in_range() {
    let (_g, run) = setup_with("bundle_checks", true, &["--teleport-at", "80"]);
    let _ = pt(&["check", &run], "", &[]);
    let report: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(Path::new(&run).join("checks.json")).unwrap())
            .unwrap();
    let all: Vec<u64> = report["checks"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|c| {
            c["findings"]
                .as_array()
                .unwrap()
                .iter()
                .map(|f| f["tick"].as_u64().unwrap())
        })
        .collect();
    assert!(!all.is_empty(), "the story run produces findings: {report}");
    let t = all[0];
    let b = bundle(&run, &[&format!("{t}-{t}")]);
    let got: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(b.join("checks.json")).unwrap()).unwrap();
    let checks = got["checks"].as_array().unwrap();
    assert!(!checks.is_empty());
    for c in checks {
        assert!(c["name"].is_string() && c["status"].is_string() && c["severity"].is_string());
        for f in c["findings"].as_array().unwrap() {
            assert_eq!(f["tick"].as_u64().unwrap(), t);
        }
    }
    let want = all.iter().filter(|&&x| x == t).count();
    let n: usize = checks
        .iter()
        .map(|c| c["findings"].as_array().unwrap().len())
        .sum();
    assert_eq!(n, want);
    assert_eq!(kinds(&manifest(&b), "checks").len(), 1);
}

#[test]
fn renderer_failure_is_reported() {
    let (_g, run) = setup("bundle_fail", true);
    let out = pt(
        &["bundle", &run, "0-60", "--frames-every", "10"],
        "",
        &[("MOCK_RENDER_FAIL", "1")],
    );
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("frames renderer failed") && err.contains("PLAYTRACE RENDER FAILED"),
        "{err}"
    );
    assert!(
        !Path::new(&run).join("bundles/0-60").exists(),
        "no half-written bundle"
    );
}

#[test]
fn no_renderer_configured() {
    let (_g, run) = setup("bundle_norenderer", false);
    let out = pt(&["bundle", &run, "0-60", "--frames-every", "10"], "", &[]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("[renderer] frames"));
    // without frames the bundle still works
    let b = bundle(&run, &["0-60"]);
    assert_eq!(
        manifest(&b)["sampled_ticks"]
            .as_array()
            .unwrap()
            .first()
            .unwrap(),
        0
    );
}
