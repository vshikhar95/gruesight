//! hud_words and hud_panels against the mock adapter's HUD faults.

mod common;
use common::{BIN, game, pt_stdin, run_of};
use std::fs;
use std::path::Path;
use std::process::Command;

const STORY: &str = "hold right 25\nhold jump right 1\nhold right 40\nwait 60\nquit\n";

/// Play the story with `flags`, check it; returns (exit code, checks.json).
fn checked(name: &str, flags: &[&str]) -> (i32, serde_json::Value) {
    let g = game(name, flags);
    let out = pt_stdin(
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
    let stdout = String::from_utf8(out.stdout).unwrap();
    let run = run_of(&stdout);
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
