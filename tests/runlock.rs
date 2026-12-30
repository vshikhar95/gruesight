//! The run lock (design D9): whoever holds a run's engine holds `<workspace>/locks/<run id>.lock` and is the only
//! committer. One-shot calls wait for it (up to 60 s, then `run_busy`); the daemon holds it for its life; `note`
//! and `fork` take none. Concurrent `act`s must all land and replay.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_playtrace");

fn game(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let mock = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/mock_adapter.py");
    fs::write(
        dir.join("playtrace.toml"),
        format!(
            "adapter = [\"python3\", {:?}]\nhash_interval = 30\n\n[settings]\nspeed = 2\n",
            mock.to_str().unwrap()
        ),
    )
    .unwrap();
    dir
}

#[test]
fn concurrent_acts_on_one_run_both_land_and_replay() {
    let g = game("runlock");
    let gs = g.to_str().unwrap();
    let out = Command::new(BIN).args(["new", gs]).output().unwrap();
    assert!(out.status.success());
    let run = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .next()
        .unwrap()
        .strip_prefix("run ")
        .unwrap()
        .to_string();
    let handles: Vec<_> = (0..6)
        .map(|_| {
            let (run, gs) = (run.clone(), gs.to_string());
            std::thread::spawn(move || {
                Command::new(BIN)
                    .args(["act", &run, "--game", &gs, "--", "hold", "right", "5"])
                    .output()
                    .unwrap()
            })
        })
        .collect();
    for h in handles {
        let o = h.join().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    }
    let inputs = fs::read_to_string(Path::new(&run).join("inputs.jsonl")).unwrap();
    let ticks: u64 = inputs
        .lines()
        .map(|l| {
            serde_json::from_str::<serde_json::Value>(l).unwrap()["frames"]
                .as_u64()
                .unwrap()
        })
        .sum();
    assert_eq!(
        ticks,
        5 * 6,
        "6 concurrent acts, none lost or doubled: {inputs}"
    );
    assert!(
        Command::new(BIN)
            .args(["replay", &run, "--game", gs])
            .output()
            .unwrap()
            .status
            .success()
    );
}

fn new_run(g: &Path) -> String {
    let out = Command::new(BIN)
        .args(["new", g.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(out.status.success());
    String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .next()
        .unwrap()
        .strip_prefix("run ")
        .unwrap()
        .to_string()
}

#[test]
fn a_note_is_one_line_with_no_email() {
    let g = game("note_text");
    let (gs, run) = (g.to_str().unwrap(), new_run(&g));
    let note = |t: &str| {
        Command::new(BIN)
            .args([
                "save-note",
                "--run",
                &run,
                "--game",
                gs,
                "--notebook",
                &format!("{gs}/nb.jsonl"),
                t,
            ])
            .output()
            .unwrap()
    };
    for bad in [
        "pit at 12\nNOTES 3 of 3 notes",
        "tab\there",
        format!("write to someone{}example.org about it", char::from(64)).as_str(),
    ] {
        let o = note(bad);
        assert!(!o.status.success(), "{bad:?} was accepted");
        assert!(
            String::from_utf8_lossy(&o.stderr).contains("a note"),
            "{}",
            String::from_utf8_lossy(&o.stderr)
        );
    }
    assert!(
        !g.join("nb.jsonl").exists() || fs::read_to_string(g.join("nb.jsonl")).unwrap().is_empty()
    );
    assert!(note("pit at 12").status.success());
}

/// A relative `--notebook` is resolved by the client: through a daemon (another cwd) the notes still show.
#[test]
fn a_relative_notebook_reaches_the_daemon_as_an_absolute_path() {
    let g = game("rel_nb");
    let (gs, run) = (g.to_str().unwrap(), new_run(&g));
    let cwd = g.join("cwd");
    fs::create_dir_all(&cwd).unwrap();
    let pt = |args: &[&str]| {
        Command::new(BIN)
            .current_dir(&cwd)
            .args(args)
            .output()
            .unwrap()
    };
    assert!(
        pt(&[
            "save-note",
            "--run",
            &run,
            "--game",
            gs,
            "--notebook",
            "nb.jsonl",
            "the sentry is slow"
        ])
        .status
        .success()
    );
    assert!(
        cwd.join("nb.jsonl").is_file(),
        "resolved against the client's cwd"
    );
    assert!(pt(&["daemon", "start", &run]).status.success());
    let o = pt(&[
        "act",
        &run,
        "--game",
        gs,
        "--notes",
        "--notebook",
        "nb.jsonl",
        "--",
        "look",
    ]);
    let _ = pt(&["daemon", "stop", &run]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(
        String::from_utf8_lossy(&o.stdout).contains("the sentry is slow"),
        "{}",
        String::from_utf8_lossy(&o.stdout)
    );
}

/// The lock is keyed by run id in the workspace, never a file in the run directory (a copied or symlinked run
/// directory must not yield a second engine holder), and `note` and `fork` take no run lock: they work while a
/// daemon holds the engine.
#[test]
fn the_lock_lives_in_the_workspace_and_note_and_fork_take_none() {
    let g = game("lock_keyed");
    let (gs, run) = (g.to_str().unwrap(), new_run(&g));
    let id = fs::read_to_string(Path::new(&run).join("run.id"))
        .unwrap()
        .trim()
        .to_string();
    assert!(g.join("runs/locks").join(format!("{id}.lock")).is_file());
    assert!(!Path::new(&run).join("run.lock").exists());
    let started = Command::new(BIN)
        .args(["daemon", "start", &run])
        .output()
        .unwrap();
    assert!(
        started.status.success(),
        "{}",
        String::from_utf8_lossy(&started.stderr)
    );
    let t = std::time::Instant::now();
    let served = Command::new(BIN)
        .args(["act", &run, "--game", gs, "--", "hold", "right", "5"])
        .output()
        .unwrap();
    assert!(
        served.status.success(),
        "an act with a daemon answering takes no lock: {}",
        String::from_utf8_lossy(&served.stderr)
    );
    let note = Command::new(BIN)
        .args([
            "save-note",
            "--run",
            &run,
            "--game",
            gs,
            "--notebook",
            &format!("{gs}/nb.jsonl"),
            "pit at 12",
        ])
        .output()
        .unwrap();
    assert!(
        note.status.success(),
        "{}",
        String::from_utf8_lossy(&note.stderr)
    );
    let fork = Command::new(BIN)
        .args(["fork", &run, "--at", "3", "--game", gs])
        .output()
        .unwrap();
    assert!(
        fork.status.success(),
        "{}",
        String::from_utf8_lossy(&fork.stderr)
    );
    assert!(
        t.elapsed() < std::time::Duration::from_secs(30),
        "neither waited for the daemon's lock"
    );
    let _ = Command::new(BIN).args(["daemon", "stop", &run]).output();
}
