//! The C SDK (sdk/c/playtrace.h): its unit tests, and the counter example driven by the real core.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_playtrace");

fn sdk(file: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("sdk/c")
        .join(file)
}

fn have_cc() -> bool {
    Command::new("cc")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// Each test must pass its own `out`: tests run in parallel and two linking one path collide.
/// Compiles `src` (relative to sdk/c) with the SDK on the include path; returns the binary.
fn build(src: &str, out: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("sdk_c");
    fs::create_dir_all(&dir).unwrap();
    let bin = dir.join(out);
    let o = Command::new("cc")
        .args(["-std=c99", "-Wall", "-Wextra", "-pedantic", "-Werror", "-I"])
        .arg(sdk(""))
        .arg(sdk(src))
        .arg("-o")
        .arg(&bin)
        .output()
        .unwrap();
    assert!(
        o.status.success(),
        "cc failed:\n{}",
        String::from_utf8_lossy(&o.stderr)
    );
    bin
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

fn game_dir(name: &str, counter: &Path) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("playtrace.toml"),
        format!(
            "adapter = [{:?}]\nhash_interval = 4\n",
            counter.to_str().unwrap()
        ),
    )
    .unwrap();
    dir
}

#[test]
fn c_unit_tests_pass() {
    if !have_cc() {
        eprintln!("skipping: cc is not on PATH");
        return;
    }
    let bin = build("test.c", "test");
    let out = Command::new(bin).output().unwrap();
    assert!(
        out.status.success(),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("0 failed"));
}

#[test]
fn counter_speaks_clean_protocol_on_raw_lines() {
    if !have_cc() {
        eprintln!("skipping: cc is not on PATH");
        return;
    }
    let bin = build("examples/counter.c", "counter_raw");
    let mut child = Command::new(bin)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let input = concat!(
        "{\"id\":1,\"op\":\"reset\",\"seed\":1,\"start\":\"zero\",\"settings\":{}}\n",
        "garbage\n",
        "{\"id\":2,\"op\":\"step\",\"buttons\":[\"nope\"],\"frames\":1}\n",
        "{\"id\":3,\"op\":\"step\",\"buttons\":[\"up\"],\"frames\":1.0}\n",
        "{\"id\":4,\"op\":\"nope\"}\n",
        "{\"id\":5,\"op\":\"layout\"}\n",
        "{\"id\":6,\"op\":\"step\",\"buttons\":[\"up\"],\"frames\":2}\n",
        "{\"id\":7,\"op\":\"quit\"}\n",
        "{\"id\":8,\"op\":\"hello\"}\n"
    );
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();
    let lines: Vec<serde_json::Value> = stdout
        .lines()
        .map(|l| serde_json::from_str(l).expect(l))
        .collect();
    // every stdout line is protocol JSON, even though the game printf'd: that went to stderr
    assert!(String::from_utf8_lossy(&out.stderr).contains("[game] tick 1: count is now 1"));
    assert_eq!(lines.len(), 8, "nothing after quit: {stdout}");
    assert_eq!(lines[1]["id"], serde_json::Value::Null);
    assert_eq!(lines[1]["error"]["code"], "bad_request");
    assert_eq!(lines[2]["error"]["message"], "unknown button");
    assert_eq!(
        lines[3]["error"]["code"], "bad_request",
        "a float where an integer is expected"
    );
    assert_eq!(lines[4]["error"]["code"], "unknown_op");
    assert_eq!(lines[5]["error"]["code"], "unsupported");
    assert_eq!(lines[7]["id"], 7);
    assert_eq!(lines[7]["ok"], serde_json::json!({}));
    let _ = lines[0]["ok"]["tick"].as_i64().unwrap();
}

#[test]
fn counter_example_runs_replays_and_lints() {
    if !have_cc() {
        eprintln!("skipping: cc is not on PATH");
        return;
    }
    let dir = game_dir("sdk_c_counter", &build("examples/counter.c", "counter"));
    // press up twice (a tick between presses), then confirm resets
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

    let (ok, stdout, stderr) = pt(&["lint", dir.to_str().unwrap()], "");
    assert!(
        ok && stdout.trim_end().ends_with("0 failed"),
        "{stdout}{stderr}"
    );
}
