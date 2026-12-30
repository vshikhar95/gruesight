//! `entrances` (spawn features, `actor_enter.from`) and the standard `sfx` kind in `coverage`.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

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

/// Record the story with `flags`, run `check`, return (exit code, stdout).
fn checked(name: &str, flags: &[&str]) -> (i32, String) {
    let g = game(name, flags);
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
    let run = stdout
        .lines()
        .next()
        .unwrap()
        .strip_prefix("run ")
        .unwrap()
        .to_string();
    let c = pt(&["check", &run], "");
    (
        c.status.code().unwrap(),
        String::from_utf8(c.stdout).unwrap(),
    )
}

#[test]
fn entrances_spawn_and_from() {
    let (code, out) = checked("ent_pop", &["--pop-in"]);
    assert_eq!(code, 1, "{out}");
    assert!(
        out.contains("Guard claims to enter from the right edge but appears at (150,164)"),
        "{out}"
    );

    let (code, out) = checked("ent_spawn", &["--pop-in", "--spawn-feature"]);
    assert_eq!(code, 0, "a declared spawner explains the pop-in: {out}");
    let (code, out) = checked("ent_hatch", &["--pop-in", "--from-hatch"]);
    assert_eq!(code, 0, "the adapter vouches for the hatch: {out}");

    let (code, out) = checked("ent_left", &["--pop-in", "--from-left"]);
    assert_eq!(code, 1, "{out}");
    assert!(
        out.contains("Guard claims to enter from the left edge but appears at (150,164)"),
        "{out}"
    );
}

#[test]
fn untrusted_from_is_a_finding() {
    let g = game("ent_untrusted", &["--pop-in", "--from-hatch"]);
    fs::write(
        g.join("playtrace.toml"),
        fs::read_to_string(g.join("playtrace.toml")).unwrap()
            + "\n[checks]\nentrances_trust_from = false\n",
    )
    .unwrap();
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
    let stdout = String::from_utf8(out.stdout).unwrap();
    let run = stdout.lines().next().unwrap().strip_prefix("run ").unwrap();
    let c = pt(&["check", run], "");
    assert_eq!(c.status.code().unwrap(), 1);
    assert!(String::from_utf8_lossy(&c.stdout).contains("Guard appeared in place at (150,164)"));
}

#[test]
fn sfx_coverage_keys_on_the_standard_kind() {
    let (code, out) = checked("sfx_ok", &["--sfx"]);
    assert_eq!(code, 0, "{out}");
    let (code, out) = checked("sfx_silent", &["--sfx", "--silent-sfx"]);
    assert_eq!(code, 1, "{out}");
    assert!(
        out.contains("sound: sfx 'jump' is not audible when it fires"),
        "{out}"
    );
}
