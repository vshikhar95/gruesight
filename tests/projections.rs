//! Staging and storyboard projections against the mock adapter and mock renderer.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_playtrace");
const STORY: &str = "hold right 25\nhold jump right 1\nhold right 40\nwait 60\nquit\n";

/// A fresh game dir whose playtrace.toml runs the mock adapter with `flags` (and the mock renderer unless `renderer` is false).
fn game(name: &str, flags: &[&str], renderer: bool) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let mut argv = vec![
        format!("{:?}", "python3"),
        format!("{:?}", tests.join("mock_adapter.py").to_str().unwrap()),
    ];
    argv.extend(flags.iter().map(|f| format!("{f:?}")));
    let mut toml = format!(
        "adapter = [{}]\nhash_interval = 30\n\n[settings]\nspeed = 2\n",
        argv.join(", ")
    );
    if renderer {
        toml += &format!(
            "\n[renderer]\nframes = [\"python3\", {:?}, \"--frames\"]\n",
            tests.join("mock_renderer.py").to_str().unwrap()
        );
    }
    fs::write(dir.join("playtrace.toml"), toml).unwrap();
    dir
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

fn ok(args: &[&str]) -> String {
    let out = pt(args, "");
    assert!(
        out.status.success(),
        "{args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn story(name: &str, flags: &[&str], renderer: bool) -> String {
    let g = game(name, flags, renderer);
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
    let stdout = String::from_utf8(out.stdout).unwrap();
    stdout
        .lines()
        .next()
        .unwrap()
        .strip_prefix("run ")
        .unwrap()
        .to_string()
}

#[test]
fn staging_lists_cast_heights_and_entrances() {
    let run = story("staging", &[], true);
    let st = ok(&["project", &run, "staging"]);
    for want in ["MARKET STREET — MORNING", "THE GATE"] {
        assert!(st.contains(want), "missing {want:?} in:\n{st}");
    }
    let guard = st
        .lines()
        .find(|l| l.starts_with("| Guard |"))
        .unwrap_or_else(|| panic!("no Guard row:\n{st}"));
    assert!(
        guard.contains("`0:00.") && guard.trim_end().ends_with("| 16 |"),
        "{guard}"
    );
    assert!(st.contains("**GUARD** enters from the right edge."), "{st}");
    assert!(st.contains("**GUARD** exits in place at ("), "{st}");
    assert!(
        !st.contains("overlap:"),
        "clean story has no overlaps:\n{st}"
    );

    let pop = ok(&[
        "project",
        &story("staging_pop", &["--pop-in"], true),
        "staging",
    ]);
    assert!(pop.contains("**GUARD** enters in place at ("), "{pop}");

    let ov = ok(&[
        "project",
        &story("staging_overlap", &["--overlap"], true),
        "staging",
    ]);
    assert!(
        ov.contains("overlap:") && ov.contains("'Press X' sits on the face of Hero"),
        "{ov}"
    );
    assert!(ov.contains("'Guard' overlaps 'Hi'"), "{ov}");
}

#[test]
fn storyboard_writes_markdown_with_existing_frames() {
    let run = story("storyboard", &[], true);
    let short = ok(&["project", &run, "storyboard"]);
    let path = PathBuf::from(short.trim());
    assert!(
        path.ends_with("storyboard/storyboard.md") && path.is_file(),
        "{short}"
    );
    let md = fs::read_to_string(&path).unwrap();
    // The run opens on a scene, so there is no opening panel: one panel per scene.
    assert_eq!(md.matches("![").count(), 2, "{md}");
    assert!(md.contains("### 1. MARKET STREET — MORNING"), "{md}");
    assert!(!md.contains("GUARD:"));

    let full = fs::read_to_string(ok(&["project", &run, "storyboard", "--detail", "full"]).trim())
        .unwrap();
    assert!(full.matches("![").count() > 2, "{full}");
    for want in [
        "GUARD: Halt! Who goes there?",
        "CHOICE: bribe / **talk**",
        "The player fails at **wall**",
        "The player clears **wall**",
        "GUARD enters from the right edge.",
    ] {
        assert!(full.contains(want), "missing {want:?} in:\n{full}");
    }
    assert!(full.contains("Present: Hero"), "{full}");
    let frames = Path::new(&run).join("private/frames");
    let mut n = 0;
    for part in full.split("](../private/frames/").skip(1) {
        let file = part.split(')').next().unwrap();
        assert!(frames.join(file).is_file(), "missing frame {file}");
        n += 1;
    }
    assert_eq!(n, full.matches("![").count());
}

#[test]
fn storyboard_without_renderer_is_a_clear_error() {
    let run = story("storyboard_norender", &[], false);
    let out = pt(&["project", &run, "storyboard"], "");
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("frames renderer") && err.contains("[renderer]"),
        "{err}"
    );
}
