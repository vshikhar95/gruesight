//! `playtrace fork` against the mock adapter.

use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_playtrace");

fn setup(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let mock = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/mock_adapter.py");
    fs::write(
        dir.join("playtrace.toml"),
        format!(
            "adapter = [\"python3\", {:?}]\nhash_interval = 30\n",
            mock.to_str().unwrap()
        ),
    )
    .unwrap();
    dir
}

fn pt(args: &[&str]) -> Output {
    Command::new(BIN).args(args).output().unwrap()
}

fn ok(args: &[&str]) -> String {
    let o = pt(args);
    assert!(
        o.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8(o.stdout).unwrap()
}

fn run_of(out: &str) -> String {
    out.lines()
        .find_map(|l| l.strip_prefix("run "))
        .unwrap()
        .to_string()
}

/// A 90-tick parent: inputs of 50 and 40 frames (hashes at 0, 30, 60, 90). On `level1`: the story start's wall
/// kills the first input at tick 20, and a death ends a step (design section 11).
fn parent(g: &Path) -> String {
    let run = run_of(&ok(&[
        "new",
        g.to_str().unwrap(),
        "--start",
        "level1",
        "--mode",
        "assisted",
    ]));
    ok(&["act", &run, "hold", "right", "50"]);
    ok(&["act", &run, "hold", "right", "jump", "40"]);
    run
}

fn lines(run: &str, file: &str) -> Vec<Value> {
    fs::read_to_string(Path::new(run).join(file))
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[test]
fn fork_replays_clean_splits_the_straddling_input_and_agrees_with_the_parent() {
    let g = setup("fork_basic");
    let p = parent(&g);
    ok(&["act", &p, "quit"]); // a closed parent forks into an open run
    let out = ok(&["fork", &p, "--at", "70"]);
    let f = run_of(&out);
    assert_eq!(
        Path::new(&f).parent(),
        Path::new(&p).parent(),
        "next to the parent"
    );
    assert!(ok(&["replay", &f]).starts_with("ok: replayed 70 ticks"));

    let (ph, fh) = (&lines(&p, "trace.jsonl")[0], &lines(&f, "trace.jsonl")[0]);
    let pname = Path::new(&p).file_name().unwrap().to_str().unwrap();
    assert_eq!(fh["parent"], serde_json::json!({"run": pname, "tick": 70}));
    let (mut a, mut b) = (ph.clone(), fh.clone());
    b.as_object_mut().unwrap().remove("parent");
    a.as_object_mut().unwrap().remove("parent");
    assert_eq!(a, b, "the header is the parent's plus `parent`");

    let inputs = lines(&f, "inputs.jsonl");
    assert_eq!(
        inputs
            .iter()
            .map(|i| i["frames"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        [50, 20]
    );
    assert_eq!(inputs[1]["buttons"], serde_json::json!(["right", "jump"]));
    let trace = lines(&f, "trace.jsonl");
    let acts: Vec<(u64, u64)> = trace
        .iter()
        .filter(|e| e["kind"] == "act")
        .map(|e| {
            (
                e["tick"].as_u64().unwrap(),
                e["data"]["frames"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(acts, [(0, 50), (50, 20)]);
    assert!(
        trace
            .iter()
            .all(|e| e["kind"] != "run_end" && e["tick"].as_u64().is_none_or(|t| t <= 70))
    );

    // every parent hash up to the tick is in the fork, equal; the fork adds one at 70
    let (phs, fhs) = (lines(&p, "hashes.jsonl"), lines(&f, "hashes.jsonl"));
    let at = |hs: &[Value], t: u64| {
        hs.iter()
            .find(|h| h["tick"] == t)
            .map(|h| h["hash"].clone())
    };
    for h in phs.iter().filter(|h| h["tick"].as_u64().unwrap() <= 70) {
        assert_eq!(
            at(&fhs, h["tick"].as_u64().unwrap()),
            Some(h["hash"].clone())
        );
    }
    assert!(fhs.iter().all(|h| h["tick"].as_u64().unwrap() <= 70));
    assert!(at(&fhs, 70).is_some() && at(&phs, 70).is_none());
    // and the parent still replays: it was only read
    assert!(ok(&["replay", &p]).starts_with("ok: replayed 90 ticks"));
}

#[test]
fn fork_continues_with_act() {
    let g = setup("fork_act");
    let p = parent(&g);
    let f = run_of(&ok(&["fork", &p, "--at", "45"]));
    ok(&["act", &f, "hold", "right", "30"]);
    assert!(ok(&["replay", &f]).starts_with("ok: replayed 75 ticks"));
    let out = Path::new(&g).join("custom-fork");
    let f2 = run_of(&ok(&[
        "fork",
        &f,
        "--at",
        "60",
        "--out",
        out.to_str().unwrap(),
    ]));
    assert_eq!(Path::new(&f2), out);
    assert_eq!(
        lines(&f2, "trace.jsonl")[0]["parent"]["run"],
        Path::new(&f).file_name().unwrap().to_str().unwrap()
    );
    ok(&["act", &f2, "wait", "5"]);
}

#[test]
fn fork_past_the_end_errors_and_leaves_nothing() {
    let g = setup("fork_past");
    let p = parent(&g);
    let before = fs::read_dir(Path::new(&p).parent().unwrap())
        .unwrap()
        .count();
    let o = pt(&["fork", &p, "--at", "91"]);
    assert!(!o.status.success());
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("past the end"),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert_eq!(
        fs::read_dir(Path::new(&p).parent().unwrap())
            .unwrap()
            .count(),
        before
    );
    ok(&["fork", &p, "--at", "90"]); // the end itself is fine
}

#[test]
fn fork_at_zero_holds_only_the_opening() {
    let g = setup("fork_zero");
    let p = parent(&g);
    let f = run_of(&ok(&["fork", &p, "--at", "0"]));
    assert_eq!(
        fs::read_to_string(Path::new(&f).join("inputs.jsonl")).unwrap(),
        ""
    );
    assert!(ok(&["replay", &f]).starts_with("ok: replayed 0 ticks"));
    ok(&["act", &f, "hold", "right", "40"]);
    assert!(ok(&["replay", &f]).starts_with("ok: replayed 40 ticks"));
}

#[test]
fn fork_of_a_dirty_snapshot_run_carries_the_snapshot() {
    let base = Path::new(env!("CARGO_TARGET_TMPDIR")).join("fork_dirty");
    let _ = Command::new("chmod")
        .args(["-R", "u+w"])
        .arg(&base)
        .status(); // cached snapshots are read-only
    let _ = fs::remove_dir_all(&base);
    let dir = base.join("game");
    fs::create_dir_all(&dir).unwrap();
    fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/mock_adapter.py"),
        dir.join("adapter.py"),
    )
    .unwrap();
    fs::write(
        dir.join("playtrace.toml"),
        "adapter = [\"python3\", \"adapter.py\"]\nhash_interval = 30\n",
    )
    .unwrap();
    fs::write(dir.join(".gitignore"), "runs/\n").unwrap();
    let git = |args: &[&str]| {
        let o = Command::new("git")
            .arg("-C")
            .arg(&dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(args)
            .output()
            .unwrap();
        assert!(o.status.success());
    };
    git(&["init", "-q"]);
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "init"]);
    let src = fs::read_to_string(dir.join("adapter.py")).unwrap();
    fs::write(
        dir.join("adapter.py"),
        src.replace("\"span\": \"level\"", "\"span\": \"lvl\""),
    )
    .unwrap();
    let cache = base.join("cache");
    let run = |args: &[&str]| {
        let o = Command::new(BIN)
            .args(args)
            .env("PLAYTRACE_CACHE", &cache)
            .output()
            .unwrap();
        assert!(
            o.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        String::from_utf8(o.stdout).unwrap()
    };
    let p = run_of(&run(&["new", dir.to_str().unwrap(), "--allow-dirty"]));
    run(&["act", &p, "hold", "right", "40"]);
    let f = run_of(&run(&["fork", &p, "--at", "25"]));
    assert!(Path::new(&f).join("snapshot/adapter.py").is_file());
    git(&["checkout", "adapter.py"]);
    assert!(run(&["replay", &f]).starts_with("ok: replayed 25 ticks"));
}

#[test]
fn fork_header_agent_is_the_forking_process_not_the_parents() {
    let g = setup("fork_agent");
    let cfg = Path::new(env!("CARGO_TARGET_TMPDIR")).join("fork_agent_cfg");
    let _ = fs::remove_dir_all(&cfg);
    fs::create_dir_all(&cfg).unwrap();
    let with = |args: &[&str], sid: Option<&str>| {
        let mut c = Command::new(BIN);
        c.args(args).env("CLAUDE_CONFIG_DIR", &cfg);
        match sid {
            Some(s) => c.env("CLAUDE_CODE_SESSION_ID", s),
            None => c.env_remove("CLAUDE_CODE_SESSION_ID"),
        };
        let o = c.output().unwrap();
        assert!(
            o.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        String::from_utf8(o.stdout).unwrap()
    };
    let p = run_of(&with(
        &[
            "new",
            g.to_str().unwrap(),
            "--start",
            "story",
            "--mode",
            "assisted",
        ],
        Some("orch-session"),
    ));
    with(&["act", &p, "hold", "right", "50"], Some("orch-session"));
    let f = run_of(&with(
        &["fork", &p, "--at", "30", "--out", &format!("{p}-a")],
        Some("child-session"),
    ));
    assert_eq!(
        lines(&f, "trace.jsonl")[0]["agent"]["session_id"],
        "child-session"
    );
    let f = run_of(&with(
        &["fork", &p, "--at", "30", "--out", &format!("{p}-b")],
        None,
    ));
    assert!(lines(&f, "trace.jsonl")[0].get("agent").is_none());
}
