#![allow(dead_code)]

use serde_json::Value;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

pub const BIN: &str = env!("CARGO_BIN_EXE_playtrace");

pub fn test_script(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join(name)
}

pub fn fresh_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

pub fn set_mock_adapter(dir: &Path, flags: &[&str], extra_toml: &str) {
    let mut argv = vec![
        format!("{:?}", "python3"),
        format!("{:?}", test_script("mock_adapter.py").to_str().unwrap()),
    ];
    argv.extend(flags.iter().map(|f| format!("{f:?}")));
    let mut toml = format!("adapter = [{}]\nhash_interval = 30\n", argv.join(", "));
    if !extra_toml.is_empty() {
        toml.push('\n');
        toml.push_str(extra_toml);
    }
    fs::write(dir.join("playtrace.toml"), toml).unwrap();
}

pub fn game(name: &str, flags: &[&str]) -> PathBuf {
    let dir = fresh_dir(name);
    set_mock_adapter(&dir, flags, "[settings]\nspeed = 2\n");
    dir
}

pub fn game_with_toml(name: &str, flags: &[&str], extra_toml: &str) -> PathBuf {
    let dir = fresh_dir(name);
    set_mock_adapter(&dir, flags, extra_toml);
    dir
}

pub fn pt_env(args: &[&str], env: &[(&str, &str)], stdin: &str) -> Output {
    let mut cmd = Command::new(BIN);
    cmd.args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in env {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn().unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

pub fn pt_stdin(args: &[&str], stdin: &str) -> Output {
    pt_env(args, &[], stdin)
}

pub fn pt(args: &[&str]) -> Output {
    pt_env(args, &[], "")
}

pub fn ok(args: &[&str]) -> String {
    let out = pt(args);
    assert!(
        out.status.success(),
        "{args:?} failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

pub fn err(args: &[&str]) -> String {
    let out = pt(args);
    assert!(
        !out.status.success(),
        "{args:?} unexpectedly succeeded:\n{}",
        String::from_utf8_lossy(&out.stdout)
    );
    String::from_utf8(out.stderr).unwrap()
}

pub fn run_of(stdout: &str) -> String {
    stdout
        .lines()
        .find_map(|l| l.strip_prefix("run "))
        .expect("stdout should contain a `run <dir>` line")
        .to_string()
}

pub fn new_run(g: &Path, extra: &[&str]) -> String {
    let mut args = vec!["new", g.to_str().unwrap()];
    args.extend_from_slice(extra);
    run_of(&ok(&args))
}

pub fn jsonl(path: &Path) -> Vec<Value> {
    fs::read_to_string(path)
        .unwrap()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}
