//! The agent-facing outcome of `act`/`note` under `PLAYTRACE_ROLE`: error codes, three-line errors, the
//! envelope file, no paths, role help, the frame cap and the daemon path. No model calls.

use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_playtrace");
const MARK: &str = "ZZMARKERZZ";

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

/// `role`: run as an agent would (`PLAYTRACE_ROLE` set).
fn pt(args: &[&str], role: bool) -> Output {
    let mut c = Command::new(BIN);
    c.args(args)
        .stdin(Stdio::null())
        .env_remove("PLAYTRACE_ROLE")
        .env_remove("PLAYTRACE_TRANSPORT");
    if role {
        c.env("PLAYTRACE_ROLE", "player")
            .env("PLAYTRACE_TRANSPORT", "bash");
    }
    c.output().unwrap()
}

fn new_run(g: &Path, extra: &[&str]) -> String {
    let mut a = vec!["new", g.to_str().unwrap()];
    a.extend(extra);
    let out = pt(&a, false);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .next()
        .unwrap()
        .strip_prefix("run ")
        .unwrap()
        .to_string()
}

struct Act {
    code: i32,
    stdout: String,
    /// stderr from its `error[` line on (run notes before it are not the agent's).
    err: String,
    env: Value,
}

fn act(run: &str, cmd: &[&str], role: bool, extra: &[&str]) -> Act {
    let env_file = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "env-{}-{}.json",
        std::process::id(),
        run.replace('/', "_")
    ));
    let _ = fs::remove_file(&env_file);
    let mut a = vec!["act", run, "--envelope", env_file.to_str().unwrap()];
    a.extend(extra);
    a.push("--");
    a.extend(cmd);
    let o = pt(&a, role);
    let stderr = String::from_utf8_lossy(&o.stderr).into_owned();
    let err = stderr
        .find("error")
        .map_or(String::new(), |i| stderr[i..].trim_end().to_string());
    let env =
        serde_json::from_str(&fs::read_to_string(&env_file).unwrap_or_else(|_| "null".into()))
            .unwrap();
    Act {
        code: o.status.code().unwrap(),
        stdout: String::from_utf8(o.stdout).unwrap(),
        err,
        env,
    }
}

/// An error under a role is exactly three lines, `error[code]: ...` / ... / `fix: ...`, and the envelope names the code.
fn assert_code(a: &Act, code: &str, exit: i32, second: &str) {
    assert_eq!(a.code, exit, "{}", a.err);
    let lines: Vec<&str> = a.err.lines().collect();
    assert_eq!(lines.len(), 3, "{}", a.err);
    assert!(
        lines[0].starts_with(&format!("error[{code}]: ")),
        "{}",
        a.err
    );
    assert!(lines[1].starts_with(second), "{}", a.err);
    assert!(
        lines[2].starts_with("fix: ") && lines[2].len() > 8,
        "{}",
        a.err
    );
    assert_eq!(a.env["error"]["code"], code, "{}", a.env);
    assert_eq!(a.env["ok"], false);
}

#[test]
fn every_act_error_code_has_three_lines_and_an_envelope() {
    let g = game("ux_codes", &[]);
    let run = new_run(&g, &[]);
    let a = act(&run, &["hold", "right", "2"], true, &[]);
    assert_eq!(
        (
            a.code,
            a.env["ok"].as_bool(),
            a.env["ran"].as_u64(),
            a.env["of"].as_u64(),
            a.env["tick_before"].as_u64(),
            a.env["tick_after"].as_u64()
        ),
        (0, Some(true), Some(1), Some(1), Some(0), Some(2))
    );
    assert!(a.env["error"].is_null());
    for (cmd, code) in [
        ("jmup", "unknown_command"),
        ("hold jmup 2", "unknown_button"),
        ("wait-until nokind", "unknown_kind"),
        ("wait 0", "usage"),
        ("wait 1; hold jmup 1", "batch"),
        ("look; quit; look", "batch"),
    ] {
        let words: Vec<&str> = cmd.split(' ').collect();
        assert_code(
            &act(&run, &words, true, &[]),
            code,
            2,
            "nothing ran; tick 2",
        );
    }
    // the empty command is a usage error under a role (exit 2), exit 1 otherwise
    assert_code(
        &act(&run, &[""], true, &[]),
        "usage",
        2,
        "nothing ran; tick 2",
    );
    assert_eq!(act(&run, &[""], false, &[]).code, 1);
    // no daemon, so a connector that requires one gets daemon_unavailable and nothing replays
    assert_code(
        &act(&run, &["look"], true, &["--require-daemon"]),
        "daemon_unavailable",
        1,
        "nothing ran; tick 2",
    );
    // closed run
    assert!(
        act(&run, &["quit"], true, &[]).env["closed"]
            .as_bool()
            .unwrap()
    );
    assert_code(
        &act(&run, &["look"], true, &[]),
        "run_closed",
        1,
        "nothing ran; tick 2",
    );
    // legacy text without a role
    let a = act(&run, &["look"], false, &[]);
    assert!(
        a.err.starts_with("error: run ")
            && a.err.contains("is closed (run_end recorded); replay it"),
        "{}",
        a.err
    );
}

#[test]
fn adapter_failure_in_a_batch_shows_nothing_uncommitted_and_a_fixed_message() {
    let g = game("ux_crash", &["--crash-at", "5"]);
    let run = new_run(&g, &[]);
    let a = act(&run, &["wait 1; wait 10"], true, &[]);
    // W3/I3: nothing of the failed call is committed, so nothing of it is shown, and the run closes at its committed tick
    assert_code(&a, "adapter_failed", 1, "ran 0 of 2; run closed at tick 0");
    assert!(
        a.err
            .starts_with("error[adapter_failed]: command 2 of 2 failed\n"),
        "{}",
        a.err
    );
    assert_eq!(
        a.stdout, "",
        "the first command's output was never committed: {}",
        a.stdout
    );
    assert!(
        !a.err.contains("adapter exited"),
        "the chain stays out of the model's text"
    );
    let file = fs::read_to_string(Path::new(&run).join("cycle/adapter-error.txt")).unwrap();
    assert!(file.contains("adapter exited unexpectedly"), "{file}");
    assert_eq!(
        (
            a.env["ran"].as_u64(),
            a.env["of"].as_u64(),
            a.env["closed"].as_bool()
        ),
        (Some(0), Some(2), Some(true)),
        "a call that did not commit ran nothing"
    );
}

fn note_env(run: &str, cmd: &str, args: &[&str]) -> (Output, Value) {
    let f = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("note-env-{}.json", run.replace('/', "_")));
    let _ = fs::remove_file(&f);
    let nb = Path::new(run)
        .parent()
        .unwrap()
        .join("notebook.jsonl")
        .to_str()
        .unwrap()
        .to_string();
    let mut a = vec![
        cmd,
        "--run",
        run,
        "--notebook",
        nb.as_str(),
        "--envelope",
        f.to_str().unwrap(),
    ];
    a.extend(args);
    let o = pt(&a, true);
    (
        o,
        serde_json::from_str(&fs::read_to_string(&f).unwrap()).unwrap(),
    )
}

#[test]
fn note_error_codes() {
    let g = game("ux_notes", &[]);
    let run = new_run(&g, &[]);
    for (cmd, args, code) in [
        ("save-note", vec![""], "note_empty"),
        ("replace-note", vec!["deadbeef", "x"], "no_such_note"),
    ] {
        let (o, env) = note_env(&run, cmd, &args);
        let err = String::from_utf8_lossy(&o.stderr);
        let lines: Vec<&str> = err
            .trim_end()
            .lines()
            .filter(|l| !l.starts_with("note:"))
            .collect();
        assert_eq!(lines.len(), 3, "{err}");
        assert!(
            lines[0].starts_with(&format!("error[{code}]: "))
                && lines[1] == "nothing written"
                && lines[2].starts_with("fix: "),
            "{err}"
        );
        assert_eq!(
            (env["error"]["code"].as_str(), env["tool"].as_str()),
            (Some(code), Some(cmd.replace('-', "_").as_str()))
        );
    }
    let long = "x".repeat(3000);
    let (o, env) = note_env(&run, "save-note", &[&long]);
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("error[note_too_long]"),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert_eq!(env["error"]["code"], "note_too_long");
    let (o, env) = note_env(&run, "save-note", &["pit at 12"]);
    assert!(o.status.success() && env["error"].is_null() && env["ok"] == true);
}

#[test]
fn no_path_reaches_the_agent() {
    let g = game(&format!("g-{MARK}"), &["--crash-at", "30"]);
    let nb = g.join(format!("nb-{MARK}.jsonl"));
    let nbs = nb.to_str().unwrap();
    let run = new_run(&g, &[]);
    assert!(run.contains(MARK));
    let gs = g.to_str().unwrap();
    let mut outs: Vec<Output> = vec![];
    let mut push = |args: &[&str]| outs.push(pt(args, true));
    push(&[
        "act",
        &run,
        "--game",
        gs,
        "--notes",
        "--notebook",
        nbs,
        "--",
        "hold",
        "right",
        "3",
    ]);
    push(&[
        "act",
        &run,
        "--game",
        gs,
        "--notes",
        "--notebook",
        nbs,
        "--",
        "help",
    ]);
    push(&[
        "act",
        &run,
        "--game",
        gs,
        "--notes",
        "--notebook",
        nbs,
        "--",
        "jmup",
    ]);
    push(&[
        "save-note",
        "--run",
        &run,
        "--game",
        gs,
        "--notebook",
        nbs,
        "pit at 12",
    ]);
    push(&[
        "replace-note",
        "--run",
        &run,
        "--game",
        gs,
        "--notebook",
        nbs,
        "deadbeef",
        "x",
    ]);
    push(&["list-notes", "--game", gs, "--notebook", nbs, "--run", &run]);
    fs::write(&nb, "{not json}\n").unwrap();
    push(&["list-notes", "--game", gs, "--notebook", nbs, "--run", &run]);
    push(&["act", &run, "--game", gs, "--", "hold", "right", "100"]); // adapter crash
    push(&["act", &run, "--game", gs, "--", "look"]); // closed run
    for (i, o) in outs.iter().enumerate() {
        let (so, se) = (
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr),
        );
        // the run's own `note:` lines are for the operator and are not shown to the agent by the connector
        let se: String = se
            .lines()
            .filter(|l| !l.starts_with("note:"))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !so.contains(MARK) && !se.contains(MARK),
            "output {i} holds a path:\n{so}\n{se}"
        );
    }
    let help = String::from_utf8_lossy(&outs[1].stdout);
    assert!(
        help.contains("`playtrace list-notes`") && !help.contains("<run-dir>"),
        "{help}"
    );
    let notes = String::from_utf8_lossy(&outs[5].stdout);
    assert!(notes.starts_with("1 of 1 notes\n"), "{notes}");
    assert!(
        String::from_utf8_lossy(&outs[4].stderr).contains("no such note in the notebook\n"),
        "{}",
        String::from_utf8_lossy(&outs[4].stderr)
    );
}

#[test]
fn help_is_role_aware_and_filters_told_hints_on_blind_runs() {
    let g = game("ux_help", &["--told"]);
    let nb = g.join("nb.jsonl");
    let nbs = nb.to_str().unwrap();
    let blind = new_run(&g, &[]);
    let help = |run: &str, role: bool, extra: &[&str]| {
        let mut a = vec!["act", run];
        a.extend(extra);
        a.extend(["--", "help"]);
        String::from_utf8(pt(&a, role).stdout).unwrap()
    };
    // G20: today's help already hides told hints on a blind run, with or without a role
    for role in [false, true] {
        let h = help(&blind, role, &[]);
        assert!(!h.contains("told:") && !h.contains("jumps 15"), "{h}");
    }
    let assisted = new_run(&g, &["--mode", "assisted"]);
    assert!(help(&assisted, true, &[]).contains("hint: told: the hero jumps 15 units high"));
    // notes help
    let plain = help(&blind, false, &["--notes", "--notebook", nbs]);
    assert!(
        plain.contains("`playtrace list-notes --run <run-dir>`"),
        "{plain}"
    );
    let bash = help(&new_run(&g, &["--preset", "learn-free"]), true, &[]);
    assert!(
        bash.contains(
            "To keep a fact for later runs: `playtrace save-note \"<what you learned>\"`"
        ) && !bash.contains("<run-dir>"),
        "{bash}"
    );
    let mut c = Command::new(BIN);
    c.args(["act", &blind, "--notes", "--notebook", nbs, "--", "help"])
        .env("PLAYTRACE_ROLE", "player")
        .env("PLAYTRACE_TRANSPORT", "mcp");
    let mcp = String::from_utf8(c.output().unwrap().stdout).unwrap();
    assert!(
        mcp.contains("use the `save_note` tool")
            && mcp.contains("`list_notes` lists them")
            && !mcp.contains("playtrace save-note"),
        "{mcp}"
    );
    c.env("PLAYTRACE_MEMORY_WRITE", "off");
    let ro = String::from_utf8(c.output().unwrap().stdout).unwrap();
    assert!(
        !ro.contains("use the `save_note` tool") && ro.contains("The `list_notes` tool lists"),
        "{ro}"
    );
}

#[test]
fn a_single_command_is_capped_at_600_seconds_of_game_time() {
    let g = game("ux_cap", &[]);
    let run = new_run(&g, &[]);
    for role in [false, true] {
        for cmd in [
            vec!["wait", "4294967295"],
            vec!["wait", "36060"],
            vec!["wait", "36001"],
            vec!["hold", "right", "36001"],
            vec!["wait-until", "coin", "--max", "1000000000"],
            vec!["tap", "jump", "--until", "coin", "--max", "100000"],
        ] {
            let a = act(&run, &cmd, role, &[]);
            assert_eq!(a.code, 2, "{cmd:?}: {}", a.err);
            assert!(
                a.err
                    .contains("at most 36000 ticks (600 s) in one action, all its inputs together"),
                "{cmd:?}: {}",
                a.err
            );
        }
    }
    assert_eq!(
        fs::read_to_string(Path::new(&run).join("inputs.jsonl")).unwrap_or_default(),
        "",
        "nothing recorded"
    );
    assert!(act(&run, &["wait", "600"], false, &[]).code == 0);
}

#[test]
fn the_cap_is_for_the_whole_action() {
    let g = game("ux_cap_sum", &[]);
    let run = new_run(&g, &[]);
    let a = act(&run, &["wait", "20000;", "wait", "20000"], false, &[]);
    assert_eq!(a.code, 2, "{}", a.err);
    assert!(
        a.err
            .contains("at most 36000 ticks (600 s) in one action, all its inputs together"),
        "{}",
        a.err
    );
    assert_eq!(
        fs::read_to_string(Path::new(&run).join("inputs.jsonl")).unwrap_or_default(),
        "",
        "nothing ran"
    );
    // A paced tap waits up to --wait-max before EVERY page: 50 taps of 36000 can run far past the cap.
    let a = act(
        &run,
        &[
            "tap",
            "jump",
            "--until",
            "coin",
            "--max",
            "50",
            "--wait-max",
            "36000",
        ],
        false,
        &[],
    );
    assert_eq!(a.code, 2, "{}", a.err);
    assert!(
        a.err.contains("at most 36000 ticks (600 s) in one action"),
        "{}",
        a.err
    );
    assert_eq!(
        fs::read_to_string(Path::new(&run).join("inputs.jsonl")).unwrap_or_default(),
        "",
        "nothing ran"
    );
    // exactly at the cap runs: 10 * (3597 + 2 * 1 + 1) = 36000
    let a = act(
        &run,
        &[
            "tap",
            "jump",
            "--until",
            "coin",
            "--max",
            "10",
            "--wait-max",
            "3597",
        ],
        false,
        &[],
    );
    assert_eq!(a.code, 0, "{}", a.err);
    // exactly at the cap runs
    let a = act(&run, &["wait", "20000;", "wait", "16000"], false, &[]);
    assert_eq!(a.code, 0, "{}", a.err);
}

#[test]
fn daemon_and_direct_paths_agree() {
    let g = game("ux_daemon", &["--crash-at", "50"]);
    let (served, twin) = (new_run(&g, &[]), new_run(&g, &[]));
    struct Stop(String);
    impl Drop for Stop {
        fn drop(&mut self) {
            let _ = pt(&["daemon", "stop", &self.0], false);
        }
    }
    let _stop = Stop(served.clone());
    let o = pt(&["daemon", "start", &served], false);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    for role in [true, false] {
        for cmd in [
            vec!["hold", "right", "3"],
            vec!["jmup"],
            vec!["hold", "jmup", "2"],
            vec!["wait 1; hold jmup 1"],
            vec![""],
            vec!["look"],
        ] {
            let (d, t) = (act(&served, &cmd, role, &[]), act(&twin, &cmd, role, &[]));
            assert_eq!(
                (d.code, &d.stdout, &d.err),
                (t.code, &t.stdout, &t.err),
                "{cmd:?} role={role}"
            );
            assert_eq!(d.env, t.env, "{cmd:?} role={role}");
        }
    }
    // an adapter failure after a good first command: same text, same envelope, nothing of the call shown (W3/I3)
    let (d, t) = (
        act(&served, &["wait 1; wait 100"], true, &[]),
        act(&twin, &["wait 1; wait 100"], true, &[]),
    );
    assert_code(&d, "adapter_failed", 1, "ran 0 of 2; run closed at tick ");
    assert_eq!(
        (d.code, &d.stdout, &d.err, &d.env),
        (t.code, &t.stdout, &t.err, &t.env)
    );
    assert_eq!(
        d.stdout, "",
        "the first command's output was never committed"
    );
}
