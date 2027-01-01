//! The Godot 4 SDK (sdk/godot): its self-tests, and the counter example driven by the real core.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_gruesight");

fn godot() -> bool {
    Command::new("godot")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn require_godot() -> bool {
    if godot() {
        return true;
    }
    if cfg!(target_os = "linux") && std::env::var_os("CI").is_some() {
        panic!("godot must be installed on Linux CI so sdk/godot tests gate regressions");
    }
    eprintln!("skipping: godot is not on PATH");
    false
}

fn sdk(file: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("sdk/godot")
        .join(file)
}

fn pt(args: &[&str], stdin: &str) -> (bool, String, String) {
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
    let out = child.wait_with_output().unwrap();
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into(),
        String::from_utf8_lossy(&out.stderr).into(),
    )
}

#[test]
fn godot_self_tests_pass() {
    if !require_godot() {
        return;
    }
    let tmp = Path::new(env!("CARGO_TARGET_TMPDIR")).join("sdk_godot_home");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();
    let out = Command::new("godot")
        .env("HOME", &tmp)
        .env("XDG_DATA_HOME", tmp.join("data"))
        .env("XDG_CONFIG_HOME", tmp.join("cfg"))
        .args([
            "--headless",
            "--no-header",
            "--path",
            sdk("examples/counter").to_str().unwrap(),
            "--script",
            sdk("test.gd").to_str().unwrap(),
        ])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(
        stdout.contains("checks passed, 0 failed"),
        "{stdout}{stderr}"
    );
}

#[test]
fn godot_counter_example_runs_replays_and_lints() {
    if !require_godot() {
        return;
    }
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("sdk_godot_counter");
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let toml = format!(
        "adapter = [\"sh\", {:?}, \"--path\", {:?}, \"--script\", {:?}]\nhash_interval = 4\n",
        sdk("run.sh").to_str().unwrap(),
        sdk("examples/counter").to_str().unwrap(),
        sdk("examples/counter/adapter.gd").to_str().unwrap(),
    );
    fs::write(dir.join("gruesight.toml"), toml).unwrap();

    // Press up twice (a tick between presses), step with it held, confirm resets.
    let script =
        "hold up 3\nwait 1\nhold up 2\nhold up 5\nlook\nhash\nhold confirm 2\nlook\nquit\n";
    let (ok, stdout, stderr) = pt(&["session", dir.to_str().unwrap(), "--seed", "1"], script);
    assert!(ok, "{stdout}{stderr}");
    assert!(stdout.contains("event 1 count {\"value\":1}"), "{stdout}");
    assert!(
        stdout.contains("event 5 count {\"value\":2}"),
        "second press after a release: {stdout}"
    );
    assert!(stdout.contains("The counter shows 2."), "{stdout}");
    assert!(stdout.contains("The counter shows 0."), "{stdout}");

    let run = stdout
        .lines()
        .next()
        .unwrap()
        .strip_prefix("run ")
        .unwrap()
        .to_string();
    let (ok, stdout, stderr) = pt(&["replay", &run], "");
    assert!(ok && stdout.starts_with("ok:"), "{stdout}{stderr}");

    for flag in [None, Some("--stress"), Some("--probes")] {
        let mut args = vec!["lint", dir.to_str().unwrap()];
        if let Some(f) = flag {
            args.push(f);
        }
        let (ok, stdout, stderr) = pt(&args, "");
        assert!(
            ok && stdout.contains("0 failed"),
            "lint {flag:?} failed:\n{stdout}{stderr}"
        );
    }
}
