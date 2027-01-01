//! `gruesight lint`: adapter bring-up checks against the mock adapter.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_gruesight");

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
        dir.join("gruesight.toml"),
        format!("adapter = [{}]\n", argv.join(", ")),
    )
    .unwrap();
    dir
}

/// (exit code, stdout) of `gruesight lint` on a mock with `flags`.
fn lint(name: &str, flags: &[&str]) -> (i32, String) {
    let g = game(name, flags);
    let out = Command::new(BIN)
        .args(["lint", g.to_str().unwrap()])
        .output()
        .unwrap();
    (
        out.status.code().unwrap(),
        String::from_utf8(out.stdout).unwrap(),
    )
}

#[test]
fn clean_adapter_passes() {
    let (code, out) = lint("lint_clean", &[]);
    assert_eq!(code, 0, "{out}");
    assert!(!out.contains('✗'), "{out}");
    for check in [
        "hello: every field valid",
        "state_dump: valid",
        "observation is pure",
        "deterministic and split-invariant",
        "quit: clean exit",
    ] {
        assert!(
            out.contains(&format!("✓ {check}")),
            "missing {check}: {out}"
        );
    }
    assert!(out.trim_end().ends_with("0 failed"), "{out}");
}

#[test]
fn undeclared_kind_names_the_kind() {
    let (code, out) = lint("lint_bad_kind", &["--bad-kind-at", "5"]);
    assert_eq!(code, 1, "{out}");
    assert!(
        out.contains("✗ step: events in range, declared kinds, standard data"),
        "{out}"
    );
    assert!(
        out.contains("undeclared event kind \"bogus\" at tick 5"),
        "{out}"
    );
    assert!(out.contains("hint:"), "{out}");
}

#[test]
fn bad_standard_data_is_reported() {
    let (code, out) = lint("lint_bad_std", &["--bad-std-at", "5"]);
    assert_eq!(code, 1, "{out}");
    assert!(
        out.contains("(standard \"scene\") at tick 5 with invalid data"),
        "{out}"
    );
}

#[test]
fn nondeterminism_between_processes() {
    let (code, out) = lint("lint_nondet", &["--nondet-at", "5"]);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("✗ deterministic and split-invariant"), "{out}");
    assert!(
        out.contains("hashes differ between processes at tick 10"),
        "{out}"
    );
    assert!(out.contains("\"pid\""), "state_dump shows the field: {out}");
}

#[test]
fn string_tick_names_the_field() {
    let (code, out) = lint("lint_string_tick", &["--string-tick-at", "5"]);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("✗ step: tick = previous + frames"), "{out}");
    assert!(
        out.contains("tick: invalid type: string \"10\", expected u64"),
        "{out}"
    );
}

#[test]
fn every_hello_problem_is_listed() {
    // a throwaway adapter whose hello has three independent faults
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("lint_hello");
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let script = dir.join("bad.py");
    fs::write(
        &script,
        r#"import json, sys
hello = {"protocol": "gruesight/1", "game": "g", "game_version": "1", "tick_rate": 60.0, "screen": {"w": "320", "h": 180},
         "buttons": ["a"], "event_kinds": [{"kind": "k", "description": 5}], "capabilities": ["blind"], "starts": ["s"]}
for line in sys.stdin:
    req = json.loads(line)
    if req["op"] == "hello":
        print(json.dumps({"id": req["id"], "ok": hello}), flush=True)
    else:
        sys.exit(0)
"#,
    )
    .unwrap();
    fs::write(
        dir.join("gruesight.toml"),
        format!("adapter = [\"python3\", {:?}]\n", script.to_str().unwrap()),
    )
    .unwrap();
    let out = Command::new(BIN)
        .args(["lint", dir.to_str().unwrap()])
        .output()
        .unwrap();
    let out = String::from_utf8(out.stdout).unwrap();
    assert_eq!(out.matches("✗").count(), 1, "{out}");
    for field in ["tick_rate:", "screen.w:", "event_kinds:"] {
        assert!(out.contains(field), "missing problem for {field}: {out}");
    }
}

/// (exit code, stdout) of `gruesight lint --stress` on a mock with `flags`.
fn stress(name: &str, flags: &[&str], extra: &[&str]) -> (i32, String) {
    let g = game(name, flags);
    let out = Command::new(BIN)
        .args(["lint", g.to_str().unwrap(), "--stress"])
        .args(extra)
        .output()
        .unwrap();
    (
        out.status.code().unwrap(),
        String::from_utf8(out.stdout).unwrap(),
    )
}

#[test]
fn stress_clean_adapter_passes() {
    let (code, out) = stress("stress_clean", &[], &["--ticks", "500", "--seed", "7"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("✓ stress: 500 ticks"), "{out}");
}

#[test]
fn stress_catches_impure_perceive() {
    let flags = ["--perceive-cam"];
    // plain lint cannot see it
    let (code, out) = lint("lint_cam", &flags);
    assert_eq!(code, 0, "{out}");
    let (code, out) = stress("stress_cam", &flags, &["--ticks", "500"]);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("first divergence at tick"), "{out}");
    assert!(
        out.contains("only P3 differs") && out.contains("observation is impure"),
        "{out}"
    );
    assert!(out.contains("last inputs"), "{out}");
    assert!(
        out.contains("differing top-level state_dump keys: [\"collected\", \"x\"]"),
        "{out}"
    );
}

#[test]
fn stress_catches_process_dependent_ids() {
    let flags = ["--pid-ids"];
    let (code, out) = lint("lint_pid", &flags);
    assert_eq!(code, 0, "{out}");
    let (code, out) = stress("stress_pid", &flags, &["--ticks", "3000"]);
    assert_eq!(code, 1, "{out}");
    assert!(
        out.contains("all three processes differ: nondeterminism across processes"),
        "{out}"
    );
    assert!(
        out.contains("differing top-level state_dump keys: [\"ents\"]"),
        "{out}"
    );
}

#[test]
fn stress_catches_plain_nondeterminism() {
    let (code, out) = stress("stress_nondet", &["--nondet-at", "5"], &["--ticks", "100"]);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("all three processes differ"), "{out}");
}

#[test]
fn stress_flags_require_stress() {
    let g = game("stress_requires", &[]);
    let out = Command::new(BIN)
        .args(["lint", g.to_str().unwrap(), "--ticks", "5"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn stress_zero_ticks_is_an_error() {
    let (code, out) = stress("stress_zero", &[], &["--ticks", "0"]);
    assert_eq!(code, 1, "{out}");
    assert!(!out.contains('✓'), "{out}");
}

/// (exit code, stdout) of `gruesight lint --probes` on a mock with `flags`.
fn probes(name: &str, flags: &[&str]) -> (i32, String) {
    let g = game(name, flags);
    let out = Command::new(BIN)
        .args(["lint", g.to_str().unwrap(), "--probes"])
        .output()
        .unwrap();
    (
        out.status.code().unwrap(),
        String::from_utf8(out.stdout).unwrap(),
    )
}

const PROBES: [&str; 5] = [
    "probe zero-length step: refused or a no-op",
    "probe largest step: the longest play command in one request",
    "probe all buttons: held together then released, split-invariant",
    "probe second reset: refused or a fresh start",
    "probe quit mid-step: exit 0 with buttons held and after a refused step",
];

#[test]
fn probes_clean_adapter_passes() {
    let (code, out) = probes("probes_clean", &[]);
    assert_eq!(code, 0, "{out}");
    for check in PROBES {
        assert!(
            out.contains(&format!("✓ {check}")),
            "missing {check}: {out}"
        );
    }
    assert!(out.trim_end().ends_with("5 checks, 0 failed"), "{out}");
}

#[test]
fn probes_catch_a_do_while_step() {
    let (code, out) = probes("probes_zero", &["--zero-frames-steps"]);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains(&format!("✗ {}", PROBES[0])), "{out}");
    for check in &PROBES[1..] {
        assert!(
            out.contains(&format!("✓ {check}")),
            "{check} should pass: {out}"
        );
    }
    assert!(out.trim_end().ends_with("5 checks, 1 failed"), "{out}");
}

#[test]
fn probes_bound_an_adapter_that_closes_stdout_and_stays() {
    let (code, out) = probes("probes_closed", &["--close-stdout-on-zero"]);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains(&format!("✗ {}", PROBES[0])), "{out}");
    assert!(out.contains("did not exit within 2 s"), "{out}");
}

#[test]
fn probes_conflict_with_stress() {
    let g = game("probes_conflict", &[]);
    let out = Command::new(BIN)
        .args(["lint", g.to_str().unwrap(), "--probes", "--stress"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("cannot be used with"),
        "{out:?}"
    );
}

#[test]
fn move_checks_replay_through_the_cli() {
    let dir = game("lint-moves", &[]);
    let bin = env!("CARGO_BIN_EXE_gruesight");
    let cli = |args: &[&str]| {
        let o = Command::new(bin)
            .args(args)
            .env_remove("GRUESIGHT_WORKSPACE")
            .output()
            .unwrap();
        assert!(
            o.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        String::from_utf8_lossy(&o.stdout).into_owned()
    };
    // The expected values come from an ordinary run.
    let made = cli(&["new", dir.to_str().unwrap()]);
    let run = made.lines().find_map(|l| l.strip_prefix("run ")).unwrap();
    cli(&["act", run, "wait 7"]);
    let said = cli(&["act", run, "hash"]);
    let (tick, hash) = said
        .lines()
        .find_map(|l| l.strip_prefix("hash ")?.split_once(' '))
        .unwrap();
    let runs_before = fs::read_dir(dir.join("runs")).unwrap().count();

    let check = |hash: &str| {
        format!(
            "{{\"checks\": [{{\"name\": \"idle\", \"steps\": [\"wait 7\"], \"tick\": {tick}, \"hash\": \"{hash}\"}}]}}"
        )
    };
    let lint = || {
        let o = Command::new(bin).arg("lint").arg(&dir).output().unwrap();
        (
            o.status.code().unwrap(),
            String::from_utf8_lossy(&o.stdout).into_owned(),
        )
    };
    fs::write(dir.join("move-checks.json"), check(hash)).unwrap();
    let (code, out) = lint();
    assert!(
        code == 0 && out.contains("move checks: 1 of 1 match"),
        "{out}"
    );
    fs::write(dir.join("move-checks.json"), check("0000000000000000")).unwrap();
    let (code, out) = lint();
    assert!(
        code == 1 && out.contains("move checks: 0 of 1 match") && out.contains("expected tick"),
        "{out}"
    );
    fs::write(dir.join("move-checks.json"), "{\"checks\": []}").unwrap();
    let (code, out) = lint();
    assert!(code == 1 && out.contains("holds no checks"), "{out}");
    // lint's own runs never land in the game's runs folder
    assert_eq!(fs::read_dir(dir.join("runs")).unwrap().count(), runs_before);
}
