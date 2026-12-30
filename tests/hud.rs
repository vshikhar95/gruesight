//! hud_words and hud_panels against the mock adapter's HUD faults.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_playtrace");
const STORY: &str = "hold right 25\nhold jump right 1\nhold right 40\nwait 60\nquit\n";

fn game(name: &str, flags: &[&str]) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let mock = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/mock_adapter.py");
    let mut argv = vec![
        format!("{:?}", "python3"),
        format!("{:?}", mock.to_str().unwrap()),
    ];
    argv.extend(flags.iter().map(|f| format!("{f:?}")));
    fs::write(
        dir.join("playtrace.toml"),
        format!(
            "adapter = [{}]\nhash_interval = 30\n\n[settings]\nspeed = 2\n",
            argv.join(", ")
        ),
    )
    .unwrap();
    dir
}

/// Play the story with `flags`, check it; returns (exit code, checks.json).
fn checked(name: &str, flags: &[&str]) -> (i32, serde_json::Value) {
    let g = game(name, flags);
    let mut child = Command::new(BIN)
        .args([
            "session",
            g.to_str().unwrap(),
            "--start",
            "story",
            "--mode",
            "assisted",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(STORY.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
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
    let code = Command::new(BIN)
        .args(["check", &run])
        .output()
        .unwrap()
        .status
        .code()
        .unwrap();
    (
        code,
        serde_json::from_str(&fs::read_to_string(Path::new(&run).join("checks.json")).unwrap())
            .unwrap(),
    )
}

fn status(report: &serde_json::Value, check: &str) -> String {
    report["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == check)
        .unwrap()["status"]
        .as_str()
        .unwrap()
        .to_string()
}

#[test]
fn clean_run_passes() {
    let (code, r) = checked("hud_clean", &[]);
    assert_eq!(
        (code, status(&r, "hud_words"), status(&r, "hud_panels")),
        (0, "pass".into(), "pass".into())
    );
}

#[test]
fn design_note_word_fails_only_hud_words() {
    let (code, r) = checked("hud_word", &["--hud-word"]);
    assert_eq!(code, 1);
    assert_eq!(
        (status(&r, "hud_words"), status(&r, "hud_panels")),
        ("fail".into(), "pass".into())
    );
    let reason = r["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "hud_words")
        .unwrap()["findings"][0]["reason"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(reason.contains("'optional'"), "{reason}");
}

#[test]
fn key_only_prompt_fails_hud_words() {
    let (code, r) = checked("hud_keys", &["--key-prompt"]);
    assert_eq!(
        (code, status(&r, "hud_words"), status(&r, "hud_panels")),
        (1, "fail".into(), "pass".into())
    );
    assert!(r.to_string().contains("prompt names only keys"));
}

#[test]
fn too_many_panels_fails_hud_panels() {
    let (code, r) = checked("hud_panels", &["--panels"]);
    assert_eq!(
        (code, status(&r, "hud_words"), status(&r, "hud_panels")),
        (1, "pass".into(), "fail".into())
    );
    assert!(r.to_string().contains("4 HUD panels at once (max 2)"));
}
