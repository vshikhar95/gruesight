//! The Lua SDK (sdk/lua): its self-tests, and the counter example driven by the real core.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_gruesight");

fn luajit() -> bool {
    Command::new("luajit")
        .arg("-v")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn sdk(file: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("sdk/lua")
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
fn lua_self_tests_pass() {
    if !luajit() {
        eprintln!("skipping: luajit is not on PATH");
        return;
    }
    let out = Command::new("luajit")
        .arg(sdk("test.lua"))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("checks passed"));
}

#[test]
fn lua_instrument_self_tests_pass() {
    if !luajit() {
        return;
    }
    let out = Command::new("luajit")
        .arg(sdk("test_instrument.lua"))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("checks passed"));
}

#[test]
fn provenance_self_tests_pass() {
    if !luajit() {
        eprintln!("skipping: luajit is not on PATH");
        return;
    }
    let out = Command::new("luajit")
        .arg(sdk("test_provenance.lua"))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn love2_self_tests_pass() {
    if !luajit() {
        eprintln!("skipping: luajit is not on PATH");
        return;
    }
    let out = Command::new("luajit")
        .arg(sdk("test_love2.lua"))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("checks passed"));
}

#[test]
fn love_minimal_example_runs_replays_and_lints() {
    if !luajit() {
        eprintln!("skipping: luajit is not on PATH");
        return;
    }
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("sdk_love_minimal");
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let toml = format!(
        "adapter = [\"luajit\", {:?}]\nhash_interval = 4\n",
        sdk("examples/love_minimal/adapter.lua").to_str().unwrap()
    );
    fs::write(dir.join("gruesight.toml"), toml).unwrap();

    let script = "hold right 3\nwait 1\nhold jump 2\nwait 1\nhold jump 2\nlook\nhash\nquit\n";
    let (ok, stdout, stderr) = pt(&["session", dir.to_str().unwrap(), "--seed", "1"], script);
    assert!(ok, "{stdout}{stderr}");
    assert!(
        stdout.contains("score:\n2"),
        "glyph text is read back from the drawn quads: {stdout}"
    );

    let run = stdout
        .lines()
        .next()
        .unwrap()
        .strip_prefix("run ")
        .unwrap()
        .to_string();
    let (ok, stdout, stderr) = pt(&["replay", &run], "");
    assert!(ok && stdout.starts_with("ok:"), "{stdout}{stderr}");

    let (ok, stdout, stderr) = pt(&["lint", dir.to_str().unwrap()], "");
    assert!(ok && stdout.contains("0 failed"), "{stdout}{stderr}");
}

#[test]
fn counter_example_runs_and_replays() {
    if !luajit() {
        eprintln!("skipping: luajit is not on PATH");
        return;
    }
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("sdk_counter");
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let toml = format!(
        "adapter = [\"luajit\", {:?}]\nhash_interval = 4\n",
        sdk("examples/counter.lua").to_str().unwrap()
    );
    fs::write(dir.join("gruesight.toml"), toml).unwrap();

    // press up twice (a tick between presses), step with it held, confirm resets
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
}
