//! Staging and storyboard projections against the mock adapter and mock renderer.

mod common;
use common::{game_with_toml, ok, pt_stdin as pt, test_script};
use std::fs;
use std::path::{Path, PathBuf};

const STORY: &str = "hold right 25\nhold jump right 1\nhold right 40\nwait 60\nquit\n";

/// A fresh game dir whose gruesight.toml runs the mock adapter with `flags` (and the mock renderer unless `renderer` is false).
fn game(name: &str, flags: &[&str], renderer: bool) -> PathBuf {
    let mut extra = String::from("[settings]\nspeed = 2\n");
    if renderer {
        extra += &format!(
            "\n[renderer]\nframes = [\"python3\", {:?}, \"--frames\"]\n",
            test_script("mock_renderer.py").to_str().unwrap()
        );
    }
    game_with_toml(name, flags, &extra)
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
